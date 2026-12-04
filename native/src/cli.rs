//! Optional headless read-only CLI and MCP stdio server (`search`, `graph`, `mcp`).
//!
//! Runs purely against `md-editor-core` with an in-memory SQLite state so it
//! never requires a display server and never touches or contends with the GUI's
//! settings database.

use std::io::{BufRead, Write};

use md_editor_core::AppState;
use md_editor_core::vault;
use serde_json::{Value, json};

/// Headless read-only subcommands exposed by the `md-editor` binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Search {
        vault: String,
        query: String,
        json: bool,
    },
    Graph {
        vault: String,
        json: bool,
    },
    Mcp {
        vault: String,
    },
}

/// Parse a headless subcommand from `argv` (including `argv[0]`).
///
/// Requires at least the subcommand name plus a vault path so single-argument
/// invocations like `md-editor notes.md` keep opening in the GUI.
pub fn parse_subcommand(args: &[String]) -> Option<CliCommand> {
    let cmd = args.get(1)?.as_str();
    match cmd {
        "search" => {
            let vault = args.get(2)?.clone();
            let mut json_flag = false;
            let mut query_parts = Vec::new();
            for arg in args.iter().skip(3) {
                if arg == "--json" {
                    json_flag = true;
                } else {
                    query_parts.push(arg.as_str());
                }
            }
            if query_parts.is_empty() {
                return None;
            }
            Some(CliCommand::Search {
                vault,
                query: query_parts.join(" "),
                json: json_flag,
            })
        }
        "graph" => {
            let vault = args.get(2)?.clone();
            let json_flag = args.iter().skip(3).any(|a| a == "--json");
            Some(CliCommand::Graph {
                vault,
                json: json_flag,
            })
        }
        "mcp" => {
            let vault = args.get(2)?.clone();
            Some(CliCommand::Mcp { vault })
        }
        _ => None,
    }
}

/// Execute a headless CLI subcommand, writing output to `stdout` and errors to `stderr`.
pub fn run(cmd: CliCommand) -> i32 {
    let mut stdout = std::io::stdout().lock();
    let result = match cmd {
        CliCommand::Search { vault, query, json } => run_search(&vault, &query, json, &mut stdout),
        CliCommand::Graph { vault, json } => run_graph(&vault, json, &mut stdout),
        CliCommand::Mcp { vault } => {
            let stdin = std::io::stdin().lock();
            run_mcp(&vault, stdin, &mut stdout)
        }
    };
    match result {
        Ok(()) => 0,
        Err(err) => {
            let _ = writeln!(std::io::stderr().lock(), "md-editor: {err}");
            1
        }
    }
}

fn open_read_only_vault(vault_path: &str) -> Result<AppState, String> {
    let state = AppState::new_in_memory();
    vault::set_vault_root(&state, vault_path).map_err(|e| e.to_string())?;
    Ok(state)
}

fn run_search(
    vault_path: &str,
    query: &str,
    as_json: bool,
    out: &mut impl Write,
) -> Result<(), String> {
    let state = open_read_only_vault(vault_path)?;
    let results = vault::search_vault(&state, query).map_err(|e| e.to_string())?;
    if as_json {
        let serialized = serde_json::to_string_pretty(&results).map_err(|e| e.to_string())?;
        writeln!(out, "{serialized}").map_err(|e| e.to_string())?;
    } else {
        for hit in &results.items {
            writeln!(
                out,
                "{}:{}: {}",
                hit.path,
                hit.line,
                hit.context.replace('\n', " ")
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn run_graph(vault_path: &str, as_json: bool, out: &mut impl Write) -> Result<(), String> {
    let state = open_read_only_vault(vault_path)?;
    let snapshot = vault::get_graph_snapshot(&state).map_err(|e| e.to_string())?;
    if as_json {
        let serialized = serde_json::to_string_pretty(&snapshot).map_err(|e| e.to_string())?;
        writeln!(out, "{serialized}").map_err(|e| e.to_string())?;
    } else {
        writeln!(
            out,
            "Vault graph: {} nodes, {} edges",
            snapshot.nodes.len(),
            snapshot.edges.len()
        )
        .map_err(|e| e.to_string())?;
        for node in &snapshot.nodes {
            writeln!(out, "  [{:?}] {}", node.kind, node.path).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Run a read-only stdio JSON-RPC 2.0 MCP server (`2024-11-05`) over `reader` / `writer`.
pub fn run_mcp(
    vault_path: &str,
    reader: impl BufRead,
    writer: &mut impl Write,
) -> Result<(), String> {
    let state = open_read_only_vault(vault_path)?;
    for line in reader.lines() {
        let line = line.map_err(|e| e.to_string())?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                write_rpc(
                    writer,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": { "code": -32700, "message": format!("Parse error: {err}") }
                    }),
                )?;
                continue;
            }
        };
        if let Some(resp) = handle_mcp_request(&state, &req) {
            write_rpc(writer, &resp)?;
        }
    }
    Ok(())
}

fn write_rpc(writer: &mut impl Write, payload: &Value) -> Result<(), String> {
    let line = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    writeln!(writer, "{line}").map_err(|e| e.to_string())?;
    writer.flush().map_err(|e| e.to_string())
}

fn handle_mcp_request(state: &AppState, req: &Value) -> Option<Value> {
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let id = req.get("id").cloned();

    // Notifications (no id) require no response.
    if method.starts_with("notifications/") || id.is_none() {
        return None;
    }
    let id = id.unwrap_or(Value::Null);

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": "md-editor",
                "version": env!("CARGO_PKG_VERSION"),
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(mcp_tools_list()),
        "tools/call" => {
            let params = req.get("params").unwrap_or(&Value::Null);
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").unwrap_or(&Value::Null);
            call_mcp_tool(state, name, args)
        }
        other => Err((-32601, format!("Method not found: {other}"))),
    };

    Some(match result {
        Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
        Err((code, message)) => {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
        }
    })
}

fn mcp_tools_list() -> Value {
    json!({
        "tools": [
            {
                "name": "search_vault",
                "description": "Read-only full-text and #tag search across Markdown notes and PDFs in the vault.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "query": { "type": "string" } },
                    "required": ["query"]
                }
            },
            {
                "name": "get_graph",
                "description": "Return the vault knowledge graph (nodes, typed edges, tags).",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "read_note",
                "description": "Read a vault-relative Markdown note.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"]
                }
            },
            {
                "name": "backlinks",
                "description": "List notes and PDF highlights that link to a vault-relative path.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"]
                }
            },
            {
                "name": "list_vault",
                "description": "List all indexed files in the vault.",
                "inputSchema": { "type": "object", "properties": {} }
            }
        ]
    })
}

fn call_mcp_tool(state: &AppState, name: &str, args: &Value) -> Result<Value, (i32, String)> {
    let text = match name {
        "search_vault" => {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .ok_or((-32602, "Missing 'query' string".to_string()))?;
            let res = vault::search_vault(state, query).map_err(|e| (-32000, e.to_string()))?;
            serde_json::to_string_pretty(&res).map_err(|e| (-32000, e.to_string()))?
        }
        "get_graph" => {
            let graph = vault::get_graph_snapshot(state).map_err(|e| (-32000, e.to_string()))?;
            serde_json::to_string_pretty(&graph).map_err(|e| (-32000, e.to_string()))?
        }
        "read_note" => {
            let path = args
                .get("path")
                .and_then(Value::as_str)
                .ok_or((-32602, "Missing 'path' string".to_string()))?;
            let bytes = vault::open_file(state, path).map_err(|e| (-32000, e.to_string()))?;
            String::from_utf8(bytes)
                .map_err(|_| (-32000, "File is not valid UTF-8 text".to_string()))?
        }
        "backlinks" => {
            let path = args
                .get("path")
                .and_then(Value::as_str)
                .ok_or((-32602, "Missing 'path' string".to_string()))?;
            let links =
                vault::get_mixed_backlinks(state, path).map_err(|e| (-32000, e.to_string()))?;
            serde_json::to_string_pretty(&links).map_err(|e| (-32000, e.to_string()))?
        }
        "list_vault" => {
            let files = vault::list_vault(state).map_err(|e| (-32000, e.to_string()))?;
            serde_json::to_string_pretty(&files).map_err(|e| (-32000, e.to_string()))?
        }
        other => return Err((-32602, format!("Unknown tool: {other}"))),
    };
    Ok(json!({
        "content": [{ "type": "text", "text": text }]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_subcommands_without_breaking_single_path_launch() {
        let s = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(parse_subcommand(&s(&["md-editor"])), None);
        assert_eq!(parse_subcommand(&s(&["md-editor", "notes.md"])), None);
        assert_eq!(parse_subcommand(&s(&["md-editor", "search"])), None);
        assert_eq!(
            parse_subcommand(&s(&["md-editor", "search", "/v", "attention", "--json"])),
            Some(CliCommand::Search {
                vault: "/v".into(),
                query: "attention".into(),
                json: true,
            })
        );
        assert_eq!(
            parse_subcommand(&s(&["md-editor", "graph", "/v", "--json"])),
            Some(CliCommand::Graph {
                vault: "/v".into(),
                json: true,
            })
        );
        assert_eq!(
            parse_subcommand(&s(&["md-editor", "mcp", "/v"])),
            Some(CliCommand::Mcp { vault: "/v".into() })
        );
    }

    #[test]
    fn search_graph_and_mcp_round_trip_on_temp_vault() {
        let dir = std::env::temp_dir().join(format!("md_cli_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("Alpha.md"),
            "# Alpha\nLinks to [[Beta]] #ml/core\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("Beta.md"),
            "# Beta\nTransformer attention notes.\n",
        )
        .unwrap();
        let vault_str = dir.to_string_lossy().into_owned();

        let mut out = Vec::new();
        run_search(&vault_str, "Transformer", true, &mut out).unwrap();
        let search_json: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(search_json["items"].as_array().unwrap().len(), 1);

        out.clear();
        run_graph(&vault_str, true, &mut out).unwrap();
        let graph_json: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(graph_json["nodes"].as_array().unwrap().len(), 2);
        assert_eq!(graph_json["edges"].as_array().unwrap().len(), 1);

        let mcp_input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"read_note","arguments":{"path":"Alpha.md"}}}"#,
            "\n"
        );
        out.clear();
        run_mcp(&vault_str, std::io::Cursor::new(mcp_input), &mut out).unwrap();
        let responses: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(responses.len(), 3);
        assert_eq!(responses[0]["result"]["serverInfo"]["name"], "md-editor");
        assert_eq!(responses[1]["result"]["tools"].as_array().unwrap().len(), 5);
        assert!(
            responses[2]["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("[[Beta]]")
        );

        let _ = std::fs::remove_dir_all(dir);
    }
}
