//! Tests for the app shell: link resolution, routing and document state.

use super::*;
use crate::messages::{EditorMessage, GraphMessage, PdfMessage};

#[test]
fn test_slugify_and_find_heading_line() {
    assert_eq!(slugify("Equation 1"), "equation-1");
    assert_eq!(slugify("Header: Equation 1"), "header-equation-1");
    assert_eq!(slugify("**Bold Heading**"), "bold-heading");

    let text = "# Equation 1\nSome text\n## Header: Equation 1\nMore text\n# **Bold Heading**";
    assert_eq!(find_heading_line(text, "equation-1"), Some(0));
    assert_eq!(find_heading_line(text, "header-equation-1"), Some(2));
    assert_eq!(find_heading_line(text, "bold-heading"), Some(4));
    assert_eq!(find_heading_line(text, "not-existent"), None);
}

#[test]
fn test_resolve_vault_note_by_name() {
    use md_editor_core::types::FileEntry;
    let entry = |path: &str, name: &str, is_dir: bool| FileEntry {
        path: path.to_string(),
        name: name.to_string(),
        is_dir,
    };
    let entries = vec![
        entry("notes", "notes", true),
        entry("notes/Alpha.md", "Alpha.md", false),
        entry("archive/old/Beta.md", "Beta.md", false),
        entry("Gamma.pdf", "Gamma.pdf", false),
        entry("a/Dup.md", "Dup.md", false),
        entry("deep/nested/Dup.md", "Dup.md", false),
    ];

    // Bare name in a subfolder, case-insensitive, with/without extension.
    assert_eq!(
        resolve_vault_note_by_name(&entries, "Alpha").as_deref(),
        Some("notes/Alpha.md")
    );
    assert_eq!(
        resolve_vault_note_by_name(&entries, "beta").as_deref(),
        Some("archive/old/Beta.md")
    );
    // Non-md extension matches on full name.
    assert_eq!(
        resolve_vault_note_by_name(&entries, "Gamma.pdf").as_deref(),
        Some("Gamma.pdf")
    );
    // Only the final path component is used as the target name.
    assert_eq!(
        resolve_vault_note_by_name(&entries, "folder/Alpha").as_deref(),
        Some("notes/Alpha.md")
    );
    // Shortest path wins when paths differ in length.
    assert_eq!(
        resolve_vault_note_by_name(&entries, "Dup").as_deref(),
        Some("a/Dup.md")
    );
    // No match.
    assert_eq!(resolve_vault_note_by_name(&entries, "Missing"), None);
}

#[test]
fn ink_path_is_derived_from_the_open_note() {
    assert_eq!(
        derive_ink_path(Some("notes/algebra.md"), "20260805-101500"),
        "notes/algebra.ink.svg"
    );
}

#[test]
fn ink_path_falls_back_to_a_timestamp_with_no_note_open() {
    assert_eq!(
        derive_ink_path(None, "20260805-101500"),
        "handwritten-20260805-101500.ink.svg"
    );
}

#[test]
fn ink_path_only_strips_an_extension_from_the_final_component() {
    // A dot in a directory name must not be mistaken for the extension.
    assert_eq!(
        derive_ink_path(Some("course-v1.2/lecture"), "20260805-101500"),
        "course-v1.2/lecture.ink.svg"
    );
}

#[test]
fn a_new_ink_page_never_takes_an_existing_pages_path() {
    use super::ink::{strip_extension, unique_ink_path};
    let taken = ["notes/algebra.ink.svg", "notes/algebra-2.ink.svg"];
    let is_taken = |p: &str| taken.contains(&p);
    assert_eq!(
        unique_ink_path("notes/fresh.ink.svg", is_taken),
        "notes/fresh.ink.svg"
    );
    assert_eq!(
        unique_ink_path("notes/algebra.ink.svg", is_taken),
        "notes/algebra-3.ink.svg"
    );
    assert_eq!(strip_extension("notes/algebra.ink.svg"), "notes/algebra");
    assert_eq!(strip_extension("notes/algebra.ink"), "notes/algebra");
}

#[test]
fn test_resolve_relative_link_path() {
    assert_eq!(
        resolve_relative_link_path(None, Some("notes/math.md"), "../science/chemistry"),
        "science/chemistry"
    );
    assert_eq!(
        resolve_relative_link_path(None, Some("notes/math.md"), "./geometry"),
        "notes/geometry"
    );
    assert_eq!(
        resolve_relative_link_path(None, None, "../science/chemistry"),
        "../science/chemistry"
    );
    assert_eq!(
        resolve_relative_link_path(None, Some("math.md"), "./geometry"),
        "geometry"
    );
}

#[test]
fn test_resolve_relative_link_path_with_vault() {
    let unique_id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let target_dir = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!("test_vault_{}", unique_id));
    let sub_dir = target_dir.join("subdir");
    std::fs::create_dir_all(&sub_dir).unwrap();

    let target_file = sub_dir.join("another_file.md");
    std::fs::write(&target_file, "content").unwrap();

    let vault_root = target_dir.to_str().unwrap();
    let active_path = "subdir/active.md";

    let resolved = resolve_relative_link_path(Some(vault_root), Some(active_path), "another_file");
    assert_eq!(resolved, "subdir/another_file");

    let _ = std::fs::remove_dir_all(&target_dir);
}

#[test]
fn test_new_entry_parent_follows_only_visible_selection() {
    let entry = |path: &str, is_dir: bool| md_editor_core::types::FileEntry {
        path: path.to_string(),
        name: path.rsplit('/').next().unwrap().to_string(),
        is_dir,
    };
    let entries = vec![
        entry("notes", true),
        entry("notes/a.md", false),
        entry("notes/deep", true),
        entry("root.md", false),
    ];
    let expanded: std::collections::BTreeSet<String> = ["notes".to_string()].into();
    let parent = |selected| MdEditor::new_entry_parent(selected, &entries, &expanded);

    // A visible file inside a folder: new entries go beside it.
    assert_eq!(parent(Some("notes/a.md")), Some("notes".to_string()));
    // A visible folder: new entries go inside it.
    assert_eq!(parent(Some("notes/deep")), Some("notes/deep".to_string()));
    // Root-level selection, or none: vault root.
    assert_eq!(parent(Some("root.md")), None);
    assert_eq!(parent(None), None);
    // A selection that no longer exists doesn't count.
    assert_eq!(parent(Some("notes/gone.md")), None);
    // Collapsing the folder hides the selection, so it doesn't count.
    let collapsed = std::collections::BTreeSet::new();
    assert_eq!(
        MdEditor::new_entry_parent(Some("notes/a.md"), &entries, &collapsed),
        None
    );
}

#[test]
fn test_find_heading_or_widget_line() {
    let text = "Line 0\n$$E = mc^2$$ \\label{equation-1}\nLine 2\n<div id=\"figure-1\">\nLine 4\n$$E = h\\nu$$ { #equation-2 }";
    let highlighted = crate::editor::highlight::highlight_markdown(text);
    assert_eq!(
        find_heading_or_widget_line(text, &highlighted, "equation-1"),
        Some(1)
    );
    assert_eq!(
        find_heading_or_widget_line(text, &highlighted, "figure-1"),
        Some(3)
    );
    assert_eq!(
        find_heading_or_widget_line(text, &highlighted, "equation-2"),
        Some(5)
    );
    assert_eq!(
        find_heading_or_widget_line(text, &highlighted, "not-existent"),
        None
    );

    // Also test the dynamic numbering of figures and math equations
    let dynamic_text = "Here is an image:\n![Alt](image.png)\nAnd a math block:\n$$\nE = mc^2\n$$\nAnother image:\n![Alt2](pic.png)";
    let dyn_highlighted = crate::editor::highlight::highlight_markdown(dynamic_text);
    assert_eq!(
        find_heading_or_widget_line(dynamic_text, &dyn_highlighted, "figure-1"),
        Some(1)
    );
    assert_eq!(
        find_heading_or_widget_line(dynamic_text, &dyn_highlighted, "equation-1"),
        Some(3)
    );
    assert_eq!(
        find_heading_or_widget_line(dynamic_text, &dyn_highlighted, "figure-2"),
        Some(7)
    );
}

#[test]
fn insert_text_keeps_cursor_visible_after_enter_at_eof() {
    assert!(editor_command_keeps_cursor_visible(
        &EditorCommand::InsertText("\n".to_string())
    ));
}

#[test]
fn rename_updates_open_descendant_paths() {
    let mut path = Some("folder/sub/note.md".to_string());
    rename_open_path(&mut path, "folder", "renamed");
    assert_eq!(path.as_deref(), Some("renamed/sub/note.md"));
}

#[test]
fn pdf_search_scroll_targets_match_rect_not_just_page_top() {
    assert_eq!(
        crate::pdf_pane::search_match_scroll_y_from(1000.0, Some(250.0), 20.0, 792.0, 2.0, 5000.0),
        1948.0
    );
    assert_eq!(
        crate::pdf_pane::search_match_scroll_y_from(20.0, Some(780.0), 10.0, 792.0, 1.0, 5000.0),
        0.0
    );
}

#[test]
fn pdf_placeholder_size_scales_with_zoom() {
    assert_eq!(
        crate::pdf_pane::placeholder_display_size_from(Some((612.0, 792.0)), None, None, 2.0),
        (1224.0, 1584.0)
    );
}

#[test]
fn pdf_placeholder_prefers_first_page_size_over_rendered_dimensions() {
    assert_eq!(
        crate::pdf_pane::placeholder_display_size_from(
            Some((612.0, 792.0)),
            Some((300.0, 300.0)),
            Some((5000, 5000)),
            1.5,
        ),
        (918.0, 1188.0)
    );
}

#[test]
fn default_pdf_note_path_uses_pdf_name_page_and_annotation_prefix() {
    let ann = md_editor_core::pdf::PdfAnnotation {
        id: "abcdef123456".to_string(),
        document_id: "doc".to_string(),
        page_index: 4,
        kind: md_editor_core::pdf::PdfAnnotationKind::Highlight,
        color: md_editor_core::pdf::PdfAnnotationColor::Yellow,
        selected_text: "Important field result".to_string(),
        ranges: vec![],
        rects: vec![],
        note: None,
        linked_note_path: None,
        markdown_anchor: None,
        ink_stroke: None,
        created_at: 0,
        updated_at: 0,
    };

    let mut app = MdEditor::new_with_startup_file(None).0;
    app.pdf.active_path = Some("papers/My PDF File.pdf".to_string());
    assert_eq!(
        app.default_pdf_note_path(&ann),
        "pdf-notes/my-pdf-file-p5-abcdef12.md"
    );
}

#[test]
fn same_file_search_result_does_not_reload_open_buffer() {
    assert!(!search_result_should_reload(
        Some("notes/current.md"),
        "notes/current.md"
    ));
    assert!(search_result_should_reload(
        Some("notes/current.md"),
        "notes/other.md"
    ));
}

#[test]
fn pdf_search_starts_from_the_page_being_read() {
    use super::search::first_pdf_match_from;
    let hit = |page| md_editor_core::pdf::PdfSearchMatch {
        page_index: page,
        context: String::new(),
        rects: Vec::new(),
    };
    let results = [hit(1), hit(4), hit(4), hit(9)];
    assert_eq!(first_pdf_match_from(&results, 4, true), 1);
    assert_eq!(first_pdf_match_from(&results, 5, true), 3);
    assert_eq!(
        first_pdf_match_from(&results, 10, true),
        0,
        "wraps to the top"
    );
    assert_eq!(first_pdf_match_from(&results, 5, false), 2);
    assert_eq!(
        first_pdf_match_from(&results, 0, false),
        3,
        "wraps to the end"
    );
    assert_eq!(first_pdf_match_from(&[], 3, true), 0);
}

#[test]
fn editor_cursor_move_reclaims_active_panel_from_pdf() {
    let mut app = MdEditor::new_with_startup_file(None).0;
    app.pdf.render_generation = 8;
    app.search.pdf_error = Some("keep".to_string());
    let _ = app.update_inner(Message::Pdf(PdfMessage::SearchResult(
        7,
        Err("stale result".to_string()),
    )));
    assert_eq!(app.search.pdf_error.as_deref(), Some("keep"));

    app.active_panel = ActivePanel::Pdf;
    let _ = app.update_inner(Message::Editor(EditorMessage::Command(
        EditorCommand::SetCursor {
            line: 0,
            col: 0,
            affinity: crate::editor::buffer::Affinity::Downstream,
        },
    )));
    assert_eq!(app.active_panel, ActivePanel::Markdown);
}

#[test]
fn graph_toggle_and_escape_preserve_the_open_document_mode() {
    let mut app = MdEditor::new_with_startup_file(None).0;
    app.graph.visible = false;
    app.vault.root = Some("/test-vault".to_string());
    app.graph
        .set_snapshot(md_editor_core::types::GraphSnapshot::default());
    app.active_path = Some("notes/current.md".to_string());

    let _ = app.update_inner(Message::Graph(GraphMessage::Toggle));
    assert!(app.graph.visible);

    let _ = app.update_inner(Message::KeyboardShortcut(Shortcut::Escape));
    assert!(!app.graph.visible);
    assert_eq!(app.active_path.as_deref(), Some("notes/current.md"));
}

#[test]
fn graph_shortcut_is_a_noop_without_a_vault() {
    let mut app = MdEditor::new_with_startup_file(None).0;
    app.vault.root = None;
    app.graph.visible = false;

    let _ = app.update_inner(Message::Graph(GraphMessage::Toggle));

    assert!(!app.graph.visible);
    assert!(
        !app.title(iced::window::Id::unique())
            .contains("Knowledge Graph")
    );
}

#[test]
fn stale_pdf_identity_result_cannot_attach_to_another_document() {
    let mut app = MdEditor::new_with_startup_file(None).0;
    app.pdf.document_generation = 8;
    app.pdf.active_path = Some("current.pdf".to_string());
    app.pdf.document_id = None;

    let _ = app.update_inner(Message::Pdf(PdfMessage::DocumentIdComputed(
        7,
        Some((
            "current.pdf".to_string(),
            "stale-id".to_string(),
            10,
            Some(1),
        )),
    )));
    assert!(app.pdf.document_id.is_none());

    let _ = app.update_inner(Message::Pdf(PdfMessage::DocumentIdComputed(
        8,
        Some((
            "other.pdf".to_string(),
            "wrong-file".to_string(),
            10,
            Some(1),
        )),
    )));
    assert!(app.pdf.document_id.is_none());

    // A zoom change bumps only the render generation; the id still lands.
    app.pdf.render_generation = 42;
    let _ = app.update_inner(Message::Pdf(PdfMessage::DocumentIdComputed(
        8,
        Some((
            "current.pdf".to_string(),
            "current-id".to_string(),
            10,
            Some(1),
        )),
    )));
    assert_eq!(app.pdf.document_id.as_deref(), Some("current-id"));
}

#[test]
fn ctrl_shortcuts_a_focused_widget_captured_do_not_fire_app_actions() {
    use iced::event::Status;
    use iced::keyboard::{Key, Modifiers};
    let b = Key::Character("b".into());

    // Ctrl+B in the editor is bold (captured): the sidebar must not toggle.
    assert!(
        super::subscription::keyboard_message(
            &b,
            Modifiers::CTRL,
            Status::Captured,
            false,
            false,
            false,
            false,
        )
        .is_none()
    );
    // Nothing focused claimed it: the app shortcut runs.
    assert!(matches!(
        super::subscription::keyboard_message(
            &b,
            Modifiers::CTRL,
            Status::Ignored,
            false,
            false,
            false,
            false,
        ),
        Some(Message::KeyboardShortcut(Shortcut::ToggleSidebar))
    ));
    // Unmodified keys and Escape keep working regardless.
    assert!(matches!(
        super::subscription::keyboard_message(
            &Key::Named(iced::keyboard::key::Named::Escape),
            Modifiers::empty(),
            Status::Captured,
            false,
            false,
            false,
            false,
        ),
        Some(Message::KeyboardShortcut(Shortcut::Escape))
    ));
    // Ctrl+Enter while command palette is open opens the selected file to the side.
    assert!(matches!(
        super::subscription::keyboard_message(
            &Key::Named(iced::keyboard::key::Named::Enter),
            Modifiers::CTRL,
            Status::Ignored,
            false,
            false,
            true,
            false,
        ),
        Some(Message::Shell(
            crate::messages::ShellMessage::CommandPaletteOpenToSide
        ))
    ));
    // Graph keyboard node navigation & pin when uncaptured; typing in search does not trigger it.
    assert!(matches!(
        super::subscription::keyboard_message(
            &Key::Named(iced::keyboard::key::Named::Tab),
            Modifiers::empty(),
            Status::Ignored,
            false,
            false,
            false,
            true,
        ),
        Some(Message::Graph(crate::messages::GraphMessage::CycleNode(1)))
    ));
    assert!(matches!(
        super::subscription::keyboard_message(
            &Key::Named(iced::keyboard::key::Named::Tab),
            Modifiers::SHIFT,
            Status::Ignored,
            false,
            false,
            false,
            true,
        ),
        Some(Message::Graph(crate::messages::GraphMessage::CycleNode(-1)))
    ));
    assert!(matches!(
        super::subscription::keyboard_message(
            &Key::Character("p".into()),
            Modifiers::empty(),
            Status::Ignored,
            false,
            false,
            false,
            true,
        ),
        Some(Message::Graph(
            crate::messages::GraphMessage::ToggleSelectedPin
        ))
    ));
    assert!(
        super::subscription::keyboard_message(
            &Key::Character("p".into()),
            Modifiers::empty(),
            Status::Captured,
            false,
            false,
            false,
            true,
        )
        .is_none()
    );
}

#[test]
fn literal_replace_all_inserts_dollar_signs_verbatim() {
    let mut app = MdEditor::new_with_startup_file(None).0;
    app.active_path = Some("prices.md".to_string());
    app.editor.buffer = DocBuffer::from_text("price: PRICE");
    app.search.query = "price".to_string();
    app.search.replace = "$5".to_string();

    // Plain text, either case mode: the replacement is text, not a template.
    for match_case in [false, true] {
        app.editor.buffer = DocBuffer::from_text("price: price");
        app.search.match_case = match_case;
        app.search.regex = false;
        let (count, _) = app.replace_all_in_current_document().unwrap();
        assert_eq!(count, 2);
        assert_eq!(
            app.editor.buffer.text(),
            "$5: $5",
            "match_case={match_case}"
        );
    }

    // Regex mode keeps capture-group expansion.
    app.editor.buffer = DocBuffer::from_text("a1 b2");
    app.search.regex = true;
    app.search.query = r"([a-z])(\d)".to_string();
    app.search.replace = "$2$1".to_string();
    let _ = app.replace_all_in_current_document().unwrap();
    assert_eq!(app.editor.buffer.text(), "1a 2b");
}

/// Parse a registry chord ("Ctrl Shift T", "F6", "Esc") into what the
/// keyboard subscription receives.
fn parse_chord(chord: &str) -> (iced::keyboard::Key, iced::keyboard::Modifiers) {
    use iced::keyboard::key::Named;
    use iced::keyboard::{Key, Modifiers};
    let mut modifiers = Modifiers::empty();
    let mut key = None;
    for part in chord.split_whitespace() {
        match part {
            "Ctrl" => modifiers |= Modifiers::CTRL,
            "Shift" => modifiers |= Modifiers::SHIFT,
            "Alt" => modifiers |= Modifiers::ALT,
            "Tab" => key = Some(Key::Named(Named::Tab)),
            "Esc" => key = Some(Key::Named(Named::Escape)),
            "F2" => key = Some(Key::Named(Named::F2)),
            "F6" => key = Some(Key::Named(Named::F6)),
            "F11" => key = Some(Key::Named(Named::F11)),
            other => key = Some(Key::Character(other.to_lowercase().into())),
        }
    }
    (key.expect("chord names a key"), modifiers)
}

/// The shortcut registry is what menus, tooltips, the palette and Settings
/// show; the keyboard subscription must do what it says, or a tooltip lies.
#[test]
fn every_registry_chord_triggers_its_shortcut() {
    use crate::messages::{InkMessage, TabsMessage};
    for spec in crate::shortcuts::REGISTRY
        .iter()
        .filter(|s| !s.chord.is_empty())
    {
        let (key, modifiers) = parse_chord(spec.chord);
        let message = super::subscription::keyboard_message(
            &key,
            modifiers,
            iced::event::Status::Ignored,
            false,
            false,
            false,
            false,
        );
        let matches = match (&message, spec.shortcut) {
            (Some(Message::KeyboardShortcut(got)), want) => *got == want,
            // Equivalents the registry names by their user-facing shortcut.
            (Some(Message::Tabs(TabsMessage::MruNext)), Shortcut::NextTab)
            | (Some(Message::Tabs(TabsMessage::MruPrevious)), Shortcut::PreviousTab)
            | (Some(Message::Ink(InkMessage::Toggle)), Shortcut::Handwriting) => true,
            _ => false,
        };
        assert!(
            matches,
            "{} ({}) produced {message:?}",
            spec.label, spec.chord
        );
    }
}

#[test]
fn loose_pdf_search_matches_hyphenated_line_breaks() {
    let re = regex::RegexBuilder::new(&super::search::loose_pdf_pattern("the algorithm runs"))
        .case_insensitive(true)
        .build()
        .unwrap();
    for text in [
        "the algorithm runs",
        "the algo-\r\nrithm\nruns",
        "the algo\u{AD}rithm  runs",
        "the al-\n  gorithm runs",
    ] {
        assert!(re.is_match(text), "{text:?}");
    }
    assert!(
        !re.is_match("the algo rithm runs"),
        "a plain space inside a word"
    );
}

#[test]
fn automatic_pdf_fit_stops_at_200_percent_but_a_requested_fit_fills_the_pane() {
    let mut app = MdEditor::new_with_startup_file(None).0;
    app.showing_pdf = true;
    app.pdf.active_path = Some("narrow.pdf".to_string());
    app.pdf.total_pages = 1;
    app.pdf.page_sizes = vec![Some((400.0, 600.0))];
    app.pdf.viewport_width = Some(2048.0);
    let send = |app: &mut MdEditor, message| {
        let _ = app.update(Message::Pdf(message));
        app.pdf.zoom
    };

    assert_eq!(send(&mut app, PdfMessage::FitToWidth), PDF_FIT_MAX_ZOOM);
    assert_eq!(
        send(&mut app, PdfMessage::FitToWidthClicked),
        PDF_MAX_ZOOM,
        "a requested fit uses the space, up to the zoom limit"
    );
    app.pdf.viewport_width = Some(1248.0);
    assert_eq!(
        send(&mut app, PdfMessage::FitToWidth),
        3.0,
        "a refit after a resize keeps filling the pane"
    );
    send(&mut app, PdfMessage::ZoomChanged(1.0));
    assert!(!app.pdf.fit_fills_pane, "an explicit zoom ends the fill");
    assert_eq!(send(&mut app, PdfMessage::FitToWidth), PDF_FIT_MAX_ZOOM);
}

#[test]
fn an_alt_drag_on_the_pdf_puts_a_live_crop_in_the_open_note_or_on_the_clipboard() {
    let mut app = MdEditor::new_with_startup_file(None).0;
    app.pdf.active_path = Some("papers/paper.pdf".to_string());
    app.pdf.total_pages = 3;
    app.pdf.page_sizes = vec![None, Some((600.0, 800.0)), None];
    let region = iced::Rectangle {
        x: 0.25,
        y: 0.5,
        width: 0.5,
        height: 0.25,
    };

    let _ = app.update(Message::Pdf(PdfMessage::RegionSelected(1, region)));
    assert!(
        app.ui
            .toast
            .as_deref()
            .is_some_and(|t| t.contains("Copied")),
        "no note open: {:?}",
        app.ui.toast
    );

    app.active_path = Some("notes/reading.md".to_string());
    app.editor.buffer = crate::editor::buffer::DocBuffer::from_text("Intro");
    app.editor
        .buffer
        .execute(crate::editor::buffer::EditorCommand::MoveCursor {
            movement: crate::editor::buffer::Movement::DocEnd,
            extend: false,
        });
    let _ = app.update(Message::Pdf(PdfMessage::RegionSelected(1, region)));
    let text = app.editor.buffer.text();
    assert!(
        text.contains("![paper, p. 2](pdf://papers/paper.pdf?page=2&crop=150,400,300,200)"),
        "{text}"
    );
    assert!(
        text.starts_with("Intro\n"),
        "on its own line after the caret's: {text}"
    );

    let _ = app.update(Message::Pdf(PdfMessage::RegionSelected(0, region)));
    assert_eq!(
        app.editor.buffer.text(),
        text,
        "page size unknown: nothing inserted"
    );
}

struct TestVaultDir(std::path::PathBuf);

impl TestVaultDir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "md-editor-app-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TestVaultDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn open_pdf_resets_stale_scroll_and_total_pages_and_fit_does_not_stick_programmatic_scroll() {
    let temp = TestVaultDir::new();
    let pdf_a = temp.path().join("a.pdf");
    let pdf_b = temp.path().join("b.pdf");
    std::fs::write(&pdf_a, b"%PDF-1.4\n").unwrap();
    std::fs::write(&pdf_b, b"%PDF-1.4\n").unwrap();

    let mut app = MdEditor::new_with_startup_file(None).0;
    app.vault.root = Some(temp.path().to_string_lossy().into_owned());
    app.showing_pdf = true;
    app.pdf.active_path = Some("a.pdf".to_string());
    app.pdf.total_pages = 500;
    app.pdf.current_page = 42;
    app.pdf.scroll_y = 25_000.0;
    app.pdf.zoom = 1.5;

    let _ = app.open_pdf("b.pdf");
    assert_eq!(app.pdf.total_pages, 0);
    assert_eq!(app.pdf.current_page, 0);
    assert_eq!(app.pdf.scroll_y, 0.0);
    assert!(!app.pdf.programmatic_scroll);
    assert_eq!(app.pdf.toc_target_page, None);

    // Early ViewportMeasured or PageSizesLoaded before Loaded must NOT trigger
    // FitToWidth / populate pending_pages while total_pages == 0.
    let render_gen = app.pdf.render_generation;
    let _ = app.update_inner(Message::Pdf(PdfMessage::ViewportMeasured(iced::Size::new(
        900.0, 700.0,
    ))));
    let _ = app.update_inner(Message::Pdf(PdfMessage::PageSizesLoaded(
        render_gen,
        "b.pdf".to_string(),
        vec![(612.0, 792.0); 3],
    )));
    assert!(app.pdf.pending_pages.is_empty());

    // Now Loaded arrives and FitToWidth runs at scroll_y = 0.0.
    let doc_gen = app.pdf.document_generation;
    let _ = app.update_inner(Message::Pdf(PdfMessage::Loaded(doc_gen, Ok(3))));
    let _ = app.update_inner(Message::Pdf(PdfMessage::FitToWidth));

    assert_eq!(app.pdf.total_pages, 3);
    assert_eq!(app.pdf.current_page, 0);
    assert_eq!(app.pdf.scroll_y, 0.0);
    assert!(
        !app.pdf.programmatic_scroll,
        "no-op scroll_to(0.0) must not stick programmatic_scroll"
    );
    assert_eq!(app.pdf.toc_target_page, None);
    assert!(
        app.pdf.pending_pages.contains(&0),
        "page 0 must be queued for rendering immediately: {:?}",
        app.pdf.pending_pages
    );
}

#[test]
fn restoring_pdf_with_explicit_zoom_and_nonzero_scroll_on_page_zero_renders_viewport() {
    let temp = TestVaultDir::new();
    let pdf_b = temp.path().join("b.pdf");
    std::fs::write(&pdf_b, b"%PDF-1.4\n").unwrap();

    let mut app = MdEditor::new_with_startup_file(None).0;
    app.vault.root = Some(temp.path().to_string_lossy().into_owned());
    app.ui.window_height = 600.0;
    let saved = crate::tabs::TabView::Pdf {
        page: 0,
        zoom: 1.5,
        fit_to_width: false,
        fit_fills_pane: false,
        scroll_y: 420.0,
    };
    let _ = app.open_pdf_restoring_view("b.pdf", Some(saved));
    assert!(!app.pdf.fit_to_width);
    assert_eq!(app.pdf.scroll_y, 420.0);

    let doc_gen = app.pdf.document_generation;
    let _ = app.update_inner(Message::Pdf(PdfMessage::Loaded(doc_gen, Ok(5))));
    assert_eq!(app.pdf.scroll_y, 420.0);
    assert!(app.pdf.pending_pages.contains(&0));
}

#[test]
fn clicking_a_tag_link_opens_global_search_with_hash_query_and_matches() {
    let temp = TestVaultDir::new();
    std::fs::write(
        temp.path().join("alpha.md"),
        "Notes on #ml/attention and transformers.\n",
    )
    .unwrap();
    std::fs::write(
        temp.path().join("beta.md"),
        "---\ntags: [ml]\n---\n\nOverview.\n",
    )
    .unwrap();

    let mut app = MdEditor::new_with_startup_file(None).0;
    let vault_path = temp.path().to_string_lossy().into_owned();
    md_editor_core::vault::set_vault_root(&app.state, &vault_path).unwrap();
    app.vault.root = Some(vault_path);

    let _ = app.on_sidebar_file_clicked("tag:ml".to_string());
    assert!(app.search.visible);
    assert_eq!(app.search.query, "#ml");
    let paths: Vec<&str> = app.search.results.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, vec!["alpha.md", "beta.md"]);
}

#[test]
fn tag_autocomplete_triggers_for_tags_and_ignores_heading_at_col_zero() {
    let temp = TestVaultDir::new();
    std::fs::write(temp.path().join("a.md"), "Body #ml and #ml/attention\n").unwrap();

    let mut app = MdEditor::new_with_startup_file(None).0;
    let vault_path = temp.path().to_string_lossy().into_owned();
    md_editor_core::vault::set_vault_root(&app.state, &vault_path).unwrap();
    app.vault.root = Some(vault_path);
    app.active_path = Some("b.md".to_string());

    // Typing `#` at column 0 must NOT open completion (user may be writing `# Title`).
    let _ = app.run_editor_command(EditorCommand::InsertText("#".to_string()));
    assert!(app.editor.completion.is_none());

    // Typing `# Title` keeps completion closed.
    let _ = app.run_editor_command(EditorCommand::InsertText(" Title\n".to_string()));
    assert!(app.editor.completion.is_none());

    // Typing `see #m` opens tag completion with `#ml` and `#ml/attention`.
    let _ = app.run_editor_command(EditorCommand::InsertText("see #m".to_string()));
    let completion = app.editor.completion.as_ref().expect("tag completion open");
    assert_eq!(completion.kind, crate::autocomplete::CompletionKind::Tag);
    assert!(completion.items.iter().any(|i| i.label == "#ml"));
}
