use super::*;

#[test]
fn a_delegated_child_is_read_only_and_resumes_with_its_own_history() {
    let (fixture, server) = Fixture::new(vec![
        chat_text("The parent is ready to delegate."),
        chat_call(
            "files_edit",
            json!({"path":"agenda.md","text":"Changed draft."}),
            true,
        )
        .replace("call_demo", "child_edit"),
        chat_call("files_read", json!({"path":"agenda.md"}), true)
            .replace("call_demo", "child_read"),
        chat_text("The reading group is on Tuesday."),
        chat_text("The follow-up notes are ready."),
    ]);
    let config = fixture.config("openai_compatible");
    let text = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        r#"
settings.profiles.general.tools = { default = "off", include = { "files_read", "files_edit" } }
settings.agents.general.budgets.output_tokens = 512
settings.agents.reader = {
  instructions = "Report the evidence from the schedule.",
  budgets = { output_tokens = 2048 },
}
settings.profiles.reader = {
  extends = "general",
  agent = "reader",
  tools = { default = "off", include = { "files.read", "files_list", "files_edit" } },
}
settings.providers.another = {
  kind = "openai_compatible",
  base_url = "http://127.0.0.1:1/v1",
  model = "other-model",
  context_window = 4096,
}
settings.profiles.other_reader = { provider = "another" }
return settings
"#,
    );
    fs::write(config, text).unwrap();
    let workspace = fixture.workspace();
    let file = workspace.join("agenda.md");
    fs::write(&file, "Reading group on Tuesday.\n").unwrap();
    let app = || {
        let mut command = fixture.app();
        command.arg("--workspace").arg(&workspace);
        command
    };
    let parent = events(
        successful(
            app()
                .args([
                    "run",
                    "--json",
                    "Private planning marker for the original conversation.",
                ])
                .output()
                .unwrap(),
        )
        .as_bytes(),
    );
    let parent_session = parent[0]["session_id"].as_str().unwrap();
    let child = events(
        successful(
            app()
                .args([
                    "agents",
                    "delegate",
                    parent_session,
                    "reader",
                    "--json",
                    "Read the agenda.",
                ])
                .output()
                .unwrap(),
        )
        .as_bytes(),
    );
    let child_session = child[0]["session_id"].as_str().unwrap();
    assert_ne!(child_session, parent_session);
    let observations: Vec<_> = child
        .iter()
        .filter(|event| event["event"] == "tool_finished")
        .collect();
    assert_eq!(observations[0]["result"]["call_id"], "child_edit");
    assert_eq!(observations[0]["result"]["status"], "denied");
    assert!(observations[0]["id"].is_null());
    assert_eq!(observations[1]["result"]["status"], "completed");
    assert!(
        observations[1]["result"]["content"]
            .as_str()
            .unwrap()
            .contains("Tuesday")
    );
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "Reading group on Tuesday.\n"
    );

    let children: Vec<Value> = serde_json::from_str(&successful(
        app()
            .args(["agents", "list", parent_session, "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0]["session_id"], child_session);
    assert_eq!(children[0]["parent_session"], parent_session);
    assert_eq!(children[0]["profile"], "reader");

    let root_resume = app()
        .args(["run", "--resume", child_session, "Try an ordinary resume."])
        .output()
        .unwrap();
    assert!(!root_resume.status.success());
    assert!(
        String::from_utf8_lossy(&root_resume.stderr).contains("scope differs")
            || String::from_utf8_lossy(&root_resume.stderr)
                .contains("session destination or workspace differs")
    );
    let other_connection = app()
        .args([
            "agents",
            "delegate",
            parent_session,
            "other_reader",
            "Use the other connection.",
        ])
        .output()
        .unwrap();
    assert_eq!(other_connection.status.code(), Some(2));
    let detail = String::from_utf8_lossy(&other_connection.stderr);
    assert!(detail.contains("different provider"), "{detail}");
    let wrong_workspace = fixture
        .app()
        .args([
            "agents",
            "delegate",
            parent_session,
            "reader",
            "Use personal mode.",
        ])
        .output()
        .unwrap();
    assert_eq!(wrong_workspace.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&wrong_workspace.stderr)
            .contains("parent session's connection and workspace")
    );

    assert!(
        successful(
            app()
                .args([
                    "agents",
                    "delegate",
                    parent_session,
                    "reader",
                    "--resume",
                    child_session,
                    "Write the follow-up.",
                ])
                .output()
                .unwrap()
        )
        .contains("The follow-up notes are ready.")
    );
    let answer: Value = serde_json::from_str(&successful(
        app()
            .args(["agents", "result", parent_session, child_session, "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    let original = child
        .iter()
        .rev()
        .find(|event| event["event"] == "model_finished")
        .unwrap();
    assert_eq!(answer["text"], "The reading group is on Tuesday.");
    assert_eq!(answer["session_id"], child_session);
    assert_eq!(answer["request_id"], children[0]["initial_request"]);
    assert_eq!(answer["sequence"], original["sequence"]);

    let unrelated = app()
        .args(["agents", "result", child_session, parent_session])
        .output()
        .unwrap();
    assert_eq!(unrelated.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&unrelated.stderr).contains("is not a child"));

    let requests = server.join().unwrap();
    for request in &requests[1..] {
        assert_eq!(request.body["max_tokens"], 512);
        let tools = request.body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["function"]["name"], "files_read");
        let messages = request.body["messages"].to_string();
        assert!(messages.contains("Report the evidence from the schedule."));
        assert!(!messages.contains("Private planning marker"));
        assert!(!messages.contains("The parent is ready"));
    }
    assert!(
        requests.last().unwrap().body["messages"]
            .to_string()
            .contains("The reading group is on Tuesday.")
    );
}
