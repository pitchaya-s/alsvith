use std::fs;

use serde_json::{Value, json};

use super::{Fixture, chat_call, chat_text, events, successful};

fn configure(fixture: &Fixture) {
    let config = fixture.config("openai_compatible");
    let content = fs::read_to_string(&config)
        .unwrap()
        .replace("context_window = 16384", "context_window = 4096")
        .replace(
            "wall_seconds = 15",
            "wall_seconds = 15, output_tokens = 256",
        )
        .replace(
            "return settings",
            "settings.agents.general.context = { compaction = {
              instructions = 'Summarize and preserve exact dates and owners.',
              summary_tokens = 128,
            } }
            return settings",
        );
    fs::write(config, content).unwrap();
}

fn run(fixture: &Fixture, session: Option<&str>, prompt: &str) -> Vec<Value> {
    let mut command = fixture.app();
    command.args(["run", "--json"]);
    if let Some(session) = session {
        command.args(["--resume", session]);
    }
    command.arg(prompt);
    events(successful(command.output().unwrap()).as_bytes())
}

fn event<'a>(events: &'a [Value], kind: &str) -> &'a Value {
    events
        .iter()
        .find(|event| event["event"] == kind)
        .unwrap_or_else(|| panic!("missing {kind} event"))
}

fn source_turn() -> String {
    "The archived chair is Mira. ".to_owned() + &"Previous planning record. ".repeat(241)
}

fn new_turn() -> String {
    "Move on to the Nimbus group. ".to_owned() + &"Draft reading group details. ".repeat(174)
}

#[test]
fn compaction_restores_the_checkpoint_and_extends_it_after_later_overflow() {
    let first_reply = "The first meeting is on Tuesday. ".repeat(90);
    let second_reply = "The revised plan is ready. ".repeat(64);
    let (fixture, server) = Fixture::new(vec![
        chat_text(&first_reply),
        chat_text("Mira chairs the archived group. Its first meeting is on Tuesday."),
        chat_text(&second_reply),
        chat_text("The Nimbus discussion continues."),
        chat_text("Mira chairs the first group on Tuesday. The Nimbus plan is ready."),
        chat_text("Revised schedule confirmed."),
    ]);
    configure(&fixture);
    let first = run(&fixture, None, &source_turn());
    let session = first[0]["session_id"].as_str().unwrap();
    let second = run(&fixture, Some(session), &new_turn());
    let checkpoint = &event(&second, "context_checkpoint")["checkpoint"];
    assert_eq!(
        checkpoint["first_sequence"],
        event(&first, "user_message")["sequence"]
    );
    assert_eq!(
        checkpoint["through_sequence"],
        event(&first, "model_finished")["sequence"]
    );
    assert!(checkpoint["previous_through_sequence"].is_null());
    assert_eq!(
        event(&second, "model_started")["context"]["checkpoint_through_sequence"],
        checkpoint["through_sequence"]
    );
    assert!(!second.iter().any(|event| {
        event["event"] == "text_delta" && event["text"].as_str().unwrap().contains("Mira chairs")
    }));

    let resumed = run(
        &fixture,
        Some(session),
        "Retain this date confirmation verbatim.",
    );
    assert_eq!(
        event(&resumed, "model_started")["context"]["checkpoint_through_sequence"],
        checkpoint["through_sequence"]
    );
    let revision = "Revisit the schedule. ".to_owned() + &"New scheduling details. ".repeat(265);
    let revised = run(&fixture, Some(session), &revision);
    let expanded = &event(&revised, "context_checkpoint")["checkpoint"];
    assert_eq!(
        expanded["previous_through_sequence"],
        checkpoint["through_sequence"]
    );
    assert_eq!(
        expanded["first_sequence"],
        event(&second, "user_message")["sequence"]
    );
    assert_eq!(
        expanded["through_sequence"],
        event(&second, "model_finished")["sequence"]
    );

    let requests = server.join().unwrap();
    for index in [1, 4] {
        let summary = &requests[index].body;
        assert_eq!(summary["max_tokens"], 128);
        assert!(summary["tools"].is_null());
        assert!(
            summary["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("exact dates and owners")
        );
    }
    let first_summary = requests[1].body["messages"].to_string();
    assert!(first_summary.contains("The archived chair is Mira"));
    assert!(!first_summary.contains("Move on to the Nimbus group"));
    let resumed_input = requests[3].body["messages"].to_string();
    assert!(resumed_input.contains("Mira chairs the archived group"));
    assert!(resumed_input.contains("Move on to the Nimbus group"));
    assert!(!resumed_input.contains("Previous planning record"));
    let second_summary = requests[4].body["messages"].to_string();
    assert!(second_summary.contains("Mira chairs the archived group"));
    assert!(second_summary.contains("Move on to the Nimbus group"));
    assert!(!second_summary.contains("Retain this date confirmation"));
    let final_input = requests[5].body["messages"].to_string();
    assert!(final_input.contains("Retain this date confirmation verbatim"));
    assert!(final_input.contains("The Nimbus plan is ready"));

    let hits: Value = serde_json::from_str(&successful(
        fixture
            .app()
            .args([
                "sessions",
                "search",
                "archived chair",
                "--messages",
                "--json",
            ])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(
        hits[0]["sequence"],
        event(&first, "user_message")["sequence"]
    );

    let branch = successful(
        fixture
            .app()
            .args(["sessions", "branch", session])
            .output()
            .unwrap(),
    );
    let inherited = events(
        successful(
            fixture
                .app()
                .args(["sessions", "export", branch.trim(), "--include-content"])
                .output()
                .unwrap(),
        )
        .as_bytes(),
    );
    assert!(inherited.iter().any(|event| event["text"] == source_turn()));
    assert!(
        !inherited
            .iter()
            .any(|event| event["event"] == "context_checkpoint")
    );
}

#[test]
fn a_summary_response_with_a_tool_call_falls_back_without_dispatch() {
    let (fixture, server) = Fixture::new(vec![
        chat_text(&"The previous plan is settled. ".repeat(100)),
        chat_call(
            "files_replace",
            json!({"path":"notes.md","old":"Before","new":"After"}),
            true,
        ),
        chat_text("The latest request is complete."),
    ]);
    configure(&fixture);
    let first = run(&fixture, None, &source_turn());
    let session = first[0]["session_id"].as_str().unwrap();
    let second = run(&fixture, Some(session), &new_turn());
    assert_eq!(
        event(&second, "context_compaction_failed")["reason"],
        "model returned an unusable compaction summary"
    );
    assert_eq!(event(&second, "context_compacted")["omitted_messages"], 2);
    assert_eq!(second.last().unwrap()["outcome"], "completed");
    assert!(!second.iter().any(|event| matches!(
        event["event"].as_str(),
        Some("tool_started" | "approval_required" | "context_checkpoint")
    )));
    let requests = server.join().unwrap();
    assert!(requests[1].body["tools"].is_null());
    let fallback = requests[2].body["messages"].to_string();
    assert!(fallback.contains("Move on to the Nimbus group"));
    assert!(!fallback.contains("Previous planning record"));
}
