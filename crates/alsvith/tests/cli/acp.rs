use super::*;
use std::{
    process::{Child, ChildStdin, Stdio},
    sync::mpsc::{self, Receiver},
};

struct Editor {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<Value>,
}

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/nxQAAAAASUVORK5CYII=";

impl Editor {
    fn start(fixture: &Fixture) -> Self {
        Self::start_in(fixture, None)
    }

    fn start_in(fixture: &Fixture, workspace: Option<&Path>) -> Self {
        let mut command = fixture.app();
        if let Some(workspace) = workspace {
            command.arg("--workspace").arg(workspace);
        }
        let mut child = command
            .args(["--policy", "ask-for-approval", "acp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (sender, output) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let line = line.unwrap();
                let message =
                    serde_json::from_str(&line).expect("stdout must contain only ACP messages");
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input,
            output,
        }
    }

    fn send(&mut self, message: Value) {
        let input = self.input.as_mut().unwrap();
        writeln!(input, "{message}").unwrap();
        input.flush().unwrap();
    }

    fn request(&mut self, id: u64, method: &str, params: Value) {
        self.send(json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params}));
    }

    fn wait_for(&self, matched: impl Fn(&Value) -> bool) -> (Value, Vec<Value>) {
        let mut preceding = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let message = self
                .output
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| {
                    panic!("ACP response timed out ({error}). Received {preceding:?}")
                });
            assert_eq!(message["jsonrpc"], "2.0");
            if matched(&message) {
                return (message, preceding);
            }
            preceding.push(message);
        }
    }

    fn response(&self, id: u64) -> (Value, Vec<Value>) {
        self.wait_for(|message| message["id"] == id)
    }

    fn initialize(&mut self) {
        self.initialize_with_capabilities(json!({}));
    }

    fn initialize_with_capabilities(&mut self, capabilities: Value) {
        self.request(
            1,
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":capabilities}),
        );
        let (response, _) = self.response(1);
        assert_eq!(response["result"]["protocolVersion"], 1);
        assert_eq!(response["result"]["agentInfo"]["name"], "alsvith");
        assert_eq!(response["result"]["agentCapabilities"]["loadSession"], true);
        assert_eq!(
            response["result"]["agentCapabilities"]["sessionCapabilities"]["list"],
            json!({})
        );
        assert_eq!(
            response["result"]["agentCapabilities"]["sessionCapabilities"]["resume"],
            json!({})
        );
        assert_eq!(
            response["result"]["agentCapabilities"]["promptCapabilities"]["embeddedContext"],
            true
        );
    }

    fn new_session(&mut self, id: u64, cwd: &Path) -> String {
        self.request(id, "session/new", json!({"cwd":cwd,"mcpServers":[]}));
        let (response, _) = self.response(id);
        response["result"]["sessionId"]
            .as_str()
            .unwrap_or_else(|| panic!("{response}"))
            .to_owned()
    }

    fn permission(&self) -> (Value, Vec<Value>) {
        self.wait_for(|message| message["method"] == "session/request_permission")
    }

    fn elicitation(&self) -> (Value, Vec<Value>) {
        self.wait_for(|message| message["method"] == "elicitation/create")
    }

    fn finish(mut self) {
        drop(self.input.take());
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "ACP exited with {status}");
                return;
            }
            assert!(
                Instant::now() < deadline,
                "ACP stayed open after client EOF"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn update(message: &Value, kind: &str) -> bool {
    message["method"] == "session/update" && message["params"]["update"]["sessionUpdate"] == kind
}

#[test]
fn editor_answers_and_replays_structured_questions() {
    let (fixture, provider) = Fixture::new(vec![
        chat_call(
            "user_ask",
            json!({"questions":[
                {"id":"format", "prompt":"Choose a format.", "mode":"single", "choices":[
                    {"id":"outline", "label":"Outline", "detail":"One heading per topic"}
                ]},
                {"id":"sections", "prompt":"Choose sections.", "mode":"multiple", "choices":[
                    {"id":"timing", "label":"Timing"}, {"id":"venue", "label":"Venue"}
                ]},
                {"id":"note", "prompt":"Any details?", "mode":"text"},
                {"id":"style", "prompt":"Choose a style.", "mode":"single", "allow_text":true,
                    "choices":[{"id":"formal", "label":"Formal"}]}
            ]}),
            true,
        ),
        chat_text("Workshop preferences received."),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let mut editor = Editor::start(&fixture);
    editor.initialize_with_capabilities(json!({"elicitation":{"form":{}}}));
    let session = editor.new_session(2, &workspace);
    editor.request(
        3,
        "session/prompt",
        json!({"sessionId":session,"prompt":[
            {"type":"text","text":"Ask about the workshop brief."}
        ]}),
    );
    let (elicitation, updates) = editor.elicitation();
    let params = &elicitation["params"];
    let call = &params["toolCallId"];
    assert_eq!(params["sessionId"], session);
    assert_eq!(params["mode"], "form");
    assert!(updates.iter().any(|message| update(message, "tool_call")
        && message["params"]["update"]["toolCallId"] == *call));
    let schema = &params["requestedSchema"];
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["required"], json!(["format", "sections", "note"]));
    let fields = &schema["properties"];
    assert_eq!(
        fields["format"]["oneOf"][0],
        json!({
            "const":"outline", "title":"Outline · One heading per topic"
        })
    );
    assert_eq!(fields["sections"]["type"], "array");
    assert_eq!(fields["sections"]["items"]["anyOf"][1]["const"], "venue");
    assert_eq!(fields["note"]["type"], "string");
    assert_eq!(fields["style.custom"]["type"], "string");

    editor.send(json!({"jsonrpc":"2.0","id":elicitation["id"],"result":{
        "action":"accept", "content":{
            "format":"outline", "sections":["timing","venue"],
            "note":"Keep the café details.", "style.custom":"Plain text"
        }
    }}));
    let (result, updates) = editor.response(3);
    assert_eq!(result["result"]["stopReason"], "end_turn", "{result}");
    assert_eq!(agent_text(&updates), "Workshop preferences received.");
    assert!(updates.iter().any(|message| {
        let tool = &message["params"]["update"];
        update(message, "tool_call_update")
            && tool["toolCallId"] == *call
            && tool["status"] == "completed"
    }));
    editor.finish();

    let requests = provider.join().unwrap();
    let reply = json!({"kind":"answered", "answers":{
        "format":["outline"], "sections":["timing","venue"],
        "note":"Keep the café details.", "style":"Plain text"
    }});
    let messages = requests[1].body["messages"].as_array().unwrap();
    let result = provider_tool_result(messages.last().unwrap());
    assert_eq!(result["status"], "completed");
    assert_eq!(
        serde_json::from_str::<Value>(result["output"].as_str().unwrap()).unwrap(),
        reply
    );
    let saved = exported_events(&fixture, &session);
    let answered = saved
        .iter()
        .position(|event| event["event"] == "question_replied")
        .unwrap();
    let finished = saved
        .iter()
        .position(|event| event["event"] == "tool_finished")
        .unwrap();
    assert!(answered < finished);
    assert_eq!(saved[answered]["id"], *call);
    assert_eq!(saved[answered]["reply"], reply);

    let mut reader = Editor::start(&fixture);
    reader.initialize();
    reader.request(
        2,
        "session/load",
        json!({"sessionId":session,"cwd":workspace,"mcpServers":[]}),
    );
    let (loaded, replay) = reader.response(2);
    assert!(loaded["result"].is_object(), "{loaded}");
    assert!(
        replay
            .iter()
            .all(|message| message["method"] != "elicitation/create")
    );
    assert_eq!(agent_text(&replay), "Workshop preferences received.");
    reader.finish();
}

#[test]
fn editor_requires_form_support_and_ignores_replies_after_prompt_cancellation() {
    let form = json!({"questions":[{"id":"note","prompt":"Any details?","mode":"text"}]});
    let question = chat_call("user_ask", form, true);
    let (fixture, provider) = Fixture::new(vec![
        question.clone(),
        chat_text("Continue without a form."),
        question,
        chat_text("The next prompt completed."),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();

    let mut editor = Editor::start(&fixture);
    editor.initialize_with_capabilities(json!({"elicitation":{"form":null,"url":{}}}));
    let session = editor.new_session(2, &workspace);
    editor.request(
        3,
        "session/prompt",
        json!({"sessionId":session,"prompt":[
            {"type":"text","text":"Continue in this editor."}
        ]}),
    );
    let (result, updates) = editor.response(3);
    assert_eq!(result["result"]["stopReason"], "end_turn", "{result}");
    assert!(
        updates
            .iter()
            .all(|message| message["method"] != "elicitation/create")
    );
    assert_eq!(agent_text(&updates), "Continue without a form.");
    editor.finish();

    let mut editor = Editor::start(&fixture);
    editor.initialize_with_capabilities(json!({"elicitation":{"form":{}}}));
    let session = editor.new_session(2, &workspace);
    editor.request(
        3,
        "session/prompt",
        json!({"sessionId":session,"prompt":[
            {"type":"text","text":"Open an editor form."}
        ]}),
    );
    let (elicitation, _) = editor.elicitation();
    editor.send(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}));
    let (cancelled, _) = editor.response(3);
    assert_eq!(
        cancelled["result"]["stopReason"], "cancelled",
        "{cancelled}"
    );
    editor.send(json!({"jsonrpc":"2.0","id":elicitation["id"],"result":{
        "action":"accept", "content":{"note":"This answer arrived too late."}
    }}));
    editor.request(
        4,
        "session/prompt",
        json!({"sessionId":session,"prompt":[
            {"type":"text","text":"Continue after cancellation."}
        ]}),
    );
    let (next, updates) = editor.response(4);
    assert_eq!(next["result"]["stopReason"], "end_turn", "{next}");
    assert_eq!(agent_text(&updates), "The next prompt completed.");
    editor.finish();
    let requests = provider.join().unwrap();
    let tools = requests[0].body["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .all(|tool| tool["function"]["name"] != "user_ask")
    );
    assert!(
        !requests[3]
            .body
            .to_string()
            .contains("This answer arrived too late.")
    );
    assert!(
        exported_events(&fixture, &session)
            .iter()
            .all(|event| event["event"] != "question_replied")
    );
}

#[test]
fn editor_validates_form_answers_and_records_declines() {
    let question = chat_call(
        "user_ask",
        json!({"questions":[
            {"id":"section","prompt":"Which section?","mode":"single","choices":[
                {"id":"venue","label":"Venue"}
            ]}
        ]}),
        true,
    );
    let (fixture, provider) = Fixture::new(vec![
        question.clone(),
        chat_text("The invalid answer was unavailable."),
        question,
        chat_text("The operator skipped the question."),
    ]);
    fixture.config("openai_compatible");
    let mut editor = Editor::start(&fixture);
    editor.initialize_with_capabilities(json!({"elicitation":{"form":{}}}));
    let session = editor.new_session(2, &fixture.workspace());
    editor.request(
        3,
        "session/prompt",
        json!({"sessionId":session,"prompt":[
            {"type":"text","text":"Ask about a section."}
        ]}),
    );
    let (invalid, _) = editor.elicitation();
    editor.send(json!({"jsonrpc":"2.0","id":invalid["id"],"result":{
        "action":"accept", "content":{"section":"unlisted answer"}
    }}));
    let (first, _) = editor.response(3);
    assert_eq!(first["result"]["stopReason"], "end_turn", "{first}");

    editor.request(
        4,
        "session/prompt",
        json!({"sessionId":session,"prompt":[
            {"type":"text","text":"Ask again so I can skip."}
        ]}),
    );
    let (declined, _) = editor.elicitation();
    editor.send(json!({"jsonrpc":"2.0","id":declined["id"],"result":{"action":"decline"}}));
    let (second, _) = editor.response(4);
    assert_eq!(second["result"]["stopReason"], "end_turn", "{second}");
    editor.finish();

    let requests = provider.join().unwrap();
    let rejected = provider_tool_result(
        requests[1].body["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap(),
    );
    assert_eq!(rejected["status"], "denied");
    assert_eq!(rejected["output"], "operator response was unavailable");
    let skipped = provider_tool_result(
        requests[3].body["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap(),
    );
    assert_eq!(skipped["status"], "denied");
    assert_eq!(
        serde_json::from_str::<Value>(skipped["output"].as_str().unwrap()).unwrap(),
        json!({"kind":"skipped"})
    );
    let saved = exported_events(&fixture, &session);
    let replies: Vec<_> = saved
        .iter()
        .filter(|event| event["event"] == "question_replied")
        .collect();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["id"], declined["params"]["toolCallId"]);
    assert_eq!(replies[0]["reply"], json!({"kind":"skipped"}));
}

fn provider_tool_result(message: &Value) -> Value {
    assert_eq!(message["role"], "tool");
    serde_json::from_str(message["content"].as_str().unwrap()).unwrap()
}

fn exported_events(fixture: &Fixture, session: &str) -> Vec<Value> {
    events(
        successful(
            fixture
                .app()
                .args(["sessions", "export", session, "--include-content"])
                .output()
                .unwrap(),
        )
        .as_bytes(),
    )
}

#[cfg(unix)]
#[test]
fn editor_selections_and_unsaved_files_reach_the_model_within_the_workspace_rules() {
    let (fixture, provider) = Fixture::new(vec![
        chat_text("Read the unsaved file."),
        chat_text("Read the thread."),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    fs::create_dir_all(workspace.join("src")).unwrap();
    fs::write(workspace.join("src/lib.rs"), "fn saved() {}\n").unwrap();
    fs::create_dir_all(workspace.join(".ssh")).unwrap();
    fs::write(workspace.join(".ssh/id_ed25519"), "PRIVATE KEY\n").unwrap();
    let resource = |uri: String, text: &str| json!({"type":"resource","resource":{"uri":uri,"mimeType":"text/plain","text":text}});
    let file = |path: &str| {
        url::Url::from_file_path(workspace.join(path))
            .unwrap()
            .to_string()
    };

    let mut editor = Editor::start(&fixture);
    editor.initialize();
    let session = editor.new_session(2, &workspace);
    editor.request(
        3,
        "session/prompt",
        json!({"sessionId":session,"prompt":[
            {"type":"text","text":"Explain this function."},
            resource(format!("{}#L1:1", file("src/lib.rs")), "fn unsaved() {}"),
        ]}),
    );
    let (answer, _) = editor.response(3);
    assert_eq!(answer["result"]["stopReason"], "end_turn", "{answer}");

    // A file the workspace keeps from the model stays out, even when the editor sends it.
    editor.request(
        4,
        "session/prompt",
        json!({"sessionId":session,"prompt":[
            {"type":"text","text":"Use this key."},
            resource(file(".ssh/id_ed25519"), "PRIVATE KEY"),
        ]}),
    );
    let (refused, _) = editor.response(4);
    let message = refused["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains(".ssh/id_ed25519"), "{refused}");

    // Context that is not a workspace file, such as an earlier thread, needs no file rules.
    editor.request(
        5,
        "session/prompt",
        json!({"sessionId":session,"prompt":[
            resource("zed:///agent/thread/1".into(), "We chose SQLite for storage."),
        ]}),
    );
    let (answer, _) = editor.response(5);
    assert_eq!(answer["result"]["stopReason"], "end_turn", "{answer}");
    editor.finish();

    let requests = provider.join().unwrap();
    assert_eq!(requests.len(), 2);
    let prompt = |index: usize| {
        requests[index].body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|item| item["role"] == "user")
            .unwrap()["content"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = prompt(0);
    assert!(first.starts_with("Explain this function."), "{first}");
    assert!(first.contains("fn unsaved() {}") && !first.contains("fn saved()"));
    assert!(first.contains("src/lib.rs#L1:1"));
    let second = prompt(1);
    assert!(
        second.starts_with("Consider the attached content."),
        "{second}"
    );
    assert!(second.contains("We chose SQLite for storage."));
}

#[test]
fn editor_discovers_and_runs_scoped_commands_with_attachments() {
    use super::worktrees::git;

    let (fixture, provider) = Fixture::new(vec![
        chat_text("Read the linked context."),
        chat_text("Configured prompt completed."),
        chat_call(
            "files_replace",
            json!({"path":"fixture.md","old":"Dirty version.","new":"Unexpected rewrite."}),
            true,
        ),
        chat_text("Review findings."),
        chat_text("A saved implementation plan."),
    ]);
    let config = fixture.config("openai_compatible");
    let settings = fs::read_to_string(&config).unwrap().replace("return settings", r#"
settings.commands = {
  inspect = { kind = 'prompt', prompt = 'Inspect the supplied evidence.', description = 'Inspect evidence', aliases = {'evidence'} },
  disabled = { kind = 'prompt', prompt = 'This command is disabled.', enabled = false },
}
return settings
"#);
    fs::write(config, settings).unwrap();
    let workspace = fixture.workspace();
    let file = workspace.join("fixture.md");
    fs::write(&file, "Committed version.\n").unwrap();
    git(&workspace, &["init", "--quiet"]);
    git(&workspace, &["add", "fixture.md"]);
    git(
        &workspace,
        &[
            "-c",
            "user.name=Alsvith",
            "-c",
            "user.email=alsvith@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "Commit fixture",
        ],
    );
    fs::write(&file, "Dirty version.\n").unwrap();
    let supporting = workspace.join("supporting.md");
    fs::write(&supporting, "Supporting context.\n").unwrap();
    let prompts = workspace.join(".claude/commands");
    fs::create_dir_all(&prompts).unwrap();
    fs::write(
        prompts.join("summarize.md"),
        "---\ndescription: Summarize a file\nargument-hint: PATH\n---\nSummarize $1.\n",
    )
    .unwrap();
    fs::write(prompts.join("plan.md"), "Not the editor's plan command.").unwrap();
    let link = json!({"type":"resource_link", "name":"/code-review base wrong-ref",
        "uri":url::Url::from_file_path(&supporting).unwrap().as_str()});

    let mut editor = Editor::start(&fixture);
    editor.initialize();
    let session = editor.new_session(2, &workspace);
    let (announcement, _) = editor.wait_for(|message| update(message, "available_commands_update"));
    let options = announcement["params"]["update"]["availableCommands"]
        .as_array()
        .unwrap();
    let names: Vec<_> = options
        .iter()
        .map(|command| command["name"].as_str().unwrap())
        .collect();
    for name in ["inspect", "evidence", "code-review", "plan"] {
        assert!(names.contains(&name), "{names:?}");
    }
    assert!(!names.contains(&"disabled"));
    // Prompt files join the list, and the editor's own commands keep their names.
    let summarize = options
        .iter()
        .find(|command| command["name"] == "summarize")
        .unwrap();
    assert_eq!(summarize["description"], "Summarize a file");
    assert_eq!(summarize["input"]["hint"], "PATH");
    assert_eq!(names.iter().filter(|name| **name == "plan").count(), 1);
    assert_eq!(announcement["params"]["sessionId"], session);

    editor.request(
        3,
        "session/prompt",
        json!({"sessionId":session,"prompt":[link.clone()]}),
    );
    let (ordinary, _) = editor.response(3);
    assert_eq!(ordinary["result"]["stopReason"], "end_turn", "{ordinary}");

    editor.request(4, "session/prompt", json!({"sessionId":session,"prompt":[
        link.clone(), {"type":"text","text":"/evidence"}, {"type":"text","text":"Check the second paragraph."}
    ]}));
    let (named, _) = editor.response(4);
    assert_eq!(named["result"]["stopReason"], "end_turn", "{named}");

    editor.request(5, "session/prompt", json!({"sessionId":session,"prompt":[
        link, {"type":"text","text":"/code-review commit"}, {"type":"text","text":"HEAD Focus on the committed behavior."}
    ]}));
    let (reviewed, review_updates) = editor.response(5);
    assert_eq!(reviewed["result"]["stopReason"], "end_turn", "{reviewed}");
    assert!(
        review_updates
            .iter()
            .any(|message| update(message, "tool_call")
                && message["params"]["update"]["status"] == "failed")
    );
    assert!(
        review_updates
            .iter()
            .all(|message| message["method"] != "session/request_permission")
    );
    assert_eq!(agent_text(&review_updates), "Review findings.");
    assert_eq!(fs::read_to_string(&file).unwrap(), "Dirty version.\n");

    editor.request(
        6,
        "session/prompt",
        json!({"sessionId":session,"prompt":[
            {"type":"text","text":"/plan Validate the changes."}
        ]}),
    );
    let (planned, _) = editor.response(6);
    assert_eq!(planned["result"]["stopReason"], "end_turn", "{planned}");
    editor.finish();

    let reply = successful(
        fixture
            .app()
            .args(["plans", "list", &session, "--json"])
            .output()
            .unwrap(),
    );
    let plans: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(plans.as_array().unwrap().len(), 1);
    let requests = provider.join().unwrap();
    let last_prompt = |index: usize| {
        requests[index].body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|item| item["role"] == "user")
            .unwrap()["content"]
            .as_str()
            .unwrap()
    };
    assert!(last_prompt(0).starts_with("/code-review base wrong-ref ("));
    assert!(
        last_prompt(1).starts_with("Inspect the supplied evidence.\n\nCheck the second paragraph.")
    );
    assert!(last_prompt(1).contains("Supporting context."));
    let snapshot = last_prompt(2);
    assert!(
        snapshot.contains("Focus on the committed behavior.")
            && snapshot.contains("+Committed version."),
        "{snapshot}"
    );
    assert!(snapshot.contains("Supporting context.") && !snapshot.contains("Dirty version."));
    assert_eq!(last_prompt(4), "Validate the changes.");
    let tools = |index: usize| {
        requests[index].body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap())
            .collect::<Vec<_>>()
    };
    for index in [2, 4] {
        assert!(tools(index).contains(&"files_read"));
        assert!(!tools(index).contains(&"files_replace"));
    }

    let mut reopened = Editor::start(&fixture);
    reopened.initialize();
    reopened.request(
        2,
        "session/load",
        json!({"sessionId":session,"cwd":workspace,"mcpServers":[]}),
    );
    let (loaded, replay) = reopened.response(2);
    assert!(loaded["result"].is_object(), "{loaded}");
    assert!(agent_text(&replay).contains("Review findings."));
    let (commands, _) = reopened.wait_for(|message| update(message, "available_commands_update"));
    assert_eq!(
        commands["params"]["update"]["availableCommands"],
        announcement["params"]["update"]["availableCommands"]
    );
    reopened.finish();
}

#[test]
fn editor_renders_and_replays_model_todos_as_native_plan_updates() {
    let (fixture, provider) = Fixture::new(vec![
        chat_call("todo_update", json!({"items":[{"text":"Check the fixture", "status":"in_progress"}, {"text":"Report findings", "status":"pending"}]}), true),
        chat_call("todo_update", json!({"items":[{"text":"Check the fixture", "status":"done"}, {"text":"Report findings", "status":"done"}]}), true).replace("call_demo", "todo_finished"),
        chat_text("The task is complete."),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let mut editor = Editor::start(&fixture);
    editor.initialize();
    let session = editor.new_session(2, &workspace);
    editor.request(
        3,
        "session/prompt",
        json!({"sessionId":session,"prompt":[{"type":"text","text":"Check the fixture."}]}),
    );
    let (finished, updates) = editor.response(3);
    assert_eq!(finished["result"]["stopReason"], "end_turn", "{finished}");
    let progress: Vec<_> = updates
        .iter()
        .filter(|message| update(message, "plan"))
        .collect();
    assert_eq!(progress.len(), 2);
    assert_eq!(
        progress[0]["params"]["update"]["entries"][0]["status"],
        "in_progress"
    );
    assert_eq!(
        progress[0]["params"]["update"]["entries"][1]["status"],
        "pending"
    );
    assert_eq!(
        progress[1]["params"]["update"]["entries"][0]["status"],
        "completed"
    );
    assert_eq!(
        progress[1]["params"]["update"]["entries"][1]["content"],
        "Report findings"
    );
    editor.finish();

    let mut reopened = Editor::start(&fixture);
    reopened.initialize();
    reopened.request(
        2,
        "session/load",
        json!({"sessionId":session,"cwd":workspace,"mcpServers":[]}),
    );
    let (loaded, replay) = reopened.response(2);
    assert!(loaded["result"].is_object(), "{loaded}");
    let last = replay
        .iter()
        .rfind(|message| update(message, "plan"))
        .unwrap();
    assert_eq!(last["params"]["update"], progress[1]["params"]["update"]);
    assert_eq!(provider.join().unwrap().len(), 3);
    reopened.finish();
}

#[test]
fn editor_saves_reasoning_effort_for_the_next_prompt() {
    let (fixture, provider) = Fixture::new(vec![
        chat_call(
            "files_replace",
            json!({"path":"note.md","old":"Original","new":"Changed"}),
            true,
        ),
        chat_text("Finished with the original reasoning effort."),
        chat_text("Finished the next prompt."),
    ]);
    let config = fixture.config("openai_compatible");
    let settings = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        "settings.providers.fixture.reasoning_efforts = {'low', 'high'}\nreturn settings",
    );
    fs::write(config, settings).unwrap();
    let workspace = fixture.workspace();
    let note = workspace.join("note.md");
    fs::write(&note, "Original contents.\n").unwrap();

    let mut editor = Editor::start(&fixture);
    editor.initialize();
    editor.request(2, "session/new", json!({"cwd":workspace,"mcpServers":[]}));
    let (opened, _) = editor.response(2);
    let session = opened["result"]["sessionId"].as_str().unwrap();
    let option = &opened["result"]["configOptions"][0];
    assert_eq!(option["id"], "reasoning_effort");
    assert_eq!(option["category"], "thought_level");
    assert_eq!(option["type"], "select");
    assert_eq!(option["currentValue"], "default");
    let choices: Vec<_> = option["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["value"].as_str().unwrap())
        .collect();
    assert_eq!(choices, ["default", "low", "high"]);

    editor.request(
        3,
        "session/set_config_option",
        json!({
            "sessionId":session,"configId":"reasoning_effort","value":"low"
        }),
    );
    let (low, _) = editor.response(3);
    assert_eq!(low["result"]["configOptions"][0]["currentValue"], "low");
    editor.request(
        4,
        "session/prompt",
        json!({"sessionId":session,"prompt":[
            {"type":"text","text":"Update the note after approval."}
        ]}),
    );
    let (review, _) = editor.permission();
    editor.request(
        5,
        "session/set_config_option",
        json!({
            "sessionId":session,"configId":"reasoning_effort","value":"high"
        }),
    );
    let (high, _) = editor.response(5);
    assert_eq!(high["result"]["configOptions"][0]["currentValue"], "high");
    editor.request(
        6,
        "session/set_config_option",
        json!({
            "sessionId":session,"configId":"reasoning_effort","value":"medium"
        }),
    );
    let (unsupported, _) = editor.response(6);
    assert_eq!(unsupported["error"]["code"], -32602);
    editor.send(
        json!({"jsonrpc":"2.0","id":review["id"],"result":{"outcome":{
            "outcome":"selected","optionId":"reject-once"
        }}}),
    );
    let (first, _) = editor.response(4);
    assert_eq!(first["result"]["stopReason"], "end_turn", "{first}");
    assert_eq!(fs::read_to_string(note).unwrap(), "Original contents.\n");

    editor.request(
        7,
        "session/prompt",
        json!({"sessionId":session,"prompt":[
            {"type":"text","text":"Summarize the work so far."}
        ]}),
    );
    let (second, _) = editor.response(7);
    assert_eq!(second["result"]["stopReason"], "end_turn", "{second}");
    editor.finish();

    let mut reopened = Editor::start(&fixture);
    reopened.initialize();
    reopened.request(
        2,
        "session/load",
        json!({
            "sessionId":session,"cwd":workspace,"mcpServers":[]
        }),
    );
    let (loaded, _) = reopened.response(2);
    assert_eq!(loaded["result"]["configOptions"][0]["currentValue"], "high");
    reopened.finish();

    let requests = provider.join().unwrap();
    let efforts: Vec<_> = requests
        .iter()
        .map(|request| request.body["reasoning_effort"].as_str().unwrap())
        .collect();
    assert_eq!(efforts, ["low", "low", "high"]);
}

#[test]
fn editor_streams_a_review_and_resumes_the_saved_transcript() {
    let (fixture, provider) = Fixture::new(vec![
        chat_call(
            "files_replace",
            json!({"path":"note.md","old":"Before","new":"After"}),
            true,
        ),
        chat_call("files_read", json!({"path":"note.md"}), true),
        chat_text("Updated in the editor."),
        chat_text("Continued the saved conversation."),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let note = workspace.join("note.md");
    fs::write(&note, "Before the review.\n").unwrap();

    let mut editor = Editor::start(&fixture);
    editor.initialize();
    editor.request(
        2,
        "session/new",
        json!({"cwd":workspace,"mcpServers":[{
            "name":"unconfigured","command":"mcp-fixture-missing","args":[],"env":[]
        }]}),
    );
    let (rejected, _) = editor.response(2);
    assert_eq!(rejected["error"]["code"], -32602);
    assert!(
        rejected["error"]["message"]
            .as_str()
            .unwrap()
            .contains("must match")
    );

    let session = editor.new_session(3, &workspace);
    editor.request(4, "session/prompt", json!({"sessionId":session,"prompt":[
        {"type":"text","text":"Edit the attached note."},
        {"type":"resource_link","name":"note.md","uri":url::Url::from_file_path(&note).unwrap().as_str()},
        {"type":"image","mimeType":"image/png","data":PNG}
    ]}));
    let (review, before) = editor.permission();
    let call = &review["params"]["toolCall"];
    let call_id = &call["toolCallId"];
    assert_eq!(review["params"]["sessionId"], session);
    assert_eq!(call["kind"], "edit");
    assert!(
        call["content"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .contains("+After the review.")
    );
    assert!(before.iter().any(|message| update(message, "tool_call")
        && message["params"]["update"]["toolCallId"] == *call_id));
    assert_eq!(fs::read_to_string(&note).unwrap(), "Before the review.\n");

    editor.send(
        json!({"jsonrpc":"2.0","id":review["id"],"result":{"outcome":{
            "outcome":"selected","optionId":"allow-once"
        }}}),
    );
    let (result, output) = editor.response(4);
    assert_eq!(result["result"]["stopReason"], "end_turn", "{result}");
    assert!(output.iter().any(|message| {
        let tool = &message["params"]["update"];
        update(message, "tool_call") && tool["kind"] == "read" && tool["toolCallId"] != *call_id
    }));
    assert!(
        output
            .iter()
            .any(|message| update(message, "tool_call_update")
                && message["params"]["update"]["toolCallId"] == *call_id
                && message["params"]["update"]["status"] == "completed")
    );
    assert_eq!(agent_text(&output), "Updated in the editor.");
    assert_eq!(fs::read_to_string(&note).unwrap(), "After the review.\n");
    editor.finish();

    let mut editor = Editor::start(&fixture);
    editor.initialize();
    let unrelated = workspace.join("unrelated");
    fs::create_dir(&unrelated).unwrap();
    editor.request(20, "session/list", json!({"cwd":workspace}));
    let (listed, _) = editor.response(20);
    let known = listed["result"]["sessions"].as_array().unwrap();
    assert_eq!(known.len(), 1);
    assert_eq!(known[0]["sessionId"], session);
    assert_eq!(known[0]["title"], "Edit the attached note.");
    assert!(known[0]["updatedAt"].as_str().unwrap().ends_with('Z'));
    editor.request(
        5,
        "session/load",
        json!({"sessionId":session,"cwd":unrelated,"mcpServers":[]}),
    );
    let (wrong_scope, replay) = editor.response(5);
    assert!(wrong_scope["error"].is_object() && replay.is_empty());

    editor.request(
        6,
        "session/load",
        json!({"sessionId":session,"cwd":workspace,"mcpServers":[]}),
    );
    let (loaded, replay) = editor.response(6);
    assert!(loaded["result"].is_object(), "{loaded}");
    assert!(replay.iter().any(|message| {
        update(message, "user_message_chunk")
            && message["params"]["update"]["content"]["text"]
                .as_str()
                .is_some_and(|text| text.contains("Edit the attached note."))
    }));
    assert!(
        replay
            .iter()
            .any(|message| update(message, "user_message_chunk")
                && message["params"]["update"]["content"]["data"] == PNG)
    );
    assert_eq!(agent_text(&replay), "Updated in the editor.");

    let queued: Value = serde_json::from_str(&successful(
        fixture
            .app()
            .args([
                "run",
                "--resume",
                &session,
                "--enqueue",
                "--json",
                "A request from the terminal.",
            ])
            .output()
            .unwrap(),
    ))
    .unwrap();
    editor.request(
        7,
        "session/prompt",
        json!({"sessionId":session,"prompt":[{"type":"text","text":"A prompt while the queue is busy."}]}),
    );
    let (busy, _) = editor.response(7);
    assert!(
        busy["error"]["message"]
            .as_str()
            .unwrap()
            .contains("other work waiting")
    );
    let receipts: Vec<Value> = serde_json::from_str(&successful(
        fixture
            .app()
            .args(["queue", "list", &session, "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(receipts[0]["request_id"], queued["request_id"]);
    assert_eq!(receipts[0]["status"], "queued");
    assert!(receipts.iter().any(|receipt| receipt["prompt_preview"]
        == "A prompt while the queue is busy."
        && receipt["status"] == "cancelled"));
    successful(
        fixture
            .app()
            .args(["queue", "cancel", queued["request_id"].as_str().unwrap()])
            .output()
            .unwrap(),
    );

    editor.request(
        8,
        "session/prompt",
        json!({"sessionId":session,"prompt":[{"type":"text","text":"Continue."}]}),
    );
    let (continued, output) = editor.response(8);
    assert_eq!(continued["result"]["stopReason"], "end_turn");
    assert_eq!(agent_text(&output), "Continued the saved conversation.");
    editor.request(9, "session/close", json!({"sessionId":session}));
    assert!(editor.response(9).0["result"].is_object());
    editor.finish();

    let requests = provider.join().unwrap();
    assert!(requests[0].body.to_string().contains("Before the review."));
    assert!(requests[0].body.to_string().contains(PNG));
    assert!(
        requests[3]
            .body
            .to_string()
            .contains("Updated in the editor.")
    );
}

#[test]
fn editor_resumes_with_saved_context_without_replaying_the_transcript() {
    let (fixture, provider) = Fixture::new(vec![
        chat_text("The saved answer is Cedar Hall."),
        chat_text("Cedar Hall is still the venue."),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let other = fixture.root.path().join("other");
    fs::create_dir(&other).unwrap();

    let mut editor = Editor::start(&fixture);
    editor.initialize();
    let session = editor.new_session(2, &workspace);
    editor.request(
        3,
        "session/prompt",
        json!({"sessionId":session,"prompt":[
            {"type":"text","text":"Remember the workshop venue."}
        ]}),
    );
    let (first, updates) = editor.response(3);
    assert_eq!(first["result"]["stopReason"], "end_turn", "{first}");
    assert_eq!(agent_text(&updates), "The saved answer is Cedar Hall.");
    editor.finish();

    let mut editor = Editor::start(&fixture);
    editor.initialize();
    editor.request(
        2,
        "session/resume",
        json!({
            "sessionId":session,"cwd":other,"mcpServers":[]
        }),
    );
    let (wrong_workspace, updates) = editor.response(2);
    assert_eq!(wrong_workspace["error"]["code"], -32602);
    assert!(updates.is_empty());
    editor.request(
        3,
        "session/resume",
        json!({
            "sessionId":session,"cwd":workspace,"additionalDirectories":[other],"mcpServers":[]
        }),
    );
    let (extra_root, updates) = editor.response(3);
    assert_eq!(extra_root["error"]["code"], -32602);
    assert!(updates.is_empty());
    editor.request(
        4,
        "session/resume",
        json!({
            "sessionId":session,"cwd":workspace,"mcpServers":[]
        }),
    );
    let (resumed, updates) = editor.response(4);
    assert!(resumed["result"].is_object(), "{resumed}");
    assert!(updates.is_empty(), "{updates:?}");
    let (commands, updates) =
        editor.wait_for(|message| update(message, "available_commands_update"));
    assert_eq!(commands["params"]["sessionId"], session);
    assert!(updates.is_empty(), "{updates:?}");

    editor.request(
        5,
        "session/prompt",
        json!({"sessionId":session,"prompt":[
            {"type":"text","text":"Which venue did we choose?"}
        ]}),
    );
    let (second, updates) = editor.response(5);
    assert_eq!(second["result"]["stopReason"], "end_turn", "{second}");
    assert_eq!(agent_text(&updates), "Cedar Hall is still the venue.");
    editor.finish();
    let requests = provider.join().unwrap();
    assert!(
        requests[1]
            .body
            .to_string()
            .contains("The saved answer is Cedar Hall.")
    );
}

#[cfg(unix)]
#[test]
fn editor_rejects_a_delegated_session_outside_its_checkout() {
    use super::worktrees::git;

    let (fixture, provider) = Fixture::new(vec![chat_text("Isolated child answer.")]);
    let config = fixture.config("openai_compatible");
    let settings = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        r#"
settings.agents.general.delegation = {
  profiles = {'writer'}, isolation = 'worktree',
  max_children = 1, child_budget = {steps = 2, tool_calls = 1, output_tokens = 128},
}
settings.agents.writer = {instructions = 'Prepare an isolated draft.'}
settings.profiles.writer = {agent = 'writer', provider = 'fixture'}
return settings
"#,
    );
    fs::write(config, settings).unwrap();
    let workspace = fixture.workspace();
    git(&workspace, &["init", "--quiet"]);
    git(
        &workspace,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-qm",
            "Fixture",
        ],
    );
    let app = || {
        let mut command = fixture.app();
        command.arg("--workspace").arg(&workspace);
        command
    };
    let receipt: Value = serde_json::from_str(&successful(
        app()
            .args(["run", "--enqueue", "--json", "Parent task"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    let parent = receipt["session_id"].as_str().unwrap();
    let child_log = successful(
        app()
            .args([
                "agents",
                "delegate",
                parent,
                "writer",
                "--json",
                "Prepare the draft.",
            ])
            .output()
            .unwrap(),
    );
    let child_events = events(child_log.as_bytes());
    let child = child_events[0]["session_id"].as_str().unwrap();
    let children: Value = serde_json::from_str(&successful(
        app()
            .args(["agents", "list", parent, "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert!(children[0]["worktree"]["path"].is_string(), "{children}");

    let mut editor = Editor::start_in(&fixture, Some(&workspace));
    editor.initialize();
    for (id, method) in [(2, "session/load"), (3, "session/resume")] {
        editor.request(
            id,
            method,
            json!({"sessionId":child,"cwd":workspace,"mcpServers":[]}),
        );
        let (rejected, updates) = editor.response(id);
        assert_eq!(rejected["error"]["code"], -32602, "{rejected}");
        assert!(updates.is_empty());
    }
    editor.finish();
    assert_eq!(provider.join().unwrap().len(), 1);
}

#[test]
fn editor_paginates_saved_workspace_sessions_and_honors_a_fixed_workspace() {
    let (fixture, provider) = Fixture::new(vec![chat_text("A scoped child response.")]);
    let config = fixture.config("openai_compatible");
    let config_text = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        "settings.profiles.reader = { agent = 'general', provider = 'fixture' }\nreturn settings",
    );
    fs::write(config, config_text).unwrap();
    let workspace = fixture.workspace();
    let other = fixture.root.path().join("other");
    fs::create_dir(&other).unwrap();
    let enqueue = |directory: Option<&Path>, title: &str| {
        let mut command = fixture.app();
        if let Some(directory) = directory {
            command.arg("--workspace").arg(directory);
        } else {
            command.arg("--no-workspace");
        }
        let reply: Value = serde_json::from_str(&successful(
            command
                .args(["run", "--enqueue", "--json", title])
                .output()
                .unwrap(),
        ))
        .unwrap();
        reply["session_id"].as_str().unwrap().to_owned()
    };
    let expected: std::collections::BTreeSet<_> = (0..35)
        .map(|index| enqueue(Some(&workspace), &format!("Workspace task {index}")))
        .collect();
    let other_id = enqueue(Some(&other), "Other workspace");
    enqueue(None, "Personal conversation");
    let archived = enqueue(Some(&workspace), "Archived conversation");
    successful(
        fixture
            .app()
            .args(["sessions", "archive", &archived])
            .output()
            .unwrap(),
    );
    let parent = expected.first().unwrap();
    let child = successful(
        fixture
            .app()
            .arg("--workspace")
            .arg(&workspace)
            .args([
                "agents",
                "delegate",
                parent,
                "reader",
                "Scoped child task",
                "--json",
            ])
            .output()
            .unwrap(),
    );
    let child_events = events(child.as_bytes());
    let child_id = child_events[0]["session_id"].as_str().unwrap();
    successful(
        fixture
            .app()
            .args(["sessions", "branch", child_id])
            .output()
            .unwrap(),
    );

    let mut editor = Editor::start(&fixture);
    editor.initialize();
    editor.request(2, "session/list", json!({"cwd":workspace}));
    let (first, _) = editor.response(2);
    let first = &first["result"];
    assert_eq!(first["sessions"].as_array().unwrap().len(), 32);
    let cursor = first["nextCursor"].as_str().unwrap();
    editor.request(3, "session/list", json!({"cwd":workspace,"cursor":cursor}));
    let (second, _) = editor.response(3);
    let second = &second["result"];
    assert_eq!(second["sessions"].as_array().unwrap().len(), 3);
    assert!(second.get("nextCursor").is_none());
    let actual = [first, second]
        .iter()
        .flat_map(|page| page["sessions"].as_array().unwrap())
        .map(|session| {
            assert_eq!(session["cwd"].as_str(), workspace.to_str());
            session["sessionId"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(expected, actual);

    editor.request(4, "session/list", json!({"cwd":other,"cursor":cursor}));
    let (mismatch, _) = editor.response(4);
    assert_eq!(mismatch["error"]["code"], -32602);
    editor.request(5, "session/list", json!({"cwd":other}));
    let (separate, _) = editor.response(5);
    let separate = separate["result"]["sessions"].as_array().unwrap();
    assert_eq!(separate.len(), 1);
    assert_eq!(separate[0]["sessionId"], other_id);
    editor.finish();

    let mut fixed = Editor::start_in(&fixture, Some(&other));
    fixed.initialize();
    fixed.request(2, "session/list", json!({}));
    let (listed, _) = fixed.response(2);
    let sessions = listed["result"]["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["sessionId"], other_id);
    fixed.request(3, "session/list", json!({"cwd":workspace}));
    let (wrong, _) = fixed.response(3);
    assert_eq!(wrong["error"]["code"], -32602);
    fixed.finish();
    assert_eq!(provider.join().unwrap().len(), 1);
}

#[test]
fn editor_disconnect_during_review_leaves_the_file_unmodified() {
    let (fixture, provider) = Fixture::new(vec![chat_call(
        "files_edit",
        json!({"path":"note.md","text":"Changes\n"}),
        true,
    )]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let mut editor = Editor::start(&fixture);
    editor.initialize();
    let session = editor.new_session(2, &workspace);
    editor.request(
        3,
        "session/prompt",
        json!({"sessionId":session,"prompt":[{"type":"text","text":"Write a note."}]}),
    );
    editor.permission();
    editor.finish();
    assert!(!workspace.join("note.md").exists());
    let receipts: Value = serde_json::from_str(&successful(
        fixture
            .app()
            .args(["queue", "list", &session, "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(receipts[0]["status"], "cancelled");
    assert_eq!(provider.join().unwrap().len(), 1);
}

#[test]
fn editor_cancels_a_pending_edit_and_refuses_a_competing_prompt() {
    let (fixture, provider) = Fixture::new(vec![
        chat_call(
            "files_edit",
            json!({"path":"note.md","text":"Changes\n"}),
            true,
        ),
        chat_text("The editor can continue after cancellation."),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let mut editor = Editor::start(&fixture);
    editor.initialize();
    let session = editor.new_session(2, &workspace);
    let prompt = json!({"sessionId":session,"prompt":[{"type":"text","text":"Write a note."}]});
    editor.request(3, "session/prompt", prompt.clone());
    let (review, _) = editor.permission();
    editor.request(4, "session/prompt", prompt);
    assert!(
        editor.response(4).0["error"]["message"]
            .as_str()
            .unwrap()
            .contains("active prompt")
    );
    editor.send(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}));
    editor.send(
        json!({"jsonrpc":"2.0","id":review["id"],"result":{"outcome":{"outcome":"cancelled"}}}),
    );
    let (cancelled, _) = editor.response(3);
    assert_eq!(
        cancelled["result"]["stopReason"], "cancelled",
        "{cancelled}"
    );
    assert!(!workspace.join("note.md").exists());
    editor.request(
        5,
        "session/prompt",
        json!({"sessionId":session,"prompt":[{"type":"text","text":"Continue in chat."}]}),
    );
    let (continued, output) = editor.response(5);
    assert_eq!(continued["result"]["stopReason"], "end_turn", "{continued}");
    assert_eq!(
        agent_text(&output),
        "The editor can continue after cancellation."
    );
    editor.finish();
    assert_eq!(provider.join().unwrap().len(), 2);
}

fn agent_text(events: &[Value]) -> String {
    events
        .iter()
        .filter(|event| update(event, "agent_message_chunk"))
        .filter_map(|event| event["params"]["update"]["content"]["text"].as_str())
        .collect::<String>()
}
