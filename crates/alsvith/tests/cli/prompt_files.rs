//! Markdown prompt files that run as commands.

use super::*;

fn last_prompt(request: &Request) -> String {
    let messages = request.body["messages"].as_array().unwrap();
    messages.last().unwrap()["content"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn prompt_files_from_the_workspace_your_folders_and_plugins_run_as_commands() {
    let (fixture, server) = Fixture::new(vec![
        chat_text("Explained."),
        chat_text("Noted."),
        chat_text("Stood up."),
        chat_text("Lua."),
        chat_text("Noted again."),
    ]);
    let config = fixture.config("openai_compatible");
    let settings = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        "settings.prompt_files = { paths = { user = { \"commands\" } } }\nreturn settings",
    );
    fs::write(&config, &settings).unwrap();
    let workspace = fixture.workspace();
    fs::create_dir_all(workspace.join(".claude/commands")).unwrap();
    fs::write(
        workspace.join(".claude/commands/explain.md"),
        "---\ndescription: Explain one file\nargument-hint: PATH FOCUS\n---\nExplain $1 with attention to $2.\n",
    )
    .unwrap();
    fs::create_dir_all(fixture.root.path().join("commands")).unwrap();
    fs::write(
        fixture.root.path().join("commands/notes.md"),
        "Write notes about $ARGUMENTS.",
    )
    .unwrap();
    let plugin = fixture.root.path().join("plugins/team-kit");
    fs::create_dir_all(plugin.join("commands")).unwrap();
    fs::write(plugin.join("plugin.lua"), "return {}").unwrap();
    fs::write(
        plugin.join("commands/standup.md"),
        "Summarize yesterday's work.",
    )
    .unwrap();

    let invoke = |arguments: &[&str]| {
        successful(
            fixture
                .app()
                .arg("--workspace")
                .arg(&workspace)
                .arg("invoke")
                .args(arguments)
                .output()
                .unwrap(),
        )
    };
    assert!(invoke(&["explain", r#"src/lib.rs "error handling""#]).contains("Explained."));
    assert!(invoke(&["notes", "the launch"]).contains("Noted."));
    assert!(invoke(&["standup", "for the team"]).contains("Stood up."));

    // A file named after a terminal action leaves the name to the action.
    fs::write(workspace.join(".claude/commands/review.md"), "Shadowed.").unwrap();
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(&workspace)
        .args(["invoke", "review"])
        .output()
        .unwrap();
    assert!(!output.status.success());

    // A configured command keeps its name.
    fs::write(
        &config,
        settings.replace(
            "return settings",
            "settings.commands = { notes = { kind = \"prompt\", prompt = \"Lua notes.\" } }\nreturn settings",
        ),
    )
    .unwrap();
    assert!(invoke(&["notes"]).contains("Lua."));

    // A disabled command leaves its name to the file again.
    fs::write(
        &config,
        settings.replace(
            "return settings",
            "settings.commands = { notes = { kind = \"prompt\", prompt = \"Lua notes.\", enabled = false } }\nreturn settings",
        ),
    )
    .unwrap();
    assert!(invoke(&["notes", "the release"]).contains("Noted again."));

    fs::write(
        &config,
        settings.replace(
            "return settings",
            "settings.prompt_files.enabled = false\nreturn settings",
        ),
    )
    .unwrap();
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(&workspace)
        .args(["invoke", "explain", "src/lib.rs"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains(r#"unknown or disabled command "explain""#),
        "{stderr}"
    );

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 5);
    assert_eq!(
        last_prompt(&requests[0]),
        "Explain src/lib.rs with attention to error handling."
    );
    assert_eq!(last_prompt(&requests[1]), "Write notes about the launch.");
    assert_eq!(
        last_prompt(&requests[2]),
        "Summarize yesterday's work.\n\nfor the team"
    );
    assert_eq!(last_prompt(&requests[3]), "Lua notes.");
    assert_eq!(last_prompt(&requests[4]), "Write notes about the release.");
}
