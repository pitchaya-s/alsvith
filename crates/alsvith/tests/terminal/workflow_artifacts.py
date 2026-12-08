from copy import deepcopy
import hashlib
import json
import sqlite3
import subprocess
import threading

from .fixture import BINARY, Fixture, connection, local_settings, tool_call, wait_for, write_config
from .goals import approve_next, state, stop_supervisor, wait_for_goal, reply
from .recovery import Journey, kill_owner, provider
from .workflows import node, workflow_view


def workflow_artifacts(root):
    validate_declarations(root)
    manual_artifact_acceptance(root)
    pinned_workflow_handoff(root)


def workflow_settings(port):
    settings = local_settings(port, tool_mode="compatible")
    settings["policies"] = {
        "review": {},
        "no-reading": {"workspace_read": "deny"},
    }
    settings["defaults"] = {"policy": "review"}
    settings["providers"]["reader"] = connection(port, model="reader-model")
    settings["profiles"]["reader"] = {"agent": "reader", "provider": "reader"}
    settings["agents"]["reader"] = {"instructions": "Read the accepted evidence."}
    settings["profiles"]["general"]["tools"] = {"default": "off", "include": ["files_replace"]}
    settings["agents"]["general"]["budgets"] = {"output_tokens": 256}
    settings["workflows"] = {
        "reference": {
            "inputs": {"path": {"type": "string", "default": "fixture.md"}},
            "tasks": {
                "draft": {
                    "outputs": {"agenda": {"path": "{{path}}", "type": "json"}},
                    "goal": {"objective": "Draft the confirmed agenda", "acceptance": "Check its seat count"},
                },
                "reader": {
                    "profile": "reader",
                    "inputs": {"reference": {"task": "draft", "output": "agenda"}},
                    "goal": {"objective": "Read the accepted agenda", "acceptance": "Compare the number to the artifact"},
                },
            },
        },
    }
    return settings


def validate_declarations(root):
    journey = Journey(root, "validate-workflow-artifacts", 9)
    config = journey.workspace.parent / "config.lua"
    original = workflow_settings(9)
    write_config(config, original)
    preview = json.loads(journey.cli("workflows", "plan", "reference", "--json").stdout)
    assert node(preview, "reader")["after"] == ["draft"]
    assert node(preview, "reader")["inputs"]["reference"] == {"task": "draft", "output": "agenda"}
    assert node(preview, "draft")["outputs"]["agenda"] == {"path": "fixture.md", "type": "json"}

    for patch, reason in [
        (lambda tasks: tasks["reader"]["inputs"]["reference"].update(task="typo"), "unknown producer"),
        (lambda tasks: tasks["reader"]["inputs"]["reference"].update(output="typo"), "unknown output"),
        (lambda tasks: tasks["draft"]["outputs"]["agenda"].update(type="binary"), "needs a text, Markdown, or JSON output"),
        (lambda tasks: tasks["draft"].update(after=["reader"]), "dependency cycle"),
    ]:
        settings = deepcopy(original)
        patch(settings["workflows"]["reference"]["tasks"])
        write_config(config, settings)
        rejected = journey.cli("config", "check", check=False)
        assert rejected.returncode == 2 and reason in rejected.stderr, rejected.stderr

    write_config(config, original)
    protected = journey.cli("workflows", "start", "reference", "--input", "path=.env", check=False)
    assert protected.returncode == 2 and "within the file policy" in protected.stderr, protected.stderr
    blocked = deepcopy(original)
    blocked["profiles"]["reader"]["policy"] = "no-reading"
    write_config(config, blocked)
    denied = journey.cli("workflows", "start", "reference", check=False)
    assert denied.returncode == 2 and 'admit artifacts for task "reader"' in denied.stderr, denied.stderr
    assert "allow policy" in denied.stderr
    assert journey.cli("sessions", "list", "--all").stdout == ""
    assert json.loads(journey.cli("workflows", "list", "--json").stdout) == []

    disabled = deepcopy(original)
    graph = disabled["workflows"]["reference"]
    graph["inputs"]["enabled"] = {"type": "boolean", "default": False}
    graph["tasks"]["draft"]["when"] = {"input": "enabled", "equals": True}
    write_config(config, disabled)
    skipped = json.loads(journey.cli("workflows", "start", "reference", "--json").stdout)
    assert skipped["status"] == "skipped" and skipped["skipped"] == 2
    assert skipped["artifacts"][0]["publication"] is None
    assert "condition" in skipped["artifacts"][0]["skipped"]
    unavailable = journey.cli("workflows", "artifact", skipped["id"], "draft", "agenda", check=False)
    assert unavailable.returncode == 2 and "was skipped" in unavailable.stderr
    print("Workflow artifact preflight checked producer names, types, inferred dependencies and receiver read authority")


def manual_artifact_acceptance(root):
    journey = Journey(root, "manual-workflow-artifacts", 9)
    settings = workflow_settings(9)
    draft = settings["workflows"]["reference"]["tasks"]["draft"]
    draft["outputs"]["archive"] = {"path": "archive.bin", "type": "binary"}
    draft["goal"]["checks"] = [{
        "path": "{{path}}",
        "schema": {"type": "object", "properties": {"seats": {"type": "integer"}}, "required": ["seats"]},
    }]
    write_config(journey.workspace.parent / "config.lua", settings)
    archive = journey.workspace / "archive.bin"
    raw = b"\x00\xff\x03\x80\xfe"
    archive.write_bytes(raw)
    # The archive is valid while the JSON file's existing value fails its acceptance schema.
    journey.file.write_bytes(b'{"seats":"42"}\n')
    run = json.loads(journey.cli("workflows", "start", "reference", "--paused", "--json").stdout)
    workflow = run["id"]
    draft_id = node(run, "draft")["goal"]["id"]
    assert all(item["publication"] is None for item in run["artifacts"])
    before = journey.cli("workflows", "artifact", workflow, "draft", "archive", check=False)
    assert before.returncode == 2 and "awaiting acceptance" in before.stderr

    denied = journey.cli("--policy", "no-reading", "goals", "complete", draft_id,
                         "--evidence", "Reviewed", check=False)
    assert denied.returncode == 2 and "allow policy" in denied.stderr
    wrong_worker = journey.cli("--profile", "reader", "goals", "complete", draft_id,
                              "--evidence", "Reviewed", check=False)
    assert wrong_worker.returncode == 2 and "original goal connection" in wrong_worker.stderr
    invalid = journey.cli("goals", "complete", draft_id, "--evidence", "Reviewed", check=False)
    assert invalid.returncode == 2 and "does not match its JSON Schema" in invalid.stderr
    assert all(item["publication"] is None for item in workflow_view(journey, workflow)["artifacts"])
    assert state(journey, draft_id)["status"] == "active"

    agenda = b'{"seats":42}\n'
    journey.file.write_bytes(agenda)
    accepted = journey.cli("goals", "complete", draft_id, "--evidence", "Compared with the reservation record")
    assert "Published archive" in accepted.stdout
    journey.file.unlink()
    archive.unlink()
    artifacts = json.loads(journey.cli("workflows", "artifacts", workflow, "--json").stdout)
    assert {a["name"]: a["publication"]["sha256"] for a in artifacts} == {
        "agenda": hashlib.sha256(agenda).hexdigest(), "archive": hashlib.sha256(raw).hexdigest(),
    }
    assert all("content" not in publication for publication in artifacts)
    assert journey.cli("workflows", "artifact", workflow, "draft", "agenda").stdout.encode() == agenda
    exported = subprocess.run([BINARY, *journey.arguments, "workflows", "artifact", workflow, "draft", "archive"],
                              env=journey.env, check=True, capture_output=True, timeout=10)
    assert exported.stdout == raw

    # Tamper only with the fixture database to exercise digest validation.
    db = journey.workspace.parent / "data" / "sessions.sqlite3"
    with sqlite3.connect(db) as saved:
        saved.execute("UPDATE workflow_outputs SET bytes = ? WHERE run_id = ? AND name = 'agenda'",
                      (b'{"seats":99}\n', workflow))
    tampered = journey.cli("workflows", "artifact", workflow, "draft", "agenda", check=False)
    assert tampered.returncode == 2 and "SHA-256 integrity check" in tampered.stderr
    assert tampered.stdout == ""
    journey.cli("workflows", "cancel", workflow)
    journey.cli("workflows", "forget", workflow, "--yes")
    assert state(journey, draft_id)["status"] == "completed"
    assert journey.cli("workflows", "artifacts", workflow, check=False).returncode == 2
    with sqlite3.connect(db) as saved:
        assert saved.execute("SELECT count(*) FROM workflow_outputs WHERE run_id = ?", (workflow,)).fetchone() == (0,)
    print("Manual acceptance published exact JSON and binary bytes atomically, and export enforced stored integrity")


def pinned_workflow_handoff(root):
    first_consumer = threading.Event()
    release_consumer = threading.Event()
    original = b'{"seats":42,"source":"accepted"}\n'
    digest = hashlib.sha256(original).hexdigest()

    class ArtifactProvider(Fixture):
        requests = []
        reader_calls = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if request["model"] == "reader-model":
                self.reader_calls.append(request)
                assert digest in last["content"]
                assert 'Workflow artifact "reference" from draft.agenda' in last["content"]
                assert original.decode().strip() in last["content"]
                assert "overwritten" not in last["content"]
                if len(self.reader_calls) == 1:
                    first_consumer.set()
                    release_consumer.wait(timeout=15)
                    return
                assert request["messages"] == self.reader_calls[0]["messages"]
                reply(self, "verify", "The accepted agenda specifies 42 seats.")
            elif last.get("tool_call_id") == "confirm-agenda":
                reply(self, "verify", "The confirmed agenda is ready for its checks.")
            else:
                assert "The operator has declared these workflow outputs" in json.dumps(request["messages"])
                self.chat_choice(tool_call("confirm-agenda", "files_replace", {
                    "path": "fixture.md", "old": "Before review.", "new": original.decode().strip(),
                }), "tool_calls")

    with provider(ArtifactProvider) as server:
        journey = Journey(root, "pinned-workflow-handoff", server.server_port)
        settings = workflow_settings(server.server_port)
        settings["workflows"]["reference"]["tasks"]["draft"]["goal"]["checks"] = [
            {"path": "{{path}}", "sha256": digest},
        ]
        write_config(journey.workspace.parent / "config.lua", settings)
        run = json.loads(journey.cli("workflows", "start", "reference", "--json").stdout)
        workflow = run["id"]
        draft_id = node(run, "draft")["goal"]["id"]
        reader_id = node(run, "reader")["goal"]["id"]
        try:
            journey.cli("goals", "pause", reader_id)
            removed = journey.cli("goals", "revise", reader_id, "--clear-prerequisites", check=False)
            assert removed.returncode == 2 and "retain the prerequisite for workflow input" in removed.stderr
            with journey.tty("queue", "serve", "--worker", "reader") as supervisor:
                wait_for(supervisor, "Queue worker · reader")
                approve_next(journey, draft_id)
                assert wait_for_goal(journey, draft_id, "completed")["turns"] == 1
                assert journey.file.read_bytes() == original
                view = workflow_view(journey, workflow)
                assert view["artifacts"][0]["publication"]["sha256"] == digest
                assert not ArtifactProvider.reader_calls
                stop_supervisor(supervisor)
            assert supervisor.exitstatus == 0

            # Recreating the same path must not change which workspace owns this run.
            original_workspace = journey.workspace.with_name("saved-workspace")
            journey.workspace.rename(original_workspace)
            journey.workspace.mkdir()
            try:
                reassigned = journey.cli("--profile", "reader", "goals", "assign", reader_id, check=False)
                assert reassigned.returncode == 2 and "original workspace directory" in reassigned.stderr
            finally:
                journey.workspace.rmdir()
                original_workspace.rename(journey.workspace)

            journey.file.write_bytes(b'{"seats":99,"source":"overwritten"}\n')
            with journey.tty("queue", "serve", "--worker", "reader") as next_owner:
                wait_for(next_owner, "Queue worker · reader")
                journey.cli("goals", "resume", reader_id)
                assert first_consumer.wait(timeout=8), next_owner.logfile_read.text()
                request = state(journey, reader_id)["current_request"]
                kill_owner(next_owner)
            release_consumer.set()
            journey.file.unlink()
            assert journey.receipt(request)["status"] == "interrupted"

            with journey.tty("queue", "serve", "--worker", "reader") as recovered:
                assert wait_for_goal(journey, reader_id, "awaiting_verification")["turns"] == 1
                assert journey.receipt(request)["status"] == "completed"
                journey.cli("goals", "complete", reader_id, "--evidence", "Compared 42 against the accepted agenda")
                assert workflow_view(journey, workflow)["status"] == "completed"
                assert len(ArtifactProvider.reader_calls) == 2
                assert sum(e["event"] == "run_recovered" for e in journey.events(reader_id)) == 1
                assert sum(e["event"] == "tool_started" for e in journey.events(draft_id)) == 1
                stop_supervisor(recovered)
            assert recovered.exitstatus == 0
        finally:
            release_consumer.set()
            server.shutdown()
    print("A different model received the accepted artifact through overwrite, deletion and request recovery")
