//! Unit tests for `daily`: task rollover, callout synthesis brief, code-block exclusion, and idempotency.

use std::path::PathBuf;

use super::*;

fn temp_vault(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("md_daily_{tag}_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn state_for(root: &Path) -> AppState {
    let state = AppState::new_in_memory();
    crate::vault::set_vault_root(&state, &root.to_string_lossy()).unwrap();
    state
}

#[test]
fn creates_daily_note_and_rolls_over_latest_unchecked_tasks_only() {
    let root = temp_vault("rollover");
    std::fs::create_dir_all(root.join("daily")).unwrap();
    std::fs::write(
        root.join("daily/2026-11-20.md"),
        "# 2026-11-20\n\n- [ ] Very old task\n",
    )
    .unwrap();
    std::fs::write(
        root.join("daily/2026-11-25.md"),
        concat!(
            "# 2026-11-25\n\n",
            "- [x] Completed task\n",
            "- [ ] Review attention math\n",
            "* [ ] Benchmark cache hit rate\n",
            "- [ ]   \n",
            "```markdown\n",
            "- [ ] Fake task inside fenced code\n",
            "```\n",
        ),
    )
    .unwrap();

    let state = state_for(&root);
    let outcome = open_or_create_daily_note(&state, "2026-11-26").unwrap();
    assert_eq!(
        outcome,
        DailyNoteOutcome {
            path: "daily/2026-11-26.md".to_string(),
            created: true,
        }
    );

    let text = std::fs::read_to_string(root.join("daily/2026-11-26.md")).unwrap();
    assert!(text.contains("# 2026-11-26"));
    assert!(text.contains("- [ ] Review attention math"));
    assert!(text.contains("- [ ] Benchmark cache hit rate"));
    assert!(!text.contains("Completed task"));
    assert!(!text.contains("Very old task"));
    assert!(!text.contains("Fake task inside fenced code"));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn extracts_question_and_claim_callouts_across_subfolders_capped_at_five() {
    let root = temp_vault("synthesis");
    std::fs::create_dir_all(root.join("notes/ml")).unwrap();
    std::fs::create_dir_all(root.join("notes/zzz")).unwrap();
    std::fs::create_dir_all(root.join("daily")).unwrap();

    std::fs::write(
        root.join("daily/2026-11-25.md"),
        "> [!question] Ignored daily callout\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/ml/Transformers.md"),
        concat!(
            "# Transformers\n\n",
            "> [!QUESTION] Why does attention scale quadratically?\n\n",
            "> [!claim]\n",
            "> FlashAttention avoids materializing the N x N matrix.\n\n",
            "```markdown\n",
            "> [!question] Fake callout inside code fence\n",
            "```\n",
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("notes/zzz/Extra.md"),
        concat!(
            "> [!claim] One\n",
            "> [!question] Two\n",
            "> [!claim] Three\n",
            "> [!question] Four\n",
        ),
    )
    .unwrap();

    let state = state_for(&root);
    let outcome = open_or_create_daily_note(&state, "2026-11-26").unwrap();
    assert!(outcome.created);

    let text = std::fs::read_to_string(root.join("daily/2026-11-26.md")).unwrap();
    assert!(text.contains("## Synthesis Brief"));
    assert!(text.contains(
        "- **Question** in [[notes/ml/Transformers|Transformers]]: Why does attention scale quadratically?"
    ));
    assert!(text.contains(
        "- **Claim** in [[notes/ml/Transformers|Transformers]]: FlashAttention avoids materializing the N x N matrix."
    ));
    assert!(!text.contains("Ignored daily callout"));
    assert!(!text.contains("Fake callout inside code fence"));

    // Capped at 5 callout bullets.
    let brief_section = text.split("## Synthesis Brief\n").nth(1).unwrap();
    let bullet_count = brief_section
        .split("\n## Notes")
        .next()
        .unwrap()
        .lines()
        .filter(|l| l.starts_with("- "))
        .count();
    assert_eq!(bullet_count, 5);

    let _ = std::fs::remove_dir_all(&root);
}

fn session(date: &str, hours: f32) -> crate::tracker::StudySession {
    crate::tracker::StudySession {
        id: 0,
        uid: String::new(),
        date: date.to_string(),
        hours,
        activity_type: "Reading".to_string(),
        phase: String::new(),
        notes: None,
        updated_at: 0,
    }
}

#[test]
fn study_log_reports_the_last_day_studied_not_the_all_time_total() {
    let root = temp_vault("study-log");
    let state = state_for(&root);
    for (date, hours) in [
        ("2026-11-20", 3.0),
        ("2026-11-24 09:30", 1.0),
        ("2026-11-24 14:00", 0.5),
        ("2026-11-26", 2.0), // the note's own day: not yet "last"
    ] {
        crate::tracker::save_session(&state, session(date, hours)).unwrap();
    }

    open_or_create_daily_note(&state, "2026-11-26").unwrap();
    let text = std::fs::read_to_string(root.join("daily/2026-11-26.md")).unwrap();
    assert!(
        text.contains("- **Study Log**: 2026-11-24: 2 sessions, 1.5h"),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn second_call_for_same_date_is_idempotent_and_preserves_existing_edits() {
    let root = temp_vault("idempotent");
    let state = state_for(&root);

    let first = open_or_create_daily_note(&state, "2026-11-26").unwrap();
    assert!(first.created);
    let custom = "# 2026-11-26\n\nMy custom daily writing.\n";
    crate::vault::save_file(&state, &first.path, custom).unwrap();

    let second = open_or_create_daily_note(&state, "2026-11-26").unwrap();
    assert_eq!(
        second,
        DailyNoteOutcome {
            path: "daily/2026-11-26.md".to_string(),
            created: false,
        }
    );
    assert_eq!(
        std::fs::read_to_string(root.join("daily/2026-11-26.md")).unwrap(),
        custom
    );

    assert!(open_or_create_daily_note(&state, "not-a-date").is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn spaced_scheduling_skips_recent_items_and_resurfaces_when_due() {
    let root = temp_vault("spaced");
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::create_dir_all(root.join("daily")).unwrap();

    // 7 callouts across two files in deterministic path order.
    std::fs::write(
        root.join("notes/a.md"),
        concat!(
            "> [!question] Q1\n",
            "> [!question] Q2\n",
            "> [!question] Q3\n",
            "> [!question] Q4\n",
            "> [!question] Q5\n",
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("notes/b.md"),
        concat!("> [!claim] C6\n", "> [!claim] C7\n"),
    )
    .unwrap();

    let state = state_for(&root);

    // Day 1 (2026-11-20): first 5 unseen items surface.
    open_or_create_daily_note(&state, "2026-11-20").unwrap();
    let day1 = std::fs::read_to_string(root.join("daily/2026-11-20.md")).unwrap();
    for q in ["Q1", "Q2", "Q3", "Q4", "Q5"] {
        assert!(day1.contains(&format!(": {q}")), "{day1}");
    }
    assert!(!day1.contains(": C6"));

    // Day 2 (2026-11-21, days_since=1 < interval 2): Q1..Q5 are skipped; unseen C6, C7 surface.
    open_or_create_daily_note(&state, "2026-11-21").unwrap();
    let day2 = std::fs::read_to_string(root.join("daily/2026-11-21.md")).unwrap();
    assert!(!day2.contains(": Q1"), "{day2}");
    assert!(day2.contains(": C6"), "{day2}");
    assert!(day2.contains(": C7"), "{day2}");

    // Day 3 (2026-11-22, days_since=2 >= interval 2 for Q1..Q5, while C6/C7 have days_since=1 < 2):
    // Q1..Q5 resurface!
    open_or_create_daily_note(&state, "2026-11-22").unwrap();
    let day3 = std::fs::read_to_string(root.join("daily/2026-11-22.md")).unwrap();
    for q in ["Q1", "Q2", "Q3", "Q4", "Q5"] {
        assert!(day3.contains(&format!(": {q}")), "{day3}");
    }
    assert!(!day3.contains(": C6"));

    // Now Q1..Q5 have reviews=2 (interval=4 days). On 2026-11-24 (days_since=2 < 4) they wait.
    open_or_create_daily_note(&state, "2026-11-24").unwrap();
    let day5 = std::fs::read_to_string(root.join("daily/2026-11-24.md")).unwrap();
    assert!(!day5.contains(": Q1"), "{day5}");
    // C6/C7 (last shown 2026-11-21, days_since=3 >= interval 2) come due!
    assert!(day5.contains(": C6"), "{day5}");
    assert!(day5.contains(": C7"), "{day5}");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn synthesis_brief_includes_pdf_highlights_and_activity_footer() {
    let root = temp_vault("highlights-activity");
    std::fs::create_dir_all(root.join("papers")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    let pdf_path = root.join("papers/Attention (2017).pdf");
    std::fs::write(&pdf_path, b"%PDF-1.4\n").unwrap();
    std::fs::write(root.join("notes/reading.md"), "# Reading\n\nSome notes.\n").unwrap();

    let state = state_for(&root);
    state
        .save_pdf_document("doc-att", "papers/Attention (2017).pdf", 9, None)
        .unwrap();

    // Epoch timestamp falling on 2026-11-26 UTC.
    let ts_2026_11_26 = schedule::days_between("1970-01-01", "2026-11-26").unwrap() * 86_400 + 3600;
    state
        .save_pdf_annotation(&crate::pdf::PdfAnnotation {
            id: "ann-1".to_string(),
            document_id: "doc-att".to_string(),
            page_index: 2,
            kind: crate::pdf::PdfAnnotationKind::Highlight,
            color: crate::pdf::PdfAnnotationColor::Yellow,
            selected_text: "Self-attention connects all positions with O(1) sequential ops."
                .to_string(),
            ranges: vec![],
            rects: vec![],
            note: None,
            linked_note_path: None,
            markdown_anchor: None,
            ink_stroke: None,
            created_at: ts_2026_11_26,
            updated_at: ts_2026_11_26,
        })
        .unwrap();

    // A study session on 2026-11-26 mentioning reading.md and Attention (2017).pdf.
    let mut s = session("2026-11-26 10:00", 1.5);
    s.notes =
        Some("Attention (2017).pdf p. 1–3, +1 highlight · reading.md, +120 words".to_string());
    crate::tracker::save_session(&state, s).unwrap();

    open_or_create_daily_note(&state, "2026-11-26").unwrap();
    let text = std::fs::read_to_string(root.join("daily/2026-11-26.md")).unwrap();

    assert!(
        text.contains("- **Highlight** in [Attention (2017) p.3](pdf://papers/Attention%20%282017%29.pdf?page=3&annotation=ann-1): Self-attention connects all positions with O(1) sequential ops."),
        "{text}"
    );
    assert!(text.contains("## Activity"), "{text}");
    assert!(
        text.contains("- **Notes edited**: [[notes/reading|reading]]"),
        "{text}"
    );
    assert!(
        text.contains("- **PDFs read**: [[papers/Attention (2017).pdf|Attention (2017).pdf]]"),
        "{text}"
    );

    // Updating the footer later when another note session is logged refreshes ## Activity idempotently.
    std::fs::write(root.join("notes/followup.md"), "# Followup\n").unwrap();
    let mut s2 = session("2026-11-26 15:00", 0.5);
    s2.notes = Some("followup.md, +50 words".to_string());
    crate::tracker::save_session(&state, s2).unwrap();

    assert!(update_daily_activity_footer(&state, "2026-11-26").unwrap());
    let refreshed = std::fs::read_to_string(root.join("daily/2026-11-26.md")).unwrap();
    assert!(
        refreshed.contains("[[notes/followup|followup]]")
            && refreshed.contains("[[notes/reading|reading]]"),
        "{refreshed}"
    );
    assert!(!update_daily_activity_footer(&state, "2026-11-26").unwrap());

    // User prose written after ## Activity is preserved across footer refreshes.
    let with_trailing_prose = format!("{refreshed}\nDaily reflection line.\n");
    std::fs::write(root.join("daily/2026-11-26.md"), &with_trailing_prose).unwrap();
    std::fs::write(root.join("notes/third.md"), "# Third\n").unwrap();
    let mut s3 = session("2026-11-26 16:00", 0.5);
    s3.notes = Some("third.md, +20 words".to_string());
    crate::tracker::save_session(&state, s3).unwrap();
    assert!(update_daily_activity_footer(&state, "2026-11-26").unwrap());
    let preserved = std::fs::read_to_string(root.join("daily/2026-11-26.md")).unwrap();
    assert!(preserved.contains("Daily reflection line."), "{preserved}");
    assert!(preserved.contains("[[notes/third|third]]"), "{preserved}");

    let _ = std::fs::remove_dir_all(&root);
}
