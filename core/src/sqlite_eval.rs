//! In-memory SQLite execution for fenced `sqlite`/`sql` code blocks.
//!
//! Uses the bundled SQLite engine (`rusqlite`) with a progress-handler timeout
//! so blocks run identically on every OS without requiring a system `sqlite3`
//! binary and cannot touch files on disk.

use std::sync::mpsc;
use std::time::Duration;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, Error as SqlError};

/// Execute one or more SQL statements against a fresh in-memory SQLite database.
///
/// Query statements (`SELECT`, `PRAGMA`, `WITH … SELECT`, `EXPLAIN`, etc.) render
/// as Markdown pipe tables; DDL/DML statements execute silently unless they fail.
pub fn run_sql(sql: &str, timeout: Duration, max_bytes: usize) -> Result<(String, bool), String> {
    let conn = Connection::open_in_memory()
        .map_err(|e| format!("Failed to open in-memory SQLite database: {e}"))?;
    let interrupt = conn.get_interrupt_handle();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        if done_rx.recv_timeout(timeout) == Err(mpsc::RecvTimeoutError::Timeout) {
            interrupt.interrupt();
        }
    });

    let result = run_sql_on_conn(&conn, sql, max_bytes);
    let _ = done_tx.send(());
    let _ = watchdog.join();
    result
}

fn run_sql_on_conn(
    conn: &Connection,
    sql: &str,
    max_bytes: usize,
) -> Result<(String, bool), String> {
    let statements = split_statements(sql);
    let mut sections: Vec<String> = Vec::new();
    let mut total_bytes = 0usize;
    let mut truncated = false;

    for raw in statements {
        let stmt_sql = raw.trim();
        if stmt_sql.is_empty() {
            continue;
        }
        let mut stmt = conn.prepare(stmt_sql).map_err(format_sql_error)?;
        let col_count = stmt.column_count();
        if col_count == 0 {
            stmt.execute([]).map_err(format_sql_error)?;
            continue;
        }

        let headers: Vec<String> = stmt.column_names().map(escape_table_cell).collect();
        let mut lines = Vec::new();
        lines.push(format!("| {} |", headers.join(" | ")));
        lines.push(format!(
            "| {} |",
            headers
                .iter()
                .map(|_| "---")
                .collect::<Vec<_>>()
                .join(" | ")
        ));

        let mut rows = stmt.query([]).map_err(format_sql_error)?;
        while let Some(row) = rows.next().map_err(format_sql_error)? {
            let mut cells = Vec::with_capacity(col_count);
            for i in 0..col_count {
                let val = row.get_ref(i).map_err(format_sql_error)?;
                cells.push(escape_table_cell(&format_value(val)));
            }
            let line = format!("| {} |", cells.join(" | "));
            total_bytes += line.len() + 1;
            if total_bytes > max_bytes {
                truncated = true;
                break;
            }
            lines.push(line);
        }
        sections.push(lines.join("\n"));
        if truncated {
            break;
        }
    }

    Ok((sections.join("\n\n"), truncated))
}

fn format_sql_error(err: SqlError) -> String {
    if matches!(
        err,
        SqlError::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ErrorCode::OperationInterrupted,
                ..
            },
            _
        )
    ) {
        "Timed out after 5s".to_string()
    } else {
        err.to_string()
    }
}

fn format_value(val: ValueRef<'_>) -> String {
    match val {
        ValueRef::Null => "NULL".to_string(),
        ValueRef::Integer(i) => i.to_string(),
        ValueRef::Real(f) => f.to_string(),
        ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        ValueRef::Blob(bytes) => format!("<{} bytes>", bytes.len()),
    }
}

fn escape_table_cell(raw: &str) -> String {
    raw.replace('|', "\\|").replace(['\r', '\n'], " ")
}

/// Split SQL text on top-level semicolons, respecting quotes and comments.
fn split_statements(sql: &str) -> Vec<&str> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' => {
                let quote = bytes[i];
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == quote {
                        if bytes.get(i + 1) == Some(&quote) {
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b';' => {
                out.push(&sql[start..i]);
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    if start < bytes.len() {
        out.push(&sql[start..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_ddl_dml_and_formats_select_as_markdown_table() {
        let sql = "
            CREATE TABLE notes (id INTEGER, title TEXT);
            INSERT INTO notes VALUES (1, 'Alpha; Beta'), (2, NULL);
            -- comment with ; inside
            SELECT id, title FROM notes ORDER BY id;
        ";
        let (out, trunc) = run_sql(sql, Duration::from_secs(5), 64 * 1024).unwrap();
        assert!(!trunc);
        assert_eq!(
            out,
            "| id | title |\n| --- | --- |\n| 1 | Alpha; Beta |\n| 2 | NULL |"
        );
    }

    #[test]
    fn reports_syntax_errors() {
        let err = run_sql("SELECT FROM;", Duration::from_secs(5), 64 * 1024).unwrap_err();
        assert!(err.to_lowercase().contains("syntax"));
    }

    #[test]
    fn interrupts_infinite_recursive_cte_on_timeout() {
        let sql = "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt) SELECT sum(x) FROM cnt;";
        let err = run_sql(sql, Duration::from_millis(50), 64 * 1024).unwrap_err();
        assert!(err.contains("Timed out"));
    }
}
