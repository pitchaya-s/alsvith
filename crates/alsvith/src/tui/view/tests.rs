use alsvith_core::{Status, ToolResult};
use alsvith_local::config::LoadedConfig;
use alsvith_protocol::{Effect, Plan, ProposedReview};
use ratatui::{Terminal, backend::TestBackend, style::Modifier};

use super::*;
use crate::tui::entry::{Entry, Role};
use alsvith_local::config::presentation::Presentation;

fn default_markdown(source: &str, width: usize) -> Vec<Line<'static>> {
    markdown::render(
        source,
        width,
        &Presentation::default().markdown,
        Palette::default(),
    )
    .into_iter()
    .map(|row| row.line)
    .collect()
}

#[test]
fn markdown_preserves_inline_styles_through_wrapping() {
    let rows = default_markdown(
        "View **important evidence** and *open notes*.\n\n> Older result.",
        16,
    );
    let spans = rows.iter().flat_map(|row| &row.spans).collect::<Vec<_>>();
    for word in ["important", "evidence"] {
        assert!(
            spans.iter().any(|span| span.content.contains(word)
                && span.style.add_modifier.contains(Modifier::BOLD))
        );
    }
    assert!(
        spans.iter().any(|span| span.content.contains("open")
            && span.style.add_modifier.contains(Modifier::ITALIC))
    );
    assert!(
        rows.iter()
            .any(|row| row.spans.first().is_some_and(|span| span.content == "| "))
    );
    assert!(rows.iter().all(|row| row.width() <= 16));
}

#[test]
fn markdown_tables_align_columns_and_stack_when_space_runs_out() {
    let document = "| Check | Result |\n| :--- | ---: |\n| Linux | Passed |\n| Resize | Pending |";
    let plain = |width| {
        default_markdown(document, width)
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
    };
    let wide = plain(36);
    assert_eq!(
        wide,
        [
            "╭────────┬─────────╮",
            "│ Check  │  Result │",
            "├────────┼─────────┤",
            "│ Linux  │  Passed │",
            "│ Resize │ Pending │",
            "╰────────┴─────────╯",
        ]
    );
    let narrow = plain(13);
    assert!(narrow.iter().any(|row| row.contains("Check ·")));
    assert!(narrow.iter().any(|row| row.contains("Pending")));
    assert!(narrow.iter().all(|row| row.width() <= 13));
}

#[test]
fn markdown_tables_fit_compact_columns_and_align_multiline_cells() {
    let document = "| OS | API | DB | CI | UI | VM | DNS | MCP |\n\
                    | --- | --- | --- | --- | --- | --- | --- | --- |\n\
                    | OK | OK | OK | OK | OK | OK | OK | OK |\n\n\
                    | Item | Detail |\n| --- | --- |\n| Read | First line<br />Second line |";
    let lines = default_markdown(document, 58);
    assert!(lines.iter().all(|row| row.width() <= 58));
    let plain: Vec<_> = lines.iter().map(ToString::to_string).collect();
    assert_eq!(plain[1], "│ OS │ API │ DB │ CI │ UI │ VM │ DNS │ MCP │");
    assert!(plain.iter().any(|line| line == "│ Read │ First line  │"));
    assert!(plain.iter().any(|line| line == "│      │ Second line │"));
}

#[test]
fn markdown_table_borders_align_with_wide_glyphs_in_narrow_columns() {
    let mut settings = Presentation::default().markdown;
    settings.tables.min_column_width = 1;
    let table = "| 名称 | 状態 |\n| --- | --- |\n| 東京 | 完了 |";
    let rows = markdown::render(table, 11, &settings, Palette::default());
    assert!(rows[0].line.to_string().starts_with('╭'));
    for row in rows.iter().filter(|row| row.line.width() > 0) {
        assert_eq!(row.line.width(), 11, "{}", row.line);
    }
}

struct Fixture {
    editor: Editor,
    transcript: Transcript,
    settings: Ui,
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            editor: Editor::default(),
            transcript: Transcript::default(),
            settings: Ui {
                theme: "mono".into(),
                ..Ui::default()
            },
        }
    }
}

impl Fixture {
    fn view(&self) -> View<'_> {
        View {
            info: SessionInfo::default(),
            title: "Fixture conversation",
            metadata: "Personal · fixture-model",
            editor: &self.editor,
            submap: None,
            editor_focused: true,
            transcript: &self.transcript,
            stream: "",
            reasoning_stream: "",
            attachments: Vec::new(),
            status: [
                "workspace · profile".into(),
                "1 running".into(),
                "fixture-model · Context ~5% · 1 review".into(),
            ],
            hints: "Enter send · Ctrl+J newline · F1 palette",
            review_pending: false,
            question_pending: false,
            settings: &self.settings,
            layout: None,
            theme_name: &self.settings.theme,
            theme: None,
            suggestions: None,
            welcome_commands: Some(&["sessions", "tools"]),
            clipboard_toast: false,
            panel_focused: true,
            prompt_placement: None,
            panel_switch: None,
            overlay: None,
        }
    }
}

fn snapshot(width: u16, height: u16, view: &View<'_>) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    let frame = terminal
        .draw(|frame| {
            render(frame, view);
        })
        .unwrap();
    frame
        .buffer
        .content()
        .chunks(usize::from(width))
        .map(|cells| cells.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn declared_settings(source: &str) -> Ui {
    let file = tempfile::Builder::new().suffix(".lua").tempfile().unwrap();
    std::fs::write(file.path(), source).unwrap();
    let mut ui = LoadedConfig::load(file.path().to_owned())
        .unwrap()
        .settings
        .ui;
    ui.theme = "mono".into();
    ui
}

#[test]
fn welcome_centers_the_draft_and_chrome_then_gives_way_to_wide_chat() {
    fn viewports(view: &View<'_>, height: u16) -> Viewports {
        let mut terminal = Terminal::new(TestBackend::new(132, height)).unwrap();
        let mut displayed = Viewports::default();
        terminal
            .draw(|frame| {
                displayed = render(frame, view).viewports;
            })
            .unwrap();
        displayed
    }

    let mut fixture = Fixture::default();
    let centered = viewports(&fixture.view(), 24);
    let editor = centered.composer.unwrap();
    let screen = snapshot(132, 24, &fixture.view());
    let row = |text| screen.lines().position(|line| line.contains(text)).unwrap();
    assert!(row("Alsvith") > 0 && row("Alsvith") < usize::from(editor.y));
    assert!(row("workspace | profile") >= usize::from(editor.bottom()));
    assert!(row("/tools") > row("workspace | profile"));
    assert_eq!(centered.shortcuts.len(), 2);
    let tools = &centered.shortcuts[1];
    assert_eq!(usize::from(tools.area.y), row("/tools"));
    assert_eq!(
        usize::from(tools.area.x),
        screen
            .lines()
            .nth(row("/tools"))
            .unwrap()
            .find("/tools")
            .unwrap()
    );
    assert!(editor.x > 0);
    let compact = viewports(&fixture.view(), 12);
    assert!(compact.shortcuts.is_empty());

    fixture.settings.presentation.welcome.enabled = false;
    let anchored = viewports(&fixture.view(), 24).composer.unwrap();
    assert!(editor.y < anchored.y);
    assert_eq!((anchored.x, anchored.width), (2, 128));
    assert_eq!(compact.composer, viewports(&fixture.view(), 12).composer);

    fixture.settings.presentation.welcome.enabled = true;
    let resumed = View {
        welcome_commands: None,
        ..fixture.view()
    };
    assert_eq!(viewports(&resumed, 24).composer, Some(anchored));

    fixture
        .transcript
        .push(Entry::message(Role::Assistant, "Earlier reply"));
    let active = viewports(&fixture.view(), 24);
    assert_eq!(active.composer, Some(anchored));
    assert!(active.shortcuts.is_empty());

    fixture.settings.reading_width = Some(70);
    assert_eq!(viewports(&fixture.view(), 24).composer.unwrap().width, 72);
    fixture.settings.reading_width = None;
    fixture.settings.presentation.edge_padding = 0;
    let full = viewports(&fixture.view(), 24).composer.unwrap();
    assert_eq!((full.x, full.width), (0, 132));
}

#[test]
fn command_overlay_keeps_the_selected_row_above_the_draft_at_narrow_heights() {
    use crate::tui::suggestions::{Suggestion, Suggestions};

    let mut fixture = Fixture::default();
    fixture.editor.insert("/");
    fixture.settings.presentation.command_suggestions.max_rows = 2;
    let commands = Suggestions {
        rows: ["/agent", "/attach", "/branch", "/model"]
            .into_iter()
            .map(|name| Suggestion {
                text: name.into(),
                label: "Fixture command",
            })
            .collect(),
        selected: 3,
    };
    let view = View {
        suggestions: Some(&commands),
        ..fixture.view()
    };
    for height in 3..=12 {
        let screen = snapshot(42, height, &view);
        let selected = screen.find("/model").unwrap_or_else(|| panic!("{screen}"));
        assert!(selected < screen.find("> /").unwrap(), "{screen}");
        assert!(!screen.contains("/agent"), "{screen}");
    }
}

#[test]
fn declared_slots_order_reactive_components_and_keep_the_draft() {
    let mut fixture = Fixture {
        settings: declared_settings(
            r#"return {
  ui = {
    presentation = {
      slots = { "composer", "status", "transcript", "header" },
      header = { "live", "title" },
      status = {
        left = { "attachments" },
        center = alsvith.array({}),
        right = alsvith.array({}),
      },
      components = {
        live = {
          text = "Streaming in {mode} mode",
          when = "streaming",
        },
        attachments = {
          text = "{?has_attachments}{attachment_count} file attached{/}",
        },
      },
    },
  },
}"#,
        ),
        ..Fixture::default()
    };
    fixture.editor.insert("draft");
    fixture
        .transcript
        .push(Entry::message(Role::Assistant, "previous"));
    let mut view = fixture.view();
    view.stream = "incoming";
    view.attachments = vec!["note.md".into()];
    let live = snapshot(42, 14, &view);
    let lines = live.lines().map(str::trim_end).collect::<Vec<_>>();
    assert_eq!(
        lines,
        [
            "  ----------------------------------------",
            "> draft",
            "  Attached (1)  note.md",
            "  1 file attached",
            "  previous",
            "",
            "  incoming",
            "",
            "",
            "",
            "",
            "",
            "  Streaming in Insert mode",
            "  Fixture conversation",
        ]
    );
    view.stream = "";
    view.attachments = Vec::new();
    let idle = snapshot(42, 14, &view);
    for text in ["Streaming in", "file attached", "Personal", "F1 palette"] {
        assert!(!idle.contains(text), "unexpected {text:?}\n{idle}");
    }
    assert!(
        idle.lines()
            .last()
            .unwrap()
            .trim_start()
            .starts_with("Fixture conversation")
    );
    let tiny = snapshot(12, 1, &view);
    assert!(tiny.trim().ends_with("draft"), "{tiny}");
}

#[test]
fn custom_tool_title_follows_disclosure_and_keeps_outcome() {
    let mut fixture = Fixture {
        settings: declared_settings(
            r#"return {
  ui = {
    presentation = {
      slots = { "transcript", "composer" },
      tool_title = "Job {tool.label}{?tool.has_source} from {tool.source}{/}{?tool.expanded} (open){/}",
    },
  },
}"#,
        ),
        ..Fixture::default()
    };
    for source in [Some("note.md"), None] {
        fixture.transcript.push(Entry::tool(
            &ToolResult {
                call_id: "tool-call".into(),
                name: "files_read".into(),
                status: if source.is_some() {
                    Status::Completed
                } else {
                    Status::Failed
                },
                content: "Literal **detail**".into(),
                source: source.map(str::to_owned),
                media: Vec::new(),
            },
            false,
        ));
    }
    let collapsed = snapshot(62, 12, &fixture.view());
    assert!(
        collapsed.contains("[+] Job Read from note.md | done"),
        "{collapsed}"
    );
    assert!(collapsed.contains("[+] Job Read | failed"), "{collapsed}");
    assert!(!collapsed.contains("Literal **detail**"));

    fixture.transcript.toggle(false);
    let mut view = fixture.view();
    view.editor_focused = false;
    let expanded = snapshot(62, 12, &view);
    assert!(
        expanded.contains("> [-] Job Read (open) | failed"),
        "{expanded}"
    );
    assert!(expanded.contains("Literal **detail**"), "{expanded}");

    fixture.settings.presentation = declared_settings(
        r#"return {
  ui = { presentation = { renderers = { files_read = { output = "markdown" } } } },
}"#,
    )
    .presentation;
    let styled = snapshot(62, 12, &fixture.view());
    assert!(styled.contains("Literal detail"), "{styled}");
    assert!(!styled.contains("Literal **detail**"), "{styled}");
}

#[test]
fn a_todo_update_shows_its_items_with_the_declared_markers() {
    let mut fixture = Fixture {
        settings: declared_settings(
            r#"return {
  ui = {
    presentation = {
      slots = { "transcript", "composer" },
      todo = { done = { marker = { text = "ok " } } },
    },
  },
}"#,
        ),
        ..Fixture::default()
    };
    let mut result = ToolResult {
        call_id: "tool-call".into(),
        name: "todo_update".into(),
        status: Status::Completed,
        content: "[x] Read the parser\n[>] Add a failing test for the nested case\n[ ] Fix it"
            .into(),
        source: Some("1 of 3 done".into()),
        media: Vec::new(),
    };
    fixture.transcript.push(Entry::tool(&result, true));
    let wide = snapshot(62, 12, &fixture.view());
    assert!(wide.contains("[-] To-do 1 of 3 done | done"), "{wide}");
    for row in [
        "ok Read the parser",
        "▸ Add a failing test for the nested case",
        "☐ Fix it",
    ] {
        assert!(wide.contains(row), "{wide}");
    }
    let narrow = snapshot(24, 14, &fixture.view());
    assert!(
        narrow.contains("▸ Add a failing test") && narrow.contains("    for the nested case"),
        "{narrow}"
    );

    result.status = Status::Invalid;
    result.content = "mark at most one item in_progress".into();
    fixture.transcript.push(Entry::tool(&result, true));
    let refused = snapshot(62, 12, &fixture.view());
    assert!(
        refused.contains("mark at most one item in_progress"),
        "{refused}"
    );
}

#[test]
fn declared_labels_cover_empty_streaming_and_composer_modes() {
    let mut fixture = Fixture {
        settings: declared_settings(
            r#"return {
  ui = {
    presentation = {
      slots = { "transcript", "composer" },
      labels = {
        empty_transcript = "Ready to begin {title}",
        composer = "Compose ({mode})",
        composer_normal = "Compose ({mode})",
        streaming = "{?streaming}Receiving a reply{/}",
      },
    },
  },
}"#,
        ),
        ..Fixture::default()
    };
    let idle = snapshot(48, 8, &fixture.view());
    assert!(
        idle.contains("Ready to begin Fixture conversation"),
        "{idle}"
    );
    assert!(idle.contains("Compose (Insert)"), "{idle}");

    fixture.editor.normal = true;
    let mut view = fixture.view();
    view.stream = "hello";
    let live = snapshot(48, 8, &view);
    assert!(
        live.contains("Receiving a reply") && live.contains("hello"),
        "{live}"
    );
    assert!(
        live.contains("Compose (Normal)") && !live.contains("Ready to begin"),
        "{live}"
    );
}

#[test]
fn compact_conversation_keeps_draft_attachments_and_status() {
    let mut fixture = Fixture::default();
    fixture.editor.insert("Revisit the notes");
    fixture
        .transcript
        .push(Entry::message(Role::Assistant, "Read the **notes**."));
    let mut view = fixture.view();
    view.attachments = vec!["notes.md".into()];
    let screen = snapshot(42, 12, &view);
    for text in [
        "Read the notes.",
        "Revisit the notes",
        "Attached (1)  notes.md",
        "1 running",
        "fixture-model",
        "1 review",
        "F1 palette",
    ] {
        assert!(screen.contains(text), "missing {text:?}\n{screen}");
    }
    assert!(screen.is_ascii(), "{screen}");
}

#[test]
fn inline_review_keeps_context_controls_and_scope_during_scroll() {
    let mut fixture = Fixture {
        settings: declared_settings(
            r#"return {
  ui = {
    presentation = {
      slots = { "composer", "transcript" },
      tool_title = "Custom tool {tool.label}",
    },
  },
}"#,
        ),
        ..Fixture::default()
    };
    fixture.settings.layout = "split".into();
    fixture.editor.insert("Unrelated draft");
    fixture
        .transcript
        .push(Entry::message(Role::User, "Update the cache"));
    let request = ProposedReview {
        id: Default::default(),
        call_id: Some("edit".into()),
        tool: "files_edit".into(),
        plan: Plan {
            effect: Effect::WorkspaceEdit,
            target: "src/cache.rs".into(),
            preview: format!(
                "@@ -1,6 +1,6 @@\n-first\n+new first\n{}+last line\n",
                " context\n".repeat(30)
            ),
        },
        remember: None,
    };
    let mut view = fixture.view();
    view.review_pending = true;
    view.prompt_placement = Some(PromptPlacement::Inline);
    view.hints = "F2 review · Ctrl+T tasks";
    let pending = snapshot(42, 3, &view);
    assert!(pending.contains("F2 review") && !pending.contains("F1 palette"));
    view.overlay = Some(Overlay::Review {
        content: ReviewContent::Tool(&request),
        remember: None,
        origin: None,
        deciding: false,
        scroll: 0,
    });
    let screen = snapshot(42, 12, &view);
    for text in [
        "Review pending",
        "Workspace edit",
        "src/cache.rs",
        "+new first",
        "Ctrl+Y apply",
        "Ctrl+N decline",
        "Esc back",
    ] {
        assert!(screen.contains(text), "missing {text:?}\n{screen}");
    }
    assert!(!screen.contains("Unrelated draft") && !screen.contains("Custom tool"));
    let small = snapshot(41, 11, &view);
    assert!(small.contains("src/cache.rs") && small.contains("Resize to 42x12"));
    assert!(small.contains("Ctrl+N decline") && !small.contains("Ctrl+Y"));
    assert!(review_fits(42, 12) && !review_fits(41, 12) && !review_fits(42, 11));

    view.overlay = Some(Overlay::Review {
        content: ReviewContent::Tool(&request),
        remember: None,
        origin: None,
        deciding: false,
        scroll: usize::MAX,
    });
    let scrolled = snapshot(100, 30, &view);
    assert!(scrolled.contains("src/cache.rs") && scrolled.contains("+last line"));
    assert!(scrolled.contains("reviewed file version") && !scrolled.contains("Unrelated draft"));
    assert!(scrolled.lines().last().unwrap().contains("Ctrl+Y apply"));
    assert!(scrolled.contains("Update the cache"), "{scrolled}");
    view.prompt_placement = Some(PromptPlacement::Fullscreen);
    let expanded = snapshot(100, 30, &view);
    assert!(expanded.contains("+last line") && !expanded.contains("Update the cache"));
}

#[test]
fn inline_questions_keep_streaming_context_and_require_a_visible_answer() {
    use crate::tui::questionnaire::Questionnaire;
    let fixture = Fixture {
        settings: declared_settings(
            r#"return { ui = { reviews = { placement = "fullscreen" } } }"#,
        ),
        ..Fixture::default()
    };
    assert_eq!(
        fixture.settings.reviews.placement,
        PromptPlacement::Fullscreen
    );
    let form = Questionnaire::new(
        serde_json::from_value(serde_json::json!({
            "questions": [{"id":"destination", "mode":"text", "prompt":"Which folder?"}]
        }))
        .unwrap(),
    )
    .unwrap();
    let mut view = fixture.view();
    view.stream = "Checking the workspace";
    view.question_pending = true;
    view.prompt_placement = Some(view.settings.questions.placement);
    view.overlay = Some(Overlay::Question(QuestionView {
        form: Some(&form),
        recipient: "fixture-model",
        origin: Some("Child writer"),
        notice: None,
        sending: false,
    }));
    let screen = snapshot(80, 24, &view);
    for text in [
        "Checking the workspace",
        "Child writer",
        "Which folder?",
        "Enter send",
    ] {
        assert!(screen.contains(text), "{screen}");
    }
    for (width, height, answer_visible) in [(80, 24, true), (80, 9, true), (16, 5, false)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| {
                let rendered = render(frame, &view);
                assert_eq!(rendered.question.is_some_and(|v| v.ready), answer_visible);
                assert!(rendered.viewports.composer.is_none() && rendered.viewports.dock.is_none());
            })
            .unwrap();
    }
    view.prompt_placement = Some(PromptPlacement::Fullscreen);
    let full = snapshot(80, 24, &view);
    assert!(full.contains("Which folder?") && !full.contains("Checking the workspace"));
}

#[test]
fn detail_splits_only_when_both_panes_fit() {
    let mut fixture = Fixture::default();
    fixture.settings.layout = "split".into();
    fixture
        .transcript
        .push(Entry::message(Role::User, "Transcript stays readable"));
    let mut view = fixture.view();
    view.overlay = Some(Overlay::Detail {
        title: "Source",
        body: "first\n    indented second",
        scroll: 0,
        dockable: true,
        diff: false,
    });
    let wide = snapshot(100, 30, &view);
    assert!(
        wide.contains("Source") && wide.contains("Transcript stays readable"),
        "{wide}"
    );
    assert!(wide.contains("    indented second"), "{wide}");
    let narrow = snapshot(42, 12, &view);
    assert!(
        narrow.contains("Source") && !narrow.contains("Transcript stays readable"),
        "{narrow}"
    );
}

#[test]
fn compact_picker_follows_the_selection_and_anchored_transcript_hides_new_output() {
    let mut fixture = Fixture::default();
    fixture.transcript.push(Entry::tool(
        &ToolResult {
            call_id: "tool-call".into(),
            name: "files_read".into(),
            status: Status::Completed,
            content: "Hidden tool text".into(),
            source: Some("notes.md".into()),
            media: Vec::new(),
        },
        false,
    ));
    fixture.transcript.first();
    let mut view = fixture.view();
    view.editor_focused = false;
    view.stream = "New output";
    let anchored = snapshot(80, 24, &view);
    assert!(
        anchored.contains("> [+] Read notes.md | done"),
        "{anchored}"
    );
    assert!(!anchored.contains("New output") && !anchored.contains("Hidden tool text"));

    let rows: Vec<_> = (0..20)
        .map(|index| PickerRow {
            primary: format!("Candidate {index}"),
            detail: format!("Detail {index}"),
        })
        .collect();
    let mut query = Editor::default();
    query.set("Candidate".into());
    view.overlay = Some(Overlay::Picker {
        query_label: "Search",
        empty_text: "No matching entries",
        title: "Sessions",
        query: &query,
        rows: &rows,
        selected: 14,
        loading: false,
        notice: None,
        hint: "Enter resume · Esc back",
        placement: PickerPlacement::Fullscreen,
        name_share: 60,
    });
    let picker = snapshot(42, 12, &view);
    assert!(
        picker.contains("Search: Candidate") && picker.contains("> Candidate 14"),
        "{picker}"
    );
    assert!(
        picker.contains("Detail 14") && picker.contains("Esc back"),
        "{picker}"
    );
}

#[test]
fn picker_names_take_the_room_they_need_up_to_their_share_of_the_row() {
    let fixture = Fixture::default();
    let query = Editor::default();
    let picker = |rows: &[PickerRow], name_share| {
        let mut view = fixture.view();
        view.overlay = Some(Overlay::Picker {
            query_label: "Search",
            empty_text: "No matching entries",
            title: "Commands",
            query: &query,
            rows,
            selected: 0,
            loading: false,
            notice: None,
            hint: "Enter run · Esc back",
            placement: PickerPlacement::Fullscreen,
            name_share,
        });
        snapshot(80, 12, &view)
    };
    let row = |primary: &str, detail: &str| PickerRow {
        primary: primary.into(),
        detail: detail.into(),
    };

    // Short names leave the row to the detail, which starts three cells after the widest name.
    let commands = [
        row("/new", "Start a conversation · Ctrl+N"),
        row("/sessions", "Search or resume sessions"),
    ];
    let short = picker(&commands, 60);
    assert!(
        short.contains("> /new        Start a conversation · Ctrl+N"),
        "{short}"
    );
    assert!(
        short.contains("  /sessions   Search or resume sessions"),
        "{short}"
    );

    // Long names stop at their share of the row and the detail still shows.
    let titles = [row(&"Planning notes ".repeat(6), "Yesterday")];
    for (share, column) in [(60, 51), (30, 27)] {
        let long = picker(&titles, share);
        let line = long
            .lines()
            .find(|line| line.contains("Yesterday"))
            .unwrap();
        let before = line.split("Yesterday").next().unwrap();
        assert_eq!(before.chars().count(), column, "{long}");
    }
}

#[test]
fn disclosure_changes_apply_to_the_same_cached_entries() {
    let mut fixture = Fixture::default();
    fixture.transcript.push(Entry::tool(
        &ToolResult {
            call_id: "1".into(),
            name: "files_read".into(),
            status: Status::Completed,
            content: "first\nsecond\nthird".into(),
            source: Some("lib.rs".into()),
            media: Vec::new(),
        },
        false,
    ));
    fixture
        .transcript
        .push(Entry::assistant("Answer", "Summary text"));
    let initial = snapshot(70, 24, &fixture.view());
    assert!(initial.contains("[+] Read lib.rs"));
    assert!(!initial.contains("first"));
    let p = &mut fixture.settings.presentation;
    p.collapsed_marker = "▶".into();
    p.tool_preview = 2;
    p.reasoning.expanded = true;
    let changed = snapshot(70, 24, &fixture.view());
    assert!(changed.contains("▶ Read lib.rs") && changed.contains("second"));
    assert!(changed.contains("... more") && !changed.contains("third"));
    assert!(changed.contains("Summary text"));
    fixture.settings.presentation.reasoning.enabled = false;
    fixture.settings.presentation.tool_preview = 0;
    let hidden = snapshot(70, 24, &fixture.view());
    assert!(!hidden.contains("Summary text") && !hidden.contains("first"));
}

#[test]
fn split_inspector_yields_to_docked_pages_and_small_screens() {
    let mut fixture = Fixture::default();
    fixture
        .transcript
        .push(Entry::message(Role::Assistant, "History"));
    let mut view = fixture.view();
    view.layout = Some("split");
    view.info.agent = "reviewer".into();
    view.info.tokens = "120 in / 15 out".into();
    view.info.active.push(InspectorTask {
        label: "Check formatting".into(),
        detail: "Running".into(),
        target: None,
        needs_attention: false,
    });
    let wide = snapshot(114, 26, &view);
    for value in ["History", "reviewer", "120 in / 15 out", "Check formatting"] {
        assert!(wide.contains(value), "{wide}");
    }
    assert!(!snapshot(63, 20, &view).contains("Check formatting"));
    view.overlay = Some(Overlay::Detail {
        title: "Logs",
        body: "Activity log",
        scroll: 0,
        dockable: true,
        diff: false,
    });
    let docked = snapshot(114, 26, &view);
    assert!(docked.contains("Activity log") && !docked.contains("Check formatting"));
}

#[test]
fn every_layout_keeps_the_editor_and_surfaces_pending_input() {
    let mut fixture = Fixture::default();
    fixture.editor.insert("Continue");
    for layout in alsvith_local::config::BUILTIN_LAYOUTS {
        let mut view = fixture.view();
        view.layout = Some(layout);
        view.review_pending = true;
        view.hints = "F2 approvals · F4 questions";
        for (width, height) in [(1, 1), (8, 2), (28, 7), (75, 18), (150, 40)] {
            let screen = snapshot(width, height, &view);
            if height >= 7 {
                assert!(
                    screen.contains("Continue") && screen.contains("F2 approvals"),
                    "{layout}\n{screen}"
                );
            }
        }
    }
}
