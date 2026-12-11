//! Code discovery with local parsers and a small language server over stdio.

use super::*;

#[test]
fn local_outline_ranks_definitions_and_obeys_workspace_discovery() {
    let (fixture, server) = Fixture::new(vec![
        chat_call("code_outline", json!({"query":"LOOKUP"}), true).replace("call_demo", "search"),
        chat_call(
            "code_outline",
            json!({"directory":"src", "glob":"*.ts", "limit":1}),
            true,
        )
        .replace("call_demo", "typescript"),
        chat_text("Found the definitions."),
    ]);
    let config = fixture.config("openai_compatible");
    let settings = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        "settings.policies = { scoped = { workspace_paths = { { pattern='src/private.rs', read='deny' } } } }\n\
         settings.profiles.general.policy = 'scoped'\nreturn settings",
    );
    fs::write(config, settings).unwrap();
    let root = fixture.workspace();
    fs::create_dir_all(root.join("src/generated")).unwrap();
    for (path, content) in [
        (".gitignore", "/src/generated/\n"),
        (
            "src/client.py",
            "def lookup_prefix():\n    return lookup()\n",
        ),
        (
            "src/main.rs",
            "fn example() { lookup(); }\n\nfn lookup() {}\n",
        ),
        ("src/client.js", "export const client_lookup = () => {};\n"),
        ("src/server.go", "package app\n\nfunc lookupServer() {}\n"),
        (
            "src/client.ts",
            "export interface LookupOptions {}\nexport function lookup() {}\n",
        ),
        (
            "src/view.tsx",
            "export function LookupView() { return <div />; }\n",
        ),
        ("src/private.rs", "fn private_lookup() {}\n"),
        ("src/generated/out.rs", "fn generated_lookup() {}\n"),
    ] {
        fs::write(root.join(path), content).unwrap();
    }
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(root)
        .args(["run", "--json", "Locate the lookup definitions."])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let journal = events(&output.stdout);
    let content = |id: &str| {
        let result = &journal
            .iter()
            .find(|event| event["event"] == "tool_finished" && event["result"]["call_id"] == id)
            .unwrap()["result"];
        assert_eq!(result["status"], "completed", "{result}");
        result["content"].as_str().unwrap()
    };
    assert_eq!(
        content("search"),
        "src/client.ts:2: function lookup\n\
         src/main.rs:3: function lookup\n\
         src/client.py:1: function lookup_prefix\n\
         src/client.ts:1: interface LookupOptions\n\
         src/server.go:3: function lookupServer\n\
         src/view.tsx:1: function LookupView\n\
         src/client.js:1: function client_lookup\n"
    );
    assert_eq!(
        content("typescript"),
        "src/client.ts:1: interface LookupOptions\n[definition limit reached. Narrow the query or directory]\n"
    );
    let requests = server.join().unwrap();
    let tools = requests[0].body["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .any(|tool| tool["function"]["name"] == "code_outline")
    );
    assert!(
        tools
            .iter()
            .all(|tool| tool["function"]["name"] != "code_lookup")
    );
}

/// A language server for `.rs` files that knows one source file well enough to answer.
const FAKE_SERVER: &str = r#"
import json, os, re, sys

def try_write(path):
    try:
        with open(path, "w") as written:
            written.write("written by the language server")
        return "writable"
    except OSError:
        return "read-only"

access = (try_write("server-was-here.txt"),
          try_write(os.path.join("target", "server-was-here.txt")) if os.path.isdir("target") else "missing")
documents = {}
configured = {"value": None}
next_id = [1000]

def send(message):
    body = json.dumps(message).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()

def receive():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        line = line.strip()
        if not line:
            break
        name, _, value = line.partition(b":")
        if name.lower() == b"content-length":
            length = int(value)
    return json.loads(sys.stdin.buffer.read(length))

def place(uri, line, character):
    return {"uri": uri, "range": {"start": {"line": line, "character": character},
                                  "end": {"line": line, "character": character + 6}}}

def occurrences(uri, word):
    found = []
    for number, text in enumerate(documents[uri].split("\n")):
        for match in re.finditer(r"\b%s\b" % word, text):
            found.append((number, match.start()))
    return found

def publish(uri, version):
    lines = list(enumerate(documents[uri].split("\n")))
    diagnostics = [
        {"range": {"start": {"line": number, "character": text.index("FIXME")},
                   "end": {"line": number, "character": text.index("FIXME") + 5}},
         "severity": 2, "message": "FIXME left in the code", "source": "fake"}
        for number, text in lines if "FIXME" in text
    ] + [
        {"range": {"start": {"line": number, "character": text.index("BROKEN")},
                   "end": {"line": number, "character": text.index("BROKEN") + 6}},
         "severity": 1, "message": "cannot find value `BROKEN` in this scope", "code": "E0425"}
        for number, text in lines if "BROKEN" in text
    ]
    send({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
          "params": {"uri": uri, "version": version, "diagnostics": diagnostics}})

def answer(method, params):
    if method == "initialize":
        send({"jsonrpc": "2.0", "method": "$/progress",
              "params": {"token": "index", "value": {"kind": "begin", "title": "Indexing"}}})
        return {"capabilities": {
            "textDocumentSync": 1, "definitionProvider": True, "referencesProvider": True,
            "hoverProvider": True, "documentSymbolProvider": True, "workspaceSymbolProvider": True,
        }}
    uri = params.get("textDocument", {}).get("uri")
    if method == "textDocument/definition":
        number, start = occurrences(uri, "helper")[-1]
        return [place(uri, number, start)]
    if method == "textDocument/references":
        return [place(uri, number, start) for number, start in occurrences(uri, "helper")]
    if method == "textDocument/hover":
        return {"contents": {"kind": "markdown",
                             "value": "fn helper() -> u8\n\ncheck: %s\nworkspace: %s\ntarget: %s"
                                      % (configured["value"], access[0], access[1])}}
    if method == "textDocument/documentSymbol":
        return [{"name": re.match(r"fn (\w+)", text).group(1), "kind": 12,
                 "range": {"start": {"line": number, "character": 0}, "end": {"line": number, "character": 1}},
                 "selectionRange": {"start": {"line": number, "character": 3}, "end": {"line": number, "character": 4}}}
                for number, text in enumerate(documents[uri].split("\n")) if text.startswith("fn ")]
    if method == "workspace/symbol":
        uri = next(iter(documents))
        number, start = occurrences(uri, "helper")[-1]
        return [{"name": "helper", "kind": 12, "location": place(uri, number, start)}]
    if method == "shutdown":
        return None
    raise LookupError(method)

while True:
    message = receive()
    method = message.get("method")
    params = message.get("params") or {}
    if "id" in message and method is None:
        if message["id"] == 1000:
            configured["value"] = message["result"][0]
        continue
    if method == "initialized":
        send({"jsonrpc": "2.0", "id": next_id[0], "method": "workspace/configuration",
              "params": {"items": [{"section": "fake.check"}]}})
        send({"jsonrpc": "2.0", "method": "$/progress",
              "params": {"token": "index", "value": {"kind": "end"}}})
    elif method == "textDocument/didOpen":
        document = params["textDocument"]
        documents[document["uri"]] = document["text"]
        publish(document["uri"], document["version"])
    elif method == "textDocument/didChange":
        uri = params["textDocument"]["uri"]
        documents[uri] = params["contentChanges"][-1]["text"]
        publish(uri, params["textDocument"]["version"])
    elif method == "exit":
        sys.exit(0)
    elif "id" in message:
        try:
            send({"jsonrpc": "2.0", "id": message["id"], "result": answer(method, params)})
        except LookupError:
            send({"jsonrpc": "2.0", "id": message["id"],
                  "error": {"code": -32601, "message": "unknown method " + method}})
"#;

const SOURCE: &str = "fn main() {\n    let value = helper();\n    println!(\"{value}\"); // FIXME log it\n}\n\nfn helper() -> u8 {\n    7\n}\n";

fn lookups() -> Vec<Value> {
    vec![
        json!({"operation": "definition", "path": "src/main.rs", "line": 2, "symbol": "helper"}),
        json!({"operation": "references", "path": "src/main.rs", "line": 6, "symbol": "helper"}),
        json!({"operation": "hover", "path": "src/main.rs", "line": 2, "symbol": "helper"}),
        json!({"operation": "symbols", "path": "src/main.rs"}),
        json!({"operation": "workspace_symbols", "path": "src/main.rs", "query": "help"}),
        json!({"operation": "diagnostics", "path": "src/main.rs"}),
        json!({"operation": "implementation", "path": "src/main.rs", "line": 6, "symbol": "helper"}),
        json!({"operation": "definition", "path": "notes.txt", "line": 1}),
        json!({"operation": "hover", "path": "src/main.rs", "line": 2, "symbol": "missing"}),
    ]
}

/// Ask every lookup through `alsvth run` and return each call's receipt.
fn run_lookups(contained: bool) -> Option<(Vec<Value>, Fixture)> {
    let calls = lookups();
    let replies = calls
        .iter()
        .enumerate()
        .map(|(index, arguments)| {
            chat_call("code_lookup", arguments.clone(), true)
                .replace("call_demo", &format!("call-{index}"))
        })
        .chain([chat_text("Finished.")])
        .collect();
    let (fixture, server) = Fixture::new(replies);
    let workspace = fixture.workspace();
    fs::create_dir_all(workspace.join("src")).unwrap();
    fs::create_dir_all(workspace.join("tools")).unwrap();
    fs::write(workspace.join("src/main.rs"), SOURCE).unwrap();
    fs::write(workspace.join("notes.txt"), "Notes.\n").unwrap();
    fs::write(workspace.join("tools/fake_server.py"), FAKE_SERVER).unwrap();
    let config = fixture.config("openai_compatible");
    let text = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        &format!(
            r#"
settings.agents.general.budgets.steps = 16
settings.language_servers = {{
  fake = {{
    command = {{ "python3", "tools/fake_server.py" }},
    extensions = {{ "rs" }},
    contained = {contained},{writable}
    settings = {{ fake = {{ check = "clippy" }} }},
    start_seconds = 10,
  }},
}}
return settings
"#,
            writable = if contained {
                "\n    writable = { \"target\" },"
            } else {
                ""
            },
        ),
    );
    fs::write(&config, text).unwrap();
    if contained {
        let doctor = successful(fixture.app().arg("doctor").output().unwrap());
        if !doctor.contains("Contained process execution: available") {
            eprintln!("skipped: this host cannot contain processes");
            return None;
        }
    }
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(&workspace)
        .current_dir(&workspace)
        .args(["run", "--json", "Look around the code."])
        .output()
        .unwrap();
    let journal = events(successful(output).as_bytes());
    let receipts = (0..calls.len())
        .map(|index| {
            journal
                .iter()
                .find(|event| {
                    event["event"] == "tool_finished"
                        && event["result"]["call_id"] == format!("call-{index}")
                })
                .unwrap_or_else(|| panic!("missing receipt for call {index}"))["result"]
                .clone()
        })
        .collect();
    let requests = server.join().unwrap();
    let offered = requests[0].body["tools"].as_array().unwrap();
    let lookup = offered
        .iter()
        .find(|tool| tool["function"]["name"] == "code_lookup")
        .expect("code_lookup is offered");
    assert!(
        lookup["function"]["description"]
            .as_str()
            .unwrap()
            .contains("It reads .rs files."),
        "{lookup}"
    );
    Some((receipts, fixture))
}

fn check(receipts: &[Value], access: &str) {
    let content = |index: usize| receipts[index]["content"].as_str().unwrap().to_owned();
    let status = |index: usize| receipts[index]["status"].as_str().unwrap().to_owned();
    for index in 0..6 {
        assert_eq!(status(index), "completed", "{}", content(index));
    }
    assert_eq!(content(0), "src/main.rs:6:4: fn helper() -> u8 {");
    assert_eq!(
        content(1),
        "src/main.rs:2:17: let value = helper();\nsrc/main.rs:6:4: fn helper() -> u8 {"
    );
    // The server asked for its settings and was answered from the configuration.
    assert_eq!(
        content(2),
        format!("fn helper() -> u8\n\ncheck: clippy\n{access}")
    );
    assert_eq!(
        content(3),
        "function main · line 1\nfunction helper · line 6"
    );
    assert_eq!(content(4), "function helper · src/main.rs:6:4");
    assert_eq!(
        content(5),
        "src/main.rs:3:29: warning: FIXME left in the code (fake)"
    );
    for (index, expected) in [
        (6, "the fake language server cannot find implementations"),
        (
            7,
            "no language server reads notes.txt. The configured servers read .rs files",
        ),
        (8, "line 2 of src/main.rs does not contain \"missing\""),
    ] {
        assert_ne!(status(index), "completed", "{}", content(index));
        assert!(content(index).contains(expected), "{}", content(index));
    }
}

#[test]
fn a_language_server_answers_where_code_is_defined_used_and_wrong() {
    if !Path::new("/usr/bin/python3").is_file() {
        eprintln!("skipped: python3 is not installed");
        return;
    }
    let (receipts, fixture) = run_lookups(false).unwrap();
    let workspace = fixture.workspace();
    check(&receipts, "workspace: writable\ntarget: missing");
    assert!(workspace.join("server-was-here.txt").is_file());
}

#[test]
fn a_contained_language_server_reads_the_workspace_it_cannot_change() {
    if !Path::new("/usr/bin/python3").is_file() {
        eprintln!("skipped: python3 is not installed");
        return;
    }
    let Some((receipts, fixture)) = run_lookups(true) else {
        return;
    };
    let workspace = fixture.workspace();
    // Only the folder listed under writable can change, and Alsvith created it.
    check(&receipts, "workspace: read-only\ntarget: writable");
    assert!(!workspace.join("server-was-here.txt").exists());
    assert!(workspace.join("target/server-was-here.txt").is_file());
}

#[test]
fn an_edit_reports_the_errors_a_language_server_finds_in_the_changed_file() {
    if !Path::new("/usr/bin/python3").is_file() {
        eprintln!("skipped: python3 is not installed");
        return;
    }
    let broken = SOURCE.replace("    7\n", "    BROKEN\n");
    let call = |name: &str, arguments: Value, id: &str| {
        chat_call(name, arguments, true).replace("call_demo", id)
    };
    let (fixture, server) = Fixture::new(vec![
        call(
            "files_edit",
            json!({"path": "src/main.rs", "text": broken}),
            "break",
        ),
        call(
            "files_replace",
            json!({"path": "src/main.rs", "old": "BROKEN", "new": "7"}),
            "repair",
        ),
        call(
            "files_edit",
            json!({"path": "notes.txt", "text": "Plain notes.\n"}),
            "notes",
        ),
        call(
            "files_edit",
            json!({"path": "src/lib.rs", "text": "fn quiet() { BROKEN }\n"}),
            "quiet",
        ),
        chat_text("Finished."),
    ]);
    let workspace = fixture.workspace();
    fs::create_dir_all(workspace.join("src")).unwrap();
    fs::create_dir_all(workspace.join("tools")).unwrap();
    fs::write(workspace.join("src/main.rs"), SOURCE).unwrap();
    fs::write(workspace.join("tools/fake_server.py"), FAKE_SERVER).unwrap();
    let config = fixture.config("openai_compatible");
    let text = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        r#"
settings.agents.general.budgets.steps = 16
settings.policies = { build = { workspace_edit = "allow" } }
settings.profiles.general.policy = "build"
settings.language_servers = {
  fake = {
    command = { "python3", "tools/fake_server.py" },
    extensions = { "rs" },
    contained = false,
    start_seconds = 10,
  },
}
return settings
"#,
    );
    fs::write(&config, text).unwrap();
    let run = |prompt: &str| {
        let output = fixture
            .app()
            .arg("--workspace")
            .arg(&workspace)
            .current_dir(&workspace)
            .args(["run", "--json", prompt])
            .output()
            .unwrap();
        events(successful(output).as_bytes())
    };
    let journal = run("Change the helper.");
    let receipt = |id: &str| {
        journal
            .iter()
            .find(|event| event["event"] == "tool_finished" && event["result"]["call_id"] == id)
            .unwrap_or_else(|| panic!("missing receipt for {id}"))["result"]["content"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let broke = receipt("break");
    assert!(
        broke.ends_with(
            "[The fake language server reports these errors in src/main.rs after this change:\nsrc/main.rs:7:5: error: cannot find value `BROKEN` in this scope [E0425]]"
        ),
        "{broke}"
    );
    // The FIXME warning stays out at the default level.
    assert!(!broke.contains("FIXME"), "{broke}");
    assert!(
        receipt("repair").ends_with("[The fake language server reports no errors in src/main.rs.]"),
        "{}",
        receipt("repair")
    );
    assert!(
        !receipt("notes").contains("language server"),
        "{}",
        receipt("notes")
    );
    assert!(receipt("quiet").contains("cannot find value"));
    // The model reads the report with the tool result.
    let requests = server.join().unwrap();
    assert!(requests[1].body["messages"].to_string().contains("E0425"));

    // Warnings are reported when asked for.
    let (fixture_two, server_two) = Fixture::new(vec![
        call(
            "files_edit",
            json!({"path": "src/main.rs", "text": SOURCE.replace("    7\n", "    8\n")}),
            "warn",
        ),
        chat_text("Finished."),
    ]);
    let config_two = fixture_two.config("openai_compatible");
    let settings = fs::read_to_string(&config)
        .unwrap()
        .replace(&fixture.endpoint, &fixture_two.endpoint)
        .replace(
            "start_seconds = 10,",
            "start_seconds = 10, after_edit = \"warnings\",",
        );
    fs::write(&config_two, settings).unwrap();
    let output = fixture_two
        .app()
        .arg("--workspace")
        .arg(&workspace)
        .current_dir(&workspace)
        .args(["run", "--json", "Restore the helper."])
        .output()
        .unwrap();
    let journal = events(successful(output).as_bytes());
    let warned = journal
        .iter()
        .find(|event| event["event"] == "tool_finished")
        .unwrap()["result"]["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        warned.ends_with(
            "errors or warnings in src/main.rs after this change:\nsrc/main.rs:3:29: warning: FIXME left in the code (fake)]"
        ),
        "{warned}"
    );
    server_two.join().unwrap();
}
