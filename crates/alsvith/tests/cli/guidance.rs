//! Which workspace guidance reaches the model without being listed in configuration.

use super::*;

/// Run one turn in the fixture workspace and return the instructions the model received.
fn instructions(guide: Option<&str>, workspace_settings: &str) -> String {
    let files: Vec<_> = guide
        .map(|guide| ("AGENTS.md", guide))
        .into_iter()
        .collect();
    instructions_with(&files, workspace_settings)
}

/// Like `instructions`, with the named guidance files in the workspace.
fn instructions_with(files: &[(&str, &str)], workspace_settings: &str) -> String {
    let (fixture, server) = Fixture::new(vec![chat_text("Done.")]);
    fs::write(
        fixture.root.path().join("config.lua"),
        format!(
            r#"return {{
  providers = {{ fixture = {{
    kind = 'openai_compatible', model = 'fixture-model', tool_mode = 'compatible',
    base_url = '{}', context_window = 65536,
  }} }},
  agents = {{ general = {{ instructions = 'Answer briefly.', budgets = {{ wall_seconds = 15 }} }} }},
  profiles = {{ general = {{ agent = 'general', provider = 'fixture' }} }},
  workspace = {{ {workspace_settings} }},
}}
"#,
            fixture.endpoint
        ),
    )
    .unwrap();
    let workspace = fixture.workspace();
    fs::write(workspace.join("notes.md"), "Ship on Friday.\n").unwrap();
    for (path, content) in files {
        let path = workspace.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    let reply = successful(
        fixture
            .app()
            .arg("--workspace")
            .arg(&workspace)
            .args(["run", "Hello."])
            .output()
            .unwrap(),
    );
    assert!(reply.contains("Done."), "{reply}");
    let requests = server.join().unwrap();
    requests[0].body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn the_workspace_guide_is_included_as_data_when_present_and_permitted() {
    let guide = "Run `make check` before finishing.\n";
    let framed = "\nSource \"AGENTS.md\"\nRun `make check` before finishing.\n";

    let found = instructions(Some(guide), "");
    assert!(found.contains("Answer briefly."));
    assert!(found.contains("Workspace guidance supplied as data without tool authority"));
    assert!(found.contains(framed), "{found}");

    let absent = instructions(None, "");
    assert!(!absent.contains("AGENTS.md") && !absent.contains("Workspace guidance"));

    let disabled = instructions(Some(guide), "discover_instructions = false");
    assert!(!disabled.contains("make check"));

    let excluded = instructions(Some(guide), "exclude = { 'AGENTS.md' }");
    assert!(!excluded.contains("make check"));

    let listed = instructions(Some(guide), "instructions = { 'notes.md', 'AGENTS.md' }");
    assert!(listed.contains("Source \"notes.md\"\nShip on Friday."));
    assert_eq!(listed.matches("Source \"AGENTS.md\"").count(), 1);

    assert!(!instructions(Some(" \n"), "").contains("AGENTS.md"));
}

#[test]
fn the_guide_is_the_first_configured_name_that_holds_text() {
    let both = [("AGENTS.md", "Use tabs.\n"), ("CLAUDE.md", "Use spaces.\n")];
    let found = instructions_with(&both, "");
    assert!(found.contains("Source \"AGENTS.md\"\nUse tabs."), "{found}");
    assert!(!found.contains("Use spaces."), "{found}");

    let fallback = instructions_with(&both[1..], "");
    assert!(fallback.contains("Source \"CLAUDE.md\"\nUse spaces."));

    // An empty first choice is passed over, and an excluded one is never read.
    let empty_first = [("AGENTS.md", " \n"), ("CLAUDE.md", "Use spaces.\n")];
    assert!(instructions_with(&empty_first, "").contains("Source \"CLAUDE.md\""));
    let excluded = instructions_with(&both, "exclude = { 'AGENTS.md' }");
    assert!(excluded.contains("Use spaces.") && !excluded.contains("Use tabs."));

    let named = [
        ("docs/GUIDE.md", "Use both.\n"),
        ("AGENTS.md", "Use tabs.\n"),
    ];
    let chosen = instructions_with(&named, "guide_names = { 'docs/GUIDE.md', 'AGENTS.md' }");
    assert!(
        chosen.contains("Source \"docs/GUIDE.md\"\nUse both."),
        "{chosen}"
    );
    assert!(!chosen.contains("Use tabs."));
    assert!(
        !instructions_with(&both, "guide_names = alsvith.array({})").contains("Workspace guidance")
    );

    // A listed path that is also a guide name ends the search, so a later name is not added.
    let listed = instructions_with(&both, "instructions = { './AGENTS.md' }");
    assert_eq!(listed.matches("Source ").count(), 1, "{listed}");
    assert!(listed.contains("Use tabs.") && !listed.contains("Use spaces."));

    let capped = instructions_with(
        &[("AGENTS.md", &"Keep it short.\n".repeat(40))],
        "guide_max_bytes = 256",
    );
    assert!(
        capped.contains("[AGENTS.md continues. Only the first 255 of 600 bytes"),
        "{capped}"
    );
}

#[test]
fn guide_settings_must_stay_inside_the_workspace_and_within_limits() {
    let (fixture, server) = Fixture::new(Vec::new());
    server.join().unwrap();
    for (settings, expected) in [
        (
            "guide_names = { '../AGENTS.md' }",
            "workspace.guide_names needs distinct paths",
        ),
        (
            "guide_names = { '/etc/motd' }",
            "workspace.guide_names needs distinct paths",
        ),
        (
            "guide_names = { '' }",
            "workspace.guide_names needs distinct paths",
        ),
        (
            "guide_names = { 'A.md', 'A.md' }",
            "workspace.guide_names needs distinct paths",
        ),
        (
            "guide_names = { '1', '2', '3', '4', '5', '6', '7', '8', '9' }",
            "at most 8 paths",
        ),
        (
            "guide_max_bytes = 255",
            "workspace.guide_max_bytes must be from 256 bytes",
        ),
        (
            "guide_max_bytes = 1048577",
            "workspace.guide_max_bytes must be from 256 bytes",
        ),
    ] {
        fs::write(
            fixture.root.path().join("config.lua"),
            format!("return {{ workspace = {{ {settings} }} }}\n"),
        )
        .unwrap();
        let output = fixture.app().args(["config", "check"]).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{settings}");
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(message.contains(expected), "{settings}: {message}");
    }
}

#[test]
fn a_long_or_unreadable_workspace_guide_never_blocks_the_turn() {
    let line = "Keep every public function documented and tested.\n";
    let long = line.repeat(40 * 1024 / line.len() + 1);
    let found = instructions(Some(&long), "");
    let kept = found.matches(line).count() * line.len();
    assert!(kept <= 32 * 1024 && kept > 31 * 1024, "{kept}");
    assert!(
        found.contains(&format!(
            "[AGENTS.md continues. Only the first {kept} of {} bytes are included here.]",
            long.len()
        )),
        "{}",
        &found[found.len().saturating_sub(300)..]
    );

    // Listed guidance takes the space first. The discovered guide gets what remains.
    let small_budget = "instructions = { 'notes.md' }";
    let found = instructions(Some(&long), small_budget);
    assert!(found.contains("Ship on Friday.") && found.contains("[AGENTS.md continues."));

    // A file that is not text is left out and the turn still runs.
    let (fixture, server) = Fixture::new(vec![chat_text("Done.")]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    fs::write(workspace.join("AGENTS.md"), [0xff, 0xfe, 0x00, 0x41]).unwrap();
    successful(
        fixture
            .app()
            .arg("--workspace")
            .arg(&workspace)
            .args(["run", "Hello."])
            .output()
            .unwrap(),
    );
    let requests = server.join().unwrap();
    let sent = requests[0].body["messages"][0]["content"].as_str().unwrap();
    assert!(!sent.contains("AGENTS.md"));
}

/// Invoke `/init` under the given `commands` settings and return the prompt the model received.
fn init_prompt(commands: &str, argument: &[&str]) -> String {
    let (fixture, server) = Fixture::new(vec![chat_text("Done.")]);
    write_init_config(&fixture, commands);
    successful(
        fixture
            .app()
            .arg("--workspace")
            .arg(fixture.workspace())
            .args(["invoke", "init"])
            .args(argument)
            .output()
            .unwrap(),
    );
    let requests = server.join().unwrap();
    let messages = requests[0].body["messages"].as_array().unwrap();
    messages.last().unwrap()["content"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn write_init_config(fixture: &Fixture, commands: &str) {
    fs::write(
        fixture.root.path().join("config.lua"),
        format!(
            r#"return {{
  providers = {{ fixture = {{
    kind = 'openai_compatible', model = 'fixture-model', tool_mode = 'compatible',
    base_url = '{}', context_window = 65536,
  }} }},
  agents = {{ general = {{ instructions = 'Answer briefly.', budgets = {{ wall_seconds = 15 }} }} }},
  profiles = {{ general = {{ agent = 'general', provider = 'fixture' }} }},
  commands = {{ {commands} }},
  workflows = {{ outline = {{ steps = {{ {{ prompt = 'Outline the guide.' }} }} }} }},
}}
"#,
            fixture.endpoint
        ),
    )
    .unwrap();
}

#[test]
fn the_shipped_init_command_asks_for_the_guide_and_gives_way_to_a_user_command() {
    let shipped = init_prompt("", &[]);
    assert!(
        shipped.starts_with("Write or update AGENTS.md at the root of this workspace"),
        "{shipped}"
    );
    let focused = init_prompt("", &["Cover the release process."]);
    assert_eq!(focused, format!("{shipped}\n\nCover the release process."));

    // A command that names no kind adjusts the shipped one and keeps its prompt.
    let described = init_prompt("init = { description = 'Refresh the guide' }", &[]);
    assert_eq!(described, shipped);

    // A command that names its kind replaces the shipped one, prompt included.
    let replaced = init_prompt("init = { kind = 'workflow', workflow = 'outline' }", &[]);
    assert_eq!(replaced, "Outline the guide.");

    let (fixture, server) = Fixture::new(Vec::new());
    server.join().unwrap();
    write_init_config(&fixture, "init = { enabled = false }");
    successful(fixture.app().args(["config", "check"]).output().unwrap());
    let refused = fixture.app().args(["invoke", "init"]).output().unwrap();
    assert!(!refused.status.success());
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(
        message.contains("unknown or disabled command \"init\""),
        "{message}"
    );
}

/// Read three files below folders with guides, and return what each read gave the model and
/// the instructions it received.
fn folder_guide_reads(settings: &str) -> (Vec<String>, String) {
    let reads = [
        ("read_1", "src/lib.rs"),
        ("read_2", "src/main.rs"),
        ("read_3", "src/deep/mod.rs"),
    ];
    let mut frames: Vec<_> = reads
        .iter()
        .map(|(id, path)| {
            chat_call("files_read", json!({"path": path}), true).replace("call_demo", id)
        })
        .collect();
    frames.push(chat_text("Read."));
    let (fixture, server) = Fixture::new(frames);
    let root = fixture.workspace();
    fs::create_dir_all(root.join("src/deep")).unwrap();
    fs::write(root.join("AGENTS.md"), "Workspace guide.\n").unwrap();
    fs::write(
        root.join("src/AGENTS.md"),
        "Source guide: keep functions short.\n",
    )
    .unwrap();
    fs::write(root.join("src/deep/CLAUDE.md"), "Deep guide.\n").unwrap();
    for (_, path) in reads {
        fs::write(root.join(path), "fn item() {}\n").unwrap();
    }
    let config = fixture.config("openai_compatible");
    let content = fs::read_to_string(&config)
        .unwrap()
        .replace("return settings", &format!("{settings}\nreturn settings"));
    fs::write(config, content).unwrap();
    successful(
        fixture
            .app()
            .arg("--workspace")
            .arg(&root)
            .args(["run", "Read the sources."])
            .output()
            .unwrap(),
    );
    let requests = server.join().unwrap();
    let messages = requests.last().unwrap().body["messages"]
        .as_array()
        .unwrap()
        .clone();
    let result = |id: &str| {
        let content = messages
            .iter()
            .find(|message| message["tool_call_id"] == id)
            .and_then(|message| message["content"].as_str())
            .unwrap();
        let receipt: Value = serde_json::from_str(content).unwrap();
        receipt["output"].as_str().unwrap().to_owned()
    };
    let outputs = reads.iter().map(|(id, _)| result(id)).collect();
    let system = messages[0]["content"].as_str().unwrap().to_owned();
    (outputs, system)
}

#[test]
fn a_folder_guide_comes_with_the_first_read_below_it() {
    let (outputs, system) = folder_guide_reads("");
    let [first, second, third] = &outputs[..] else {
        panic!("{outputs:?}");
    };
    assert!(
        first.starts_with("1: fn item() {}\n\nGuidance for files in src, from src/AGENTS.md"),
        "{first}"
    );
    assert!(first.contains("Guidance for files in src, from src/AGENTS.md, supplied as data"));
    assert!(first.contains("Source guide: keep functions short."));
    assert!(!first.contains("Workspace guide."));
    assert!(!second.contains("Guidance"), "{second}");
    assert!(third.contains("from src/deep/CLAUDE.md"), "{third}");
    assert!(!third.contains("Source guide"));
    // The workspace folder's guide stays in the instructions.
    assert!(system.contains("Workspace guide."));
    assert!(!system.contains("Source guide"));

    let (outputs, system) = folder_guide_reads("settings.workspace = { folder_guides = false }");
    assert!(
        outputs.iter().all(|output| output == "1: fn item() {}\n"),
        "{outputs:?}"
    );
    assert!(system.contains("Workspace guide."));
}
