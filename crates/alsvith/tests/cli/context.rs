use super::{Fixture, chat_call, chat_text, events, successful};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Output};

fn configure_read(fixture: &Fixture, policy: Option<&str>) -> PathBuf {
    let config = fixture.config("openai_compatible");
    let input = fs::read_to_string(&config)
        .unwrap()
        .replace("context_window = 16384", "context_window = 4096");
    let mut overrides = String::from(
        "settings.profiles.general.tools = { default = 'off', include = { 'files_read' } }\n",
    );
    if let Some(policy) = policy {
        overrides.push_str(&format!(
            "settings.agents.general.context = {{ tool_results = '{policy}' }}\n"
        ));
    }
    let text = input.replace("return settings", &format!("{overrides}return settings"));
    fs::write(&config, text).unwrap();

    let workspace = fixture.workspace();
    let line = "雪 briefing \"evidence\" \\ details. ".repeat(12);
    let document = format!("{line}\n").repeat(42) + "End of the source document.\n";
    fs::write(workspace.join("sources.txt"), document).unwrap();
    workspace
}

fn run_read(fixture: &Fixture, workspace: PathBuf) -> Output {
    fixture
        .app()
        .arg("--workspace")
        .arg(workspace)
        .args(["run", "--json", "Summarize sources.txt."])
        .output()
        .unwrap()
}

fn read_call() -> String {
    chat_call("files_read", json!({"path":"sources.txt"}), true)
}

#[test]
fn small_context_completes_file_read_with_an_excerpt_and_preserves_the_receipt() {
    let (fixture, server) = Fixture::new(vec![read_call(), chat_text("Brief completed.")]);
    let workspace = configure_read(&fixture, None);
    let transcript = events(successful(run_read(&fixture, workspace)).as_bytes());
    assert_eq!(transcript.last().unwrap()["outcome"], "completed");
    let receipt = transcript
        .iter()
        .find(|event| event["event"] == "tool_finished")
        .unwrap();
    let result = receipt["result"]["content"].as_str().unwrap();
    assert!(result.contains("End of the source document."));

    let requests = server.join().unwrap();
    let messages = requests[1].body["messages"].as_array().unwrap();
    assert_eq!(
        messages[messages.len() - 2]["tool_calls"][0]["id"],
        "call_demo"
    );
    let observation = messages.last().unwrap();
    assert_eq!(observation["tool_call_id"], "call_demo");
    let content: Value = serde_json::from_str(observation["content"].as_str().unwrap()).unwrap();
    assert_eq!(content["status"], "completed");
    assert_eq!(content["source"], "sources.txt");
    let excerpt = content["output"].as_str().unwrap();
    assert!(excerpt.contains("1: 雪 briefing \"evidence\" \\ details."));
    assert!(excerpt.contains("Tool output shortened for model context"));
    assert!(!excerpt.contains("End of the source document."));

    let context = &transcript
        .iter()
        .find(|event| event["event"] == "model_started" && event["step"] == 2)
        .unwrap()["context"];
    assert_eq!(context["excerpted_tool_results"], 1);
    assert!(context["estimated_input_tokens"].as_u64().unwrap() <= 2048);

    let session = receipt["session_id"].as_str().unwrap();
    let persisted = successful(
        fixture
            .app()
            .args(["sessions", "export", session, "--include-content"])
            .output()
            .unwrap(),
    );
    assert!(
        events(persisted.as_bytes())
            .iter()
            .any(|event| event == receipt)
    );
}

#[test]
fn full_tool_result_policy_stops_before_sending_an_unfit_request() {
    let (fixture, server) = Fixture::new(vec![read_call()]);
    let workspace = configure_read(&fixture, Some("full"));
    let output = run_read(&fixture, workspace);
    assert_eq!(output.status.code(), Some(4));
    let transcript = events(&output.stdout);
    assert_eq!(transcript.last().unwrap()["outcome"], "failed");
    assert!(
        transcript.last().unwrap()["detail"]
            .as_str()
            .unwrap()
            .contains("exceeds the model context budget")
    );
    assert_eq!(
        transcript
            .iter()
            .filter(|event| event["event"] == "model_started")
            .count(),
        1
    );
    assert_eq!(server.join().unwrap().len(), 1);
}
