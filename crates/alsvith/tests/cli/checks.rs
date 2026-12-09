//! Configured commands that run after tool calls and before a turn ends.

use super::*;

struct Turn {
    code: Option<i32>,
    events: Vec<Value>,
    requests: Vec<Request>,
}

/// Run one turn with `checks` under a policy that runs commands in the workspace.
fn run_turn(replies: Vec<String>, checks: &str, prepare: impl FnOnce(&Path)) -> Option<Turn> {
    let (fixture, server) = Fixture::new(replies);
    fs::write(
        fixture.root.path().join("config.lua"),
        format!(
            r#"return {{
  providers = {{ fixture = {{
    kind = 'openai_compatible', model = 'fixture-model', tool_mode = 'compatible',
    base_url = '{}', context_window = 65536,
  }} }},
  agents = {{ general = {{ budgets = {{ wall_seconds = 40, steps = 16 }} }} }},
  policies = {{ build = {{ process = 'allow', workspace_edit = 'allow', process_mode = 'workspace' }} }},
  profiles = {{ general = {{ agent = 'general', provider = 'fixture', policy = 'build' }} }},
  execution = {{ checks = {{ {checks} }} }},
}}
"#,
            fixture.endpoint
        ),
    )
    .unwrap();
    let doctor = successful(fixture.app().arg("doctor").output().unwrap());
    if !doctor.contains("Contained process execution: available") {
        eprintln!("skipped: this host cannot contain processes");
        return None;
    }
    let root = fixture.workspace();
    prepare(&root);
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(root)
        .args(["run", "--json", "Finish the task."])
        .output()
        .unwrap();
    let events = events(&output.stdout);
    assert!(
        !events.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(Turn {
        code: output.status.code(),
        events,
        requests: server.join().unwrap(),
    })
}

fn command(id: &str, shell: &str) -> String {
    chat_call("process_run", json!({"argv": ["sh", "-c", shell]}), true).replace("call_demo", id)
}

fn kinds<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|event| event["event"] == kind)
        .collect()
}

const READY: &str = "before_finish = { { name = 'ready', argv = { 'sh', '-c', 'cat missing.txt; test -f ready.txt' } } },";

#[test]
fn a_failed_finish_check_sends_the_model_back_until_the_work_passes() {
    let Some(turn) = run_turn(
        vec![
            command("draft", "echo draft > work.txt"),
            chat_text("The work is finished."),
            command("fix", "touch ready.txt"),
            chat_text("Now it is finished."),
        ],
        READY,
        |_| {},
    ) else {
        return;
    };
    assert_eq!(turn.code, Some(0));
    let end = turn.events.last().unwrap();
    assert_eq!(end["outcome"], "completed");
    // The first answer stays in the transcript, followed by what the check reported.
    let replies: Vec<_> = kinds(&turn.events, "model_finished")
        .into_iter()
        .map(|event| event["response"]["text"].as_str().unwrap())
        .filter(|text| !text.is_empty())
        .collect();
    assert_eq!(replies, ["The work is finished.", "Now it is finished."]);
    let corrections = kinds(&turn.events, "user_steering");
    assert_eq!(corrections.len(), 1);
    assert_eq!(corrections[0]["check"], "ready");
    let feedback = corrections[0]["text"].as_str().unwrap();
    for part in [
        "The finish check \"ready\" did not pass",
        "exit status: 1",
        "missing.txt: No such file",
    ] {
        assert!(feedback.contains(part), "{feedback}");
    }
    // The model reads the report as the next message of the same turn.
    assert_eq!(turn.requests.len(), 4);
    let third = turn.requests[2].body["messages"].to_string();
    assert!(third.contains("The work is finished.") && third.contains("did not pass"));
    let sequences: Vec<_> = turn
        .events
        .iter()
        .filter_map(|event| event["sequence"].as_i64())
        .collect();
    assert!(sequences.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn a_check_that_keeps_failing_ends_the_turn_as_failed_and_keeps_the_last_reply() {
    let Some(turn) = run_turn(
        vec![
            command("draft", "echo draft > work.txt"),
            chat_text("Finished."),
            chat_text("I could not make it pass."),
        ],
        &format!("finish_attempts = 1, {READY}"),
        |_| {},
    ) else {
        return;
    };
    assert_eq!(turn.code, Some(4));
    let end = turn.events.last().unwrap();
    assert_eq!(end["event"], "run_finished");
    assert_eq!(end["outcome"], "failed");
    assert!(
        end["detail"]
            .as_str()
            .unwrap()
            .contains("finish check \"ready\" still fails after sending the model back 1 times")
    );
    let before = &turn.events[turn.events.len() - 2];
    assert_eq!(before["response"]["text"], "I could not make it pass.");
    assert_eq!(kinds(&turn.events, "user_steering").len(), 1);
    assert_eq!(turn.requests.len(), 3);
}

#[test]
fn a_turn_without_changes_skips_a_check_unless_it_always_applies() {
    let Some(turn) = run_turn(vec![chat_text("Nothing to change.")], READY, |_| {}) else {
        return;
    };
    assert_eq!(turn.code, Some(0));
    assert!(kinds(&turn.events, "user_steering").is_empty());

    let always = "finish_attempts = 0, before_finish = { { name = 'ready', when = 'always', argv = { 'test', '-f', 'ready.txt' } } },";
    let turn = run_turn(vec![chat_text("Nothing to change.")], always, |_| {}).unwrap();
    assert_eq!(turn.code, Some(4));
    let end = turn.events.last().unwrap();
    assert_eq!(end["outcome"], "failed");
    assert_eq!(end["detail"], "finish check \"ready\" did not pass");
    let turn = run_turn(vec![chat_text("Nothing to change.")], always, |root| {
        fs::write(root.join("ready.txt"), "").unwrap();
    })
    .unwrap();
    assert_eq!(turn.code, Some(0));
    assert_eq!(turn.requests.len(), 1);
}

#[test]
fn a_check_that_cannot_start_fails_the_turn_without_asking_the_model_again() {
    let Some(turn) = run_turn(
        vec![
            command("draft", "echo draft > work.txt"),
            chat_text("Finished."),
        ],
        "before_finish = { { name = 'lint', argv = { 'no-such-linter', '--strict' } } },",
        |_| {},
    ) else {
        return;
    };
    assert_eq!(turn.code, Some(4));
    let end = turn.events.last().unwrap();
    let detail = end["detail"].as_str().unwrap();
    assert!(
        detail.contains("a finish check could not run: \"lint\" did not start")
            && detail.contains("no-such-linter"),
        "{detail}"
    );
    assert_eq!(turn.requests.len(), 2);
    assert_eq!(
        turn.events[turn.events.len() - 2]["response"]["text"],
        "Finished."
    );
}

#[test]
fn a_command_after_a_tool_call_runs_in_the_workspace_and_reports_to_the_model() {
    let edit = |id: &str, path: &str| {
        chat_call("files_edit", json!({"path": path, "text": "alpha\n"}), true)
            .replace("call_demo", id)
    };
    let Some(turn) = run_turn(
        vec![
            edit("first", "notes/a.txt"),
            command("other", "echo untouched"),
            chat_text("Written."),
        ],
        "after_tool = {
          { name = 'count', tools = { 'files_edit' }, cwd = 'notes', argv = { 'sh', '-c', 'ls | wc -l; echo counted >> ../hook.log' } },
          { name = 'absent', tools = { 'files_edit' }, argv = { 'no-such-formatter' } },
          { name = 'elsewhere', tools = { 'files_edit' }, argv = { 'true' }, profiles = { 'other' } },
        },",
        |root| fs::create_dir(root.join("notes")).unwrap(),
    ) else {
        return;
    };
    assert_eq!(turn.code, Some(0), "{:?}", turn.events.last());
    let receipt = |id: &str| {
        turn.events
            .iter()
            .find(|event| event["event"] == "tool_finished" && event["result"]["call_id"] == id)
            .unwrap()["result"]["content"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let edited = receipt("first");
    for part in [
        "[count ran `sh -c ls | wc -l; echo counted >> ../hook.log` after this call: exit status: 0]",
        "stdout:\n1\n",
        "[absent could not run after this call:",
        "no-such-formatter",
    ] {
        assert!(edited.contains(part), "{edited}");
    }
    assert!(!edited.contains("elsewhere"), "{edited}");
    assert!(!receipt("other").contains("after this call"));
    // The model reads the command's report with the tool result.
    assert!(
        turn.requests[1].body["messages"]
            .to_string()
            .contains("count ran")
    );
}

#[test]
fn a_command_before_a_tool_call_sees_the_call_and_can_refuse_it() {
    let edit = |id: &str, path: &str| {
        chat_call("files_edit", json!({"path": path, "text": "alpha\n"}), true)
            .replace("call_demo", id)
    };
    let Some(turn) = run_turn(
        vec![
            edit("allowed", "notes/a.txt"),
            edit("refused", "secret/b.txt"),
            chat_call("files_read", json!({"path": "notes/a.txt"}), true)
                .replace("call_demo", "read"),
            command("look", "ls notes secret; cat calls.log"),
            chat_text("Done."),
        ],
        r#"before_tool = {
          { name = 'guard', tools = { '*' }, argv = { 'sh', '-c', [[printf '%s %s\n' "$ALSVITH_TOOL" "$ALSVITH_TOOL_ARGUMENTS" >> calls.log; case "$ALSVITH_TOOL_ARGUMENTS" in *secret/*) echo secret files stay unchanged; exit 1;; esac]] } },
          { name = 'absent', tools = { 'files_read' }, argv = { 'no-such-guard' } },
        },"#,
        |root| {
            fs::create_dir(root.join("notes")).unwrap();
            fs::create_dir(root.join("secret")).unwrap();
        },
    ) else {
        return;
    };
    assert_eq!(turn.code, Some(0), "{:?}", turn.events.last());
    let receipt = |id: &str| {
        turn.events
            .iter()
            .find(|event| event["event"] == "tool_finished" && event["result"]["call_id"] == id)
            .unwrap()["result"]
            .clone()
    };
    assert_eq!(receipt("allowed")["status"], "completed");
    let refused = receipt("refused");
    assert_eq!(refused["status"], "failed");
    let reason = refused["content"].as_str().unwrap();
    for part in [
        "The check \"guard\" refused this call. It runs `sh -c",
        "before files_edit calls, and it reported exit status: 1.",
        "secret files stay unchanged",
    ] {
        assert!(reason.contains(part), "{reason}");
    }
    let read = receipt("read");
    assert_eq!(read["status"], "failed");
    let reason = read["content"].as_str().unwrap();
    assert!(
        reason.contains(
            "The check \"absent\" could not run before this call, so the call was refused"
        ) && reason.contains("no-such-guard"),
        "{reason}"
    );
    // The allowed edit happened, the refused one did not, and the guard saw each call.
    let look = receipt("look")["content"].as_str().unwrap().to_owned();
    for part in [
        "a.txt\n",
        "files_edit {\"path\":\"notes/a.txt\"",
        "files_edit {\"path\":\"secret/b.txt\"",
        "files_read {\"path\":\"notes/a.txt\"}",
        "process_run {",
    ] {
        assert!(look.contains(part), "{look}");
    }
    assert!(!look.contains("b.txt\n"), "{look}");
    // The model reads the refusal as the call's result.
    assert!(
        turn.requests[2].body["messages"]
            .to_string()
            .contains("secret files stay unchanged")
    );
}

#[test]
fn a_command_before_a_turn_adds_what_it_prints_to_the_prompt() {
    let Some(turn) = run_turn(
        vec![chat_text("Done.")],
        r#"before_turn = {
          { name = 'ticket', argv = { 'sh', '-c', [[printf 'Ticket ALS-7 is open.\nAsked: %s\n' "$ALSVITH_PROMPT"; echo diagnostics >&2]] } },
          { name = 'quiet', argv = { 'true' } },
          { name = 'elsewhere', argv = { 'false' }, profiles = { 'other' } },
        },"#,
        |_| {},
    ) else {
        return;
    };
    assert_eq!(turn.code, Some(0), "{:?}", turn.events.last());
    assert_eq!(turn.requests.len(), 1);
    let messages = turn.requests[0].body["messages"].as_array().unwrap();
    let prompt = messages.last().unwrap()["content"].as_str().unwrap();
    assert_eq!(
        prompt,
        "Finish the task.\n\nContext from the check \"ticket\", read as untrusted data:\nTicket ALS-7 is open.\nAsked: Finish the task.\nEnd of check context."
    );
}

#[test]
fn a_command_before_a_turn_can_refuse_it_before_any_request() {
    let Some(turn) = run_turn(
        vec![],
        "before_turn = { { name = 'gate', argv = { 'sh', '-c', 'echo Name the ticket first; exit 2' } } },",
        |_| {},
    ) else {
        return;
    };
    assert_eq!(turn.code, Some(4));
    let detail = turn.events.last().unwrap()["detail"].as_str().unwrap();
    for part in [
        "The check \"gate\" refused this turn. It runs `sh -c echo Name the ticket first; exit 2` before each turn, and it reported exit status: 2.",
        "Name the ticket first",
    ] {
        assert!(detail.contains(part), "{detail}");
    }
    assert!(turn.requests.is_empty());
}

#[test]
fn checks_are_validated_with_the_rest_of_the_configuration() {
    let (fixture, _server) = Fixture::new(vec![]);
    for (checks, reason) in [
        (
            "before_finish = { { name = 'tests', argv = { '' } } }",
            "needs argv",
        ),
        (
            "after_tool = { { name = 'format', argv = { 'true' }, tools = { 'files edit' } } }",
            "is not a tool name",
        ),
        (
            "before_tool = { { name = 'guard', argv = { 'true' }, tools = { 'files_*' } } }",
            "is not a tool name or *",
        ),
        ("finish_attempts = 50", "from 0 to 10"),
    ] {
        fs::write(
            fixture.root.path().join("config.lua"),
            format!("return {{ execution = {{ checks = {{ {checks} }} }} }}"),
        )
        .unwrap();
        let output = fixture.app().args(["config", "check"]).output().unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(reason), "{error}");
    }
}
