use super::*;

#[test]
fn tool_catalog_matches_inference_and_explains_effect_policy() {
    let (fixture, server) = Fixture::new(vec![chat_text("Ready.")]);
    let config = fixture.config("openai_compatible");
    let content = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        r#"
settings.profiles.general.tools = { default = "off", include = { "files_read", "files_replace" } }
settings.policies = { edits = { workspace_edit = "allow" } }
settings.profiles.general.policy = "edits"
return settings
"#,
    );
    fs::write(config, content).unwrap();
    let root = fixture.workspace();
    let in_workspace = || {
        let mut command = fixture.app();
        command.arg("--workspace").arg(&root);
        command
    };
    let catalog: Vec<Value> = serde_json::from_str(&successful(
        in_workspace()
            .args(["tools", "list", "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(catalog.len(), 2);
    assert_eq!(catalog[0]["name"], "files_read");
    assert_eq!(catalog[0]["review_required"], false);
    assert_eq!(catalog[1]["name"], "files_replace");
    assert_eq!(catalog[1]["permission"], "allow");
    assert_eq!(catalog[1]["review_required"], false);
    assert_eq!(catalog[1]["effect"], "workspace_edit");
    let shown: Value = serde_json::from_str(&successful(
        in_workspace()
            .args(["tools", "show", "files_replace", "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(shown, catalog[1]);
    let unavailable: Value = serde_json::from_str(&successful(
        fixture
            .app()
            .arg("--no-workspace")
            .args(["tools", "show", "files_read", "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(unavailable["permission"], "deny");
    assert_eq!(unavailable["blocked"], "workspace");
    successful(in_workspace().args(["run", "Say hello."]).output().unwrap());
    let request = server.join().unwrap().remove(0);
    let advertised = request.body["tools"].as_array().unwrap();
    assert_eq!(advertised.len(), catalog.len());
    for (declaration, visible) in advertised.iter().zip(catalog) {
        assert_eq!(declaration["function"]["name"], visible["name"]);
        assert_eq!(declaration["function"]["parameters"], visible["schema"]);
    }
}

#[test]
fn a_todo_update_needs_no_workspace_and_a_bad_list_goes_back_to_the_model() {
    let (fixture, server) = Fixture::new(vec![
        chat_call(
            "todo_update",
            json!({"items": [
                {"text": "Collect the dates", "status": "done"},
                {"text": "Draft the plan", "status": "in_progress"},
                {"text": "Send it", "status": "in_progress"},
            ]}),
            true,
        ),
        chat_call(
            "todo_update",
            json!({"items": [
                {"text": "Collect the dates", "status": "done"},
                {"text": "Draft the plan", "status": "in_progress"},
                {"text": "Send it", "status": "pending"},
            ]}),
            true,
        ),
        chat_text("The plan is drafted."),
    ]);
    fixture.config("openai_compatible");
    let run = events(
        successful(
            fixture
                .app()
                .args(["--no-workspace", "run", "--json", "Plan the week."])
                .output()
                .unwrap(),
        )
        .as_bytes(),
    );
    let results: Vec<_> = run
        .iter()
        .filter(|event| event["event"] == "tool_finished")
        .map(|event| &event["result"])
        .collect();
    assert_eq!(results.len(), 2, "{run:?}");
    assert_eq!(results[0]["status"], "invalid");
    assert!(
        results[0]["content"]
            .as_str()
            .unwrap()
            .contains("at most one item in_progress")
    );
    assert_eq!(results[1]["status"], "completed");
    assert_eq!(results[1]["source"], "1 of 3 done");
    assert_eq!(
        results[1]["content"],
        "[x] Collect the dates\n[>] Draft the plan\n[ ] Send it"
    );
    assert!(
        !run.iter()
            .any(|event| event["event"] == "approval_required")
    );

    let requests = server.join().unwrap();
    let advertised = requests[0].body["tools"].as_array().unwrap();
    assert!(
        advertised
            .iter()
            .any(|tool| tool["function"]["name"] == "todo_update"),
        "{advertised:?}"
    );
    let returned = requests[2].body["messages"].to_string();
    assert!(returned.contains("[>] Draft the plan"), "{returned}");
}

#[test]
fn the_loop_guard_stops_identical_read_batches_and_leaves_the_session_resumable() {
    check_read_loop(
        &["agenda.md", "agenda.md", "agenda.md"],
        "2 consecutive identical batches",
    );
}

#[test]
fn the_loop_guard_stops_alternating_reads_and_keeps_their_receipts() {
    check_read_loop(
        &[
            "agenda.md",
            "notes.md",
            "agenda.md",
            "notes.md",
            "agenda.md",
        ],
        "2 repetitions of a 2-step cycle",
    );
}

fn check_read_loop(paths: &[&str], reason: &str) {
    let ids: Vec<_> = (1..=paths.len())
        .map(|number| format!("read_{number}"))
        .collect();
    let mut frames: Vec<_> = ids
        .iter()
        .zip(paths)
        .map(|(id, path)| {
            chat_call("files_read", json!({"path":path,"lines":4}), true).replace("call_demo", id)
        })
        .collect();
    frames.push(chat_text("The planning agenda is saved."));
    let (fixture, server) = Fixture::new(frames);
    let config = fixture.config("openai_compatible");
    let content = fs::read_to_string(&config).unwrap().replace(
        "wall_seconds = 15",
        "wall_seconds = 15, repeated_tool_batches = 2",
    );
    fs::write(config, content).unwrap();
    let root = fixture.workspace();
    fs::write(root.join("agenda.md"), "Coordinate the reading group.\n").unwrap();
    fs::write(root.join("notes.md"), "The meeting room is booked.\n").unwrap();
    let run = || {
        let mut command = fixture.app();
        command
            .arg("--workspace")
            .arg(&root)
            .args(["run", "--json"]);
        command
    };
    let stopped = run().arg("Review the agenda.").output().unwrap();
    assert_eq!(stopped.status.code(), Some(4));
    let journal = events(&stopped.stdout);
    let terminal = journal.last().unwrap();
    assert_eq!(terminal["outcome"], "failed");
    assert!(terminal["detail"].as_str().unwrap().contains(reason));
    assert_eq!(
        journal
            .iter()
            .filter(|event| event["event"] == "tool_started")
            .count(),
        paths.len() - 1
    );
    let receipts: Vec<_> = journal
        .iter()
        .filter(|event| event["event"] == "tool_finished")
        .collect();
    assert_eq!(receipts.len(), paths.len());
    let (skipped, completed) = receipts.split_last().unwrap();
    assert!(
        completed
            .iter()
            .all(|event| event["result"]["status"] == "completed")
    );
    assert_eq!(skipped["result"]["call_id"], *ids.last().unwrap());
    assert!(skipped["id"].is_null());
    assert_eq!(skipped["result"]["status"], "failed");

    let session = journal[0]["session_id"].as_str().unwrap();
    let resumed = successful(
        run()
            .args(["--resume", session, "Conclude the agenda review."])
            .output()
            .unwrap(),
    );
    assert!(resumed.contains("The planning agenda is saved."));
    let requests = server.join().unwrap();
    let resumed_messages = requests.last().unwrap().body["messages"]
        .as_array()
        .unwrap();
    assert_eq!(
        resumed_messages
            .iter()
            .filter_map(|message| message["tool_call_id"].as_str())
            .collect::<Vec<_>>(),
        ids,
    );
}

#[test]
fn search_and_list_accept_patterns_globs_and_context_within_the_file_policy() {
    let call = |id: &str, name: &str, arguments: Value| {
        chat_call(name, arguments, true).replace("call_demo", id)
    };
    let (fixture, server) = Fixture::new(vec![
        call(
            "search",
            "files_search",
            json!({"query":"^fn total", "regex":true, "ignore_case":true, "glob":"*.rs", "context":1}),
        ),
        call("list", "files_list", json!({"glob":"src/**/*.rs"})),
        call(
            "broken",
            "files_search",
            json!({"query":"(unclosed", "regex":true}),
        ),
        chat_text("Two source files define totals."),
    ]);
    fixture.config("openai_compatible");
    let root = fixture.workspace();
    fs::create_dir_all(root.join("src/deep")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "fn total() {}\nfn Total_Count() {}\n// trailing\n\n\nfn other() {}\n",
    )
    .unwrap();
    fs::write(root.join("src/deep/mod.rs"), "fn total_deep() {}\n").unwrap();
    fs::write(root.join("src/.gitignore"), "/generated.rs\n").unwrap();
    fs::write(root.join("src/generated.rs"), "fn total_generated() {}\n").unwrap();
    fs::write(root.join("notes.md"), "fn total in prose\n").unwrap();
    fs::write(root.join(".env"), "fn total=secret\n").unwrap();

    let output = fixture
        .app()
        .arg("--workspace")
        .arg(&root)
        .args(["run", "--json", "Where are totals defined?"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let journal = events(&output.stdout);
    let result = |call: &str| {
        journal
            .iter()
            .find(|event| event["event"] == "tool_finished" && event["result"]["call_id"] == call)
            .unwrap_or_else(|| panic!("missing receipt for {call}"))["result"]
            .clone()
    };

    let search = result("search");
    assert_eq!(search["status"], "completed");
    assert_eq!(
        search["content"],
        "src/deep/mod.rs:1: fn total_deep() {}\n\
         --\n\
         src/lib.rs:1: fn total() {}\n\
         src/lib.rs:2: fn Total_Count() {}\n\
         src/lib.rs-3- // trailing\n"
    );
    let list = result("list");
    assert_eq!(list["status"], "completed");
    assert_eq!(list["content"], "src/deep/mod.rs\nsrc/lib.rs\n");
    let broken = result("broken");
    assert_eq!(broken["status"], "invalid");
    assert!(
        broken["content"]
            .as_str()
            .unwrap()
            .contains("invalid regular expression: unclosed group"),
        "{broken}"
    );

    let requests = server.join().unwrap();
    let declared = requests[0].body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "files_search")
        .unwrap();
    let properties = &declared["function"]["parameters"]["properties"];
    for option in ["regex", "ignore_case", "glob", "context"] {
        assert!(properties[option].is_object(), "{option} is not advertised");
    }
}

#[test]
fn an_absolute_path_in_the_workspace_gets_its_relative_form_back() {
    let folder = tempdir().unwrap();
    let workspace = folder.path().canonicalize().unwrap();
    fs::write(workspace.join("notes.md"), "Remember the milk.\n").unwrap();
    let absolute = workspace.join("notes.md");
    let (fixture, server) = Fixture::new(vec![
        chat_call("files_read", json!({"path": absolute}), true),
        chat_call(
            "files_edit",
            json!({"path": absolute, "text": "Changed.\n"}),
            true,
        ),
        chat_text("I will use relative paths."),
    ]);
    fixture.config("openai_compatible");
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(&workspace)
        .args([
            "--policy",
            "full-access",
            "run",
            "--json",
            "Read the notes.",
        ])
        .output()
        .unwrap();
    let results: Vec<_> = events(&output.stdout)
        .into_iter()
        .filter(|event| event["event"] == "tool_finished")
        .map(|event| event["result"]["content"].clone())
        .collect();
    assert_eq!(results.len(), 2, "{results:?}");
    for content in &results {
        assert!(
            content
                .as_str()
                .unwrap()
                .contains(r#"use the workspace-relative path "notes.md""#),
            "{content}"
        );
    }
    assert_eq!(
        fs::read_to_string(workspace.join("notes.md")).unwrap(),
        "Remember the milk.\n"
    );
    assert_eq!(server.join().unwrap().len(), 3);
}

#[test]
fn added_folders_are_read_by_name_under_the_path_rules_and_never_changed() {
    let beside = tempdir().unwrap();
    let beside = beside.path().canonicalize().unwrap();
    for (path, content) in [
        ("api/README.md", "The API listens on port 7070.\n"),
        ("api/secret.txt", "hunter2\n"),
        ("docs/guide.md", "Start with the API.\n"),
    ] {
        let path = beside.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    let (fixture, server) = Fixture::new(vec![
        chat_call(
            "files_read",
            json!({"folder": "api", "path": "README.md"}),
            true,
        ),
        chat_call("files_list", json!({"folder": "docs"}), true),
        chat_call(
            "files_read",
            json!({"folder": "api", "path": "secret.txt"}),
            true,
        ),
        chat_call(
            "files_edit",
            json!({"folder": "api", "path": "README.md", "text": "Changed.\n"}),
            true,
        ),
        chat_call(
            "files_read",
            json!({"folder": "web", "path": "index.md"}),
            true,
        ),
        chat_text("The API listens on port 7070."),
    ]);
    let config = fixture.config("openai_compatible");
    let settings = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        &format!(
            "settings.workspace = {{ folders = {{ {:?} }} }}\n\
             settings.policies = {{ scoped = {{ workspace_edit = 'allow', workspace_paths = {{ {{ pattern='**/secret.txt', read='deny' }} }} }} }}\n\
             settings.profiles.general.policy = 'scoped'\nreturn settings",
            beside.join("api")
        ),
    );
    fs::write(config, settings).unwrap();
    let root = fixture.workspace();
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(&root)
        .arg("--add-dir")
        .arg(beside.join("docs"))
        .args(["run", "--json", "Which port does the API use?"])
        .output()
        .unwrap();
    successful(output.clone());
    let journal = events(&output.stdout);
    let targets: Vec<_> = journal
        .iter()
        .filter(|event| event["event"] == "tool_started")
        .map(|event| event.to_string())
        .collect();
    assert!(targets[0].contains("api:README.md"), "{targets:?}");
    let results: Vec<_> = journal
        .iter()
        .filter(|event| event["event"] == "tool_finished")
        .map(|event| {
            (
                event["result"]["status"].as_str().unwrap().to_owned(),
                event["result"]["content"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(results.len(), 5, "{results:?}");
    assert_eq!(results[0].0, "completed");
    assert!(results[0].1.contains("port 7070"), "{results:?}");
    assert_eq!(results[1].0, "completed");
    assert!(results[1].1.contains("guide.md"), "{results:?}");
    assert_ne!(results[2].0, "completed");
    assert!(!results[2].1.contains("hunter2"), "{results:?}");
    assert!(
        results[3].1.contains("added folders are read-only"),
        "{results:?}"
    );
    assert!(
        results[4].1.contains(r#"no added folder is named "web""#),
        "{results:?}"
    );
    assert_eq!(
        fs::read_to_string(beside.join("api/README.md")).unwrap(),
        "The API listens on port 7070.\n"
    );
    assert!(!root.join("README.md").exists());

    let requests = server.join().unwrap();
    let offered = requests[0].body["tools"].as_array().unwrap();
    let folder_argument = |name: &str| {
        offered
            .iter()
            .find(|tool| tool["function"]["name"] == name)
            .map(|tool| tool["function"]["parameters"]["properties"]["folder"]["enum"].clone())
    };
    for name in ["files_read", "files_list", "files_search", "code_outline"] {
        assert_eq!(
            folder_argument(name),
            Some(json!(["api", "docs"])),
            "{name}"
        );
    }
    assert_eq!(folder_argument("files_edit"), Some(Value::Null));

    let refused = fixture
        .app()
        .arg("--workspace")
        .arg(&root)
        .arg("--add-dir")
        .arg(root.parent().unwrap())
        .args(["run", "Read the guide."])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("holds the workspace"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
}
