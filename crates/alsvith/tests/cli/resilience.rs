//! How a turn behaves when the model endpoint fails, stalls or disconnects.

use std::sync::mpsc;

use super::*;

/// What the scripted endpoint does with one connection.
enum Step {
    /// Answer with an HTTP status and these extra header lines.
    Status(u16, &'static str),
    /// Read the request and stay silent.
    Silence,
    /// Open an event stream and stay silent.
    OpenThenSilence,
    /// Open an event stream and close it without a frame.
    OpenThenClose,
    /// Send a frame without output and close the stream.
    EmptyFrameThenClose,
    /// End the stream properly without any output.
    EmptyReply,
    /// Send a frame without output and stay silent.
    EmptyFrameThenSilence,
    /// Send one text frame and stay silent.
    FrameThenSilence,
    /// Stream a complete reply.
    Reply(&'static str),
}

/// Serve `steps` in order. Silent connections stay open until the returned sender drops.
fn endpoint(steps: Vec<Step>) -> (Fixture, thread::JoinHandle<usize>, mpsc::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let (release, held) = mpsc::channel::<()>();
    let server = thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let mut open = Vec::new();
        let mut served = 0;
        let deadline = Instant::now() + Duration::from_secs(20);
        for step in steps {
            let mut connection = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(_) if held.try_recv() != Err(mpsc::TryRecvError::Empty) => return served,
                    Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
                    Err(error) => panic!("no request arrived: {error}"),
                }
            };
            connection.set_nonblocking(false).unwrap();
            connection
                .set_read_timeout(Some(Duration::from_secs(8)))
                .unwrap();
            read_request(&connection);
            served += 1;
            let stream =
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            match step {
                Step::Status(code, headers) => {
                    let reply = format!(
                        "HTTP/1.1 {code} Fixture\r\n{headers}Content-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                    );
                    connection.write_all(reply.as_bytes()).unwrap();
                }
                Step::Silence => open.push(connection),
                Step::OpenThenSilence => {
                    connection.write_all(stream.as_bytes()).unwrap();
                    connection.write_all(b": keep-alive\n\n").unwrap();
                    open.push(connection);
                }
                Step::OpenThenClose => connection.write_all(stream.as_bytes()).unwrap(),
                Step::EmptyFrameThenClose | Step::EmptyReply | Step::EmptyFrameThenSilence => {
                    connection.write_all(stream.as_bytes()).unwrap();
                    let mut frame = sse(&[
                        json!({"choices":[{"delta":{"role":"assistant"},"finish_reason":null}]}),
                    ]);
                    if matches!(step, Step::EmptyReply) {
                        frame.push_str("data: [DONE]\n\n");
                    }
                    connection.write_all(frame.as_bytes()).unwrap();
                    if matches!(step, Step::EmptyFrameThenSilence) {
                        open.push(connection);
                    }
                }
                Step::FrameThenSilence => {
                    connection.write_all(stream.as_bytes()).unwrap();
                    let frame = sse(&[
                        json!({"choices":[{"delta":{"content":"Partial"},"finish_reason":null}]}),
                    ]);
                    connection.write_all(frame.as_bytes()).unwrap();
                    open.push(connection);
                }
                Step::Reply(text) => {
                    connection.write_all(stream.as_bytes()).unwrap();
                    connection.write_all(chat_text(text).as_bytes()).unwrap();
                }
            }
        }
        // Keep silent connections open until the client has given up on them.
        let _ = held.recv_timeout(Duration::from_secs(20));
        served
    });
    let fixture = Fixture {
        root: tempdir().unwrap(),
        endpoint,
    };
    let config = fixture.config("openai_compatible");
    let settings = fs::read_to_string(&config).unwrap().replace(
        "context_window = 16384,",
        "context_window = 16384, idle_timeout_seconds = 1,",
    );
    assert!(settings.contains("idle_timeout_seconds = 1"));
    fs::write(config, settings).unwrap();
    (fixture, server, release)
}

fn turn(fixture: &Fixture) -> Output {
    fixture
        .app()
        .args(["--no-workspace", "run", "--json", "Say hello."])
        .output()
        .unwrap()
}

fn retries(events: &[Value]) -> Vec<&Value> {
    events
        .iter()
        .filter(|event| event["event"] == "model_retry_scheduled")
        .collect()
}

fn answer(events: &[Value]) -> String {
    events
        .iter()
        .filter(|event| event["event"] == "text_delta")
        .map(|event| event["text"].as_str().unwrap())
        .collect()
}

#[test]
fn server_errors_and_overload_are_retried_and_honor_retry_after() {
    let (fixture, server, release) = endpoint(vec![
        Step::Status(500, ""),
        Step::Status(529, "Retry-After: 1\r\n"),
        Step::Reply("Hello after two failures."),
    ]);
    let started = Instant::now();
    let output = turn(&fixture);
    let waited = started.elapsed();
    drop(release);
    let journal = events(&successful(output).into_bytes());
    assert_eq!(answer(&journal), "Hello after two failures.");
    let scheduled = retries(&journal);
    assert_eq!(scheduled.len(), 2, "{scheduled:?}");
    assert_eq!(scheduled[0]["attempt"], 2);
    assert_eq!(scheduled[1]["attempt"], 3);
    assert!(
        scheduled[1]["wait_millis"].as_u64().unwrap() >= 1000,
        "the second wait follows Retry-After: {scheduled:?}"
    );
    assert!(waited >= Duration::from_secs(1), "{waited:?}");
    assert_eq!(server.join().unwrap(), 3);
}

#[test]
fn an_endpoint_that_produces_no_output_is_retried_until_one_does() {
    for first in [
        Step::Silence,
        Step::OpenThenSilence,
        Step::OpenThenClose,
        Step::EmptyFrameThenClose,
        Step::EmptyReply,
        Step::EmptyFrameThenSilence,
    ] {
        let (fixture, server, release) = endpoint(vec![first, Step::Reply("Recovered.")]);
        let output = turn(&fixture);
        drop(release);
        let journal = events(&successful(output).into_bytes());
        assert_eq!(answer(&journal), "Recovered.");
        assert_eq!(retries(&journal).len(), 1, "{journal:?}");
        assert_eq!(server.join().unwrap(), 2);
    }
}

#[test]
fn a_stall_after_output_and_a_rejected_request_fail_without_another_attempt() {
    let (fixture, server, release) = endpoint(vec![
        Step::FrameThenSilence,
        Step::Reply("This reply must never be requested."),
    ]);
    let output = turn(&fixture);
    drop(release);
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    let journal = events(&output.stdout);
    assert!(answer(&journal).starts_with("Partial"), "{journal:?}");
    assert!(retries(&journal).is_empty());
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("model stream stalled for 1 seconds"),
        "{output:?}"
    );
    assert_eq!(server.join().unwrap(), 1);

    let (fixture, server, release) = endpoint(vec![
        Step::Status(400, ""),
        Step::Reply("This reply must never be requested."),
    ]);
    let output = turn(&fixture);
    drop(release);
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    assert!(retries(&events(&output.stdout)).is_empty());
    assert_eq!(server.join().unwrap(), 1);
}
