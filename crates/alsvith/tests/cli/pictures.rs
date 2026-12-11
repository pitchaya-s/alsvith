//! Pictures and documents attached to a turn and how each connection setting treats them.

use super::*;

/// The first bytes of a PNG file, enough for Alsvith to know it as a picture.
const PNG: &[u8] =
    b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89";

/// A one-page PDF, enough for Alsvith to know it as a document.
const PDF: &[u8] = b"%PDF-1.7\n1 0 obj << /Type /Page >> endobj\n%%EOF\n";

fn picture_fixture(
    replies: Vec<String>,
    images: &str,
) -> (Fixture, thread::JoinHandle<Vec<Request>>) {
    let (fixture, server) = Fixture::new(replies);
    let config = fixture.config("openai_compatible");
    fs::write(
        &config,
        fs::read_to_string(&config).unwrap().replace(
            "tool_mode = 'compatible',",
            &format!("tool_mode = 'compatible', {images}"),
        ),
    )
    .unwrap();
    let workspace = fixture.workspace();
    fs::write(workspace.join("chart.png"), PNG).unwrap();
    fs::write(workspace.join("notes.md"), "The chart covers March.\n").unwrap();
    (fixture, server)
}

#[cfg(unix)]
#[test]
fn an_attached_picture_reaches_the_model_beside_text_sources() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let (fixture, server) = picture_fixture(vec![chat_text("Sales rose.")], "");
    let workspace = fixture.workspace();
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(&workspace)
        .args([
            "run",
            "--json",
            "--attach",
            "chart.png",
            "--attach",
            "notes.md",
        ])
        .arg("What does the chart show?")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let projection = events(&output.stdout);
    let id = projection[0]["session_id"].as_str().unwrap().to_owned();
    let request = server.join().unwrap().remove(0);
    let content = &request.body["messages"].as_array().unwrap().last().unwrap()["content"];
    assert_eq!(content[0]["type"], "text");
    let text = content[0]["text"].as_str().unwrap();
    assert!(text.starts_with("What does the chart show?"), "{text}");
    assert!(
        text.contains(r#""chart.png" is picture 1 sent with this message."#),
        "{text}"
    );
    assert!(text.contains("The chart covers March."), "{text}");
    assert_eq!(
        content[1]["image_url"]["url"],
        format!("data:image/png;base64,{}", STANDARD.encode(PNG))
    );
    assert_eq!(content.as_array().unwrap().len(), 2);

    let shown = successful(
        fixture
            .app()
            .args(["sessions", "show", &id])
            .output()
            .unwrap(),
    );
    assert!(shown.contains("You (Picture chart.png)"), "{shown}");
    let watched = successful(
        fixture
            .app()
            .args(["sessions", "export", &id, "--include-content"])
            .output()
            .unwrap(),
    );
    let message = events(watched.as_bytes())
        .into_iter()
        .find(|event| event["event"] == "user_message")
        .unwrap();
    assert_eq!(
        message["media"],
        json!([{"media_type":"image/png", "bytes": PNG.len()}])
    );
    assert!(!watched.contains(&STANDARD.encode(PNG)));
}

#[cfg(unix)]
#[test]
fn a_model_without_pictures_refuses_them_before_any_request() {
    let (fixture, server) = picture_fixture(vec![], "images = false,");
    let workspace = fixture.workspace();
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(&workspace)
        .args(["run", "--attach", "chart.png", "What does the chart show?"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains(r#"the model "fixture-model" does not take pictures"#),
        "{error}"
    );
    drop(fixture);
    assert!(server.join().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn a_file_that_is_neither_text_nor_a_picture_is_refused() {
    let (fixture, server) = picture_fixture(vec![], "");
    let workspace = fixture.workspace();
    fs::write(workspace.join("archive.bin"), b"\x00\x01\x02\xff\xfe").unwrap();
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(&workspace)
        .args(["run", "--attach", "archive.bin", "Open the archive."])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains(
            "is neither UTF-8 text, a PNG, JPEG, GIF or WebP picture, nor a PDF document"
        ),
        "{error}"
    );
    drop(fixture);
    assert!(server.join().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn a_picture_from_any_folder_goes_with_a_turn_without_a_workspace() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let (fixture, server) = picture_fixture(vec![chat_text("A chart.")], "");
    let shots = fixture.root.path().join("Screenshots");
    fs::create_dir_all(&shots).unwrap();
    fs::write(shots.join("screen 1.png"), PNG).unwrap();
    fs::write(shots.join("notes.txt"), "Not a picture.").unwrap();

    let refused = fixture
        .app()
        .args(["--no-workspace", "run", "--picture"])
        .arg(shots.join("notes.txt"))
        .arg("What is this?")
        .output()
        .unwrap();
    assert!(!refused.status.success());
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(
        error.contains("notes.txt cannot be sent")
            && error.contains("not a PNG, JPEG, GIF or WebP"),
        "{error}"
    );

    let output = fixture
        .app()
        .args(["--no-workspace", "run", "--json", "--picture"])
        .arg(shots.join("screen 1.png"))
        .arg("What does the screenshot show?")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let request = server.join().unwrap().remove(0);
    let content = &request.body["messages"].as_array().unwrap().last().unwrap()["content"];
    let text = content[0]["text"].as_str().unwrap();
    assert!(text.starts_with("What does the screenshot show?"), "{text}");
    assert!(
        text.contains(r#""screen 1.png" is picture 1 sent with this message."#),
        "{text}"
    );
    assert_eq!(
        content[1]["image_url"]["url"],
        format!("data:image/png;base64,{}", STANDARD.encode(PNG))
    );
}

#[cfg(unix)]
#[test]
fn a_picture_the_model_reads_reaches_its_next_request_and_stays_out_of_exports() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let (fixture, server) = picture_fixture(
        vec![
            chat_call("files_read", json!({"path": "chart.png"}), true),
            chat_text("The chart is a single pixel."),
        ],
        "",
    );
    let workspace = fixture.workspace();
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(&workspace)
        .args(["run", "--json", "Look at chart.png."])
        .output()
        .unwrap();
    let stdout = successful(output);
    let id = events(stdout.as_bytes())[0]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let encoded = STANDARD.encode(PNG);
    let exported = successful(
        fixture
            .app()
            .args(["sessions", "export", &id, "--include-content"])
            .output()
            .unwrap(),
    );
    assert!(!exported.contains(&encoded), "{exported}");
    let finished = events(exported.as_bytes())
        .into_iter()
        .find(|event| event["event"] == "tool_finished")
        .unwrap();
    assert_eq!(
        finished["result"]["media"],
        json!([{"media_type":"image/png", "bytes": PNG.len()}])
    );

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2);
    let messages = requests[1].body["messages"].as_array().unwrap();
    let tool = &messages[messages.len() - 2];
    assert_eq!(tool["role"], "tool");
    let output = tool["content"].as_str().unwrap();
    assert!(
        output.contains(&format!(
            "chart.png is a picture (image/png, {} bytes), attached to this result.",
            PNG.len()
        )),
        "{output}"
    );
    let picture = messages.last().unwrap();
    assert_eq!(picture["role"], "user");
    assert_eq!(
        picture["content"][0]["text"],
        "The files_read call call_demo returned this picture:"
    );
    assert_eq!(
        picture["content"][1]["image_url"]["url"],
        format!("data:image/png;base64,{encoded}")
    );
}

#[cfg(unix)]
#[test]
fn a_gemini_connection_refuses_a_gif_before_any_request() {
    let (fixture, server) = Fixture::new(vec![]);
    fixture.config("gemini");
    let workspace = fixture.workspace();
    fs::write(workspace.join("spinner.gif"), b"GIF89a\x01\0\x01\0\0\0\0;").unwrap();
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(&workspace)
        .args(["run", "--attach", "spinner.gif", "What does it show?"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains(r#"the model "fixture-model" does not take image/gif pictures"#),
        "{error}"
    );
    drop(fixture);
    assert!(server.join().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn documents_attached_or_read_reach_the_model_as_files() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let (fixture, server) = picture_fixture(
        vec![
            chat_call("files_read", json!({"path": "appendix.pdf"}), true),
            chat_text("The report and its appendix agree."),
        ],
        "images = false,",
    );
    let workspace = fixture.workspace();
    fs::write(workspace.join("report.pdf"), PDF).unwrap();
    fs::write(workspace.join("appendix.pdf"), PDF).unwrap();
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(&workspace)
        .args(["run", "--json", "--attach", "report.pdf"])
        .arg("Check the report against appendix.pdf.")
        .output()
        .unwrap();
    let stdout = successful(output);
    let id = events(stdout.as_bytes())[0]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let file = json!({"type":"file", "file":{
        "filename":"document-1.pdf",
        "file_data":format!("data:application/pdf;base64,{}", STANDARD.encode(PDF)),
    }});

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2);
    let prompt = &requests[0].body["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["content"];
    let text = prompt[0]["text"].as_str().unwrap();
    assert!(
        text.contains(r#""report.pdf" is document 1 sent with this message."#),
        "{text}"
    );
    assert_eq!(prompt[1], file);
    let messages = requests[1].body["messages"].as_array().unwrap();
    let output = messages[messages.len() - 2]["content"].as_str().unwrap();
    assert!(
        output.contains(&format!(
            "appendix.pdf is a PDF document (application/pdf, {} bytes), attached to this result.",
            PDF.len()
        )),
        "{output}"
    );
    assert_eq!(
        messages.last().unwrap()["content"],
        json!([
            {"type":"text", "text":"The files_read call call_demo returned this document:"},
            file,
        ])
    );

    let shown = successful(
        fixture
            .app()
            .args(["sessions", "show", &id])
            .output()
            .unwrap(),
    );
    assert!(shown.contains("You (Document report.pdf)"), "{shown}");
}

#[cfg(unix)]
#[test]
fn a_connection_that_declines_documents_refuses_them_before_any_request() {
    let (fixture, server) = picture_fixture(vec![], "documents = false,");
    let workspace = fixture.workspace();
    fs::write(workspace.join("report.pdf"), PDF).unwrap();
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(&workspace)
        .args(["run", "--attach", "report.pdf", "Summarize the report."])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains(r#"the model "fixture-model" does not read PDF documents"#),
        "{error}"
    );
    drop(fixture);
    assert!(server.join().unwrap().is_empty());
}
