import json
from pathlib import Path
import threading
import uuid

import pexpect

from .fixture import Fixture, tool_call, turn, wait_for
from .recovery import Journey, kill_owner, provider


PUBLIC = "notes/public/change.md"
PRIVATE = "notes/draft.md"
HIDDEN = "HIDDEN_MILESTONE"
GUIDANCE = "VISIBLE_GUIDANCE"
REVIEW = "REVIEWED_MILESTONE"
VISIBLE = "PUBLIC_MILESTONE"
PROBE = "Check the workspace paths before updating the changelog."
DONE = "Workspace permission check finished."
QUEUED = "Check both files under the admitted policy."
DELEGATE = "Ask a separate reviewer to check the notes."


def file_group(*calls):
    tools = []
    for index, (id, name, arguments) in enumerate(calls):
        item, = tool_call(id, name, arguments)["tool_calls"]
        item["index"] = index
        tools.append(item)
    return {"tool_calls": tools}


class PolicyProvider(Fixture):
    requests = []

    def send_chat_reply(self, request):
        last = request["messages"][-1]
        if last["role"] == "tool":
            self.chat_choice({"content": DONE})
        elif last["content"] == PROBE:
            self.chat_choice(file_group(
                ("visible", "files_read", {"path": PUBLIC}),
                ("guide", "files_read", {"path": "guide.md"}),
                ("hidden", "files_read", {"path": "./notes//./draft.md"}),
                ("ask", "files_read", {"path": "review.md"}),
                ("excluded", "files_read", {"path": "archive/draft.md"}),
                ("list", "files_list", {}),
                ("find", "files_search", {"query": "MILESTONE"}),
                ("approved-edit", "files_replace", {"path": PUBLIC, "old": VISIBLE, "new": "APPROVED_MILESTONE"}),
                ("denied-edit", "files_replace", {"path": "locked.md", "old": "Locked", "new": "Changed"}),
                ("no-edit-preview", "files_replace", {"path": "review.md", "old": REVIEW, "new": "Changed"}),
            ), "tool_calls")
        elif last["content"] == QUEUED:
            self.chat_choice(file_group(
                ("first", "files_read", {"path": "first.md"}),
                ("second", "files_read", {"path": "second.md"}),
                ("safe", "files_read", {"path": "safe.md"}),
            ), "tool_calls")
        elif last["content"] == DELEGATE:
            self.chat_choice(tool_call("delegate", "agents_delegate", {"profile": "checker", "task": QUEUED}),
                             "tool_calls")
        elif last["content"] == "Inspect the projection of a sandboxed process.":
            self.chat_choice(tool_call("snapshot", "process_run", {"argv": ["find", ".", "-type", "f", "-print"]}),
                             "tool_calls")
        else:
            self.chat_choice({"content": DONE})


def put(workspace, path, body):
    destination = workspace / path
    destination.parent.mkdir(parents=True, exist_ok=True)
    destination.write_text(body + "\n")


def receipts(journey, session):
    return {event["result"]["call_id"]: event["result"] for event in journey.events(session)
            if event["event"] == "tool_finished"}


def path_policy_terminal(root):
    cases = [
        {"pattern": "./notes/**", "read": "deny"},
        {"pattern": "notes/public/**", "read": "allow", "edit": "ask"},
        {"pattern": "review.md", "read": "ask"},
        {"pattern": "locked.md", "edit": "deny"},
        {"pattern": "private-guide.md", "read": "deny"},
        {"pattern": ".alsvith/skills/hidden/**", "read": "deny"},
    ]
    app = root / "stdio-started"
    command = root / "mcp-marker.py"
    command.write_text(f"from pathlib import Path\nPath({str(app)!r}).touch()\n")

    def configure(settings):
        settings["profiles"]["general"]["policy"] = "scoped"
        settings["policies"] = {"scoped": {
            "workspace_edit": "allow", "process": "allow", "integration": "allow", "workspace_paths": cases,
        }}
        settings["workspace"] = {
            "exclude": ["archive"], "instructions": ["guide.md", "private-guide.md", "review.md"],
        }
        settings["mcp"] = {"marker": {"command": ["/usr/bin/python3", str(command)]}}

    PolicyProvider.requests.clear()
    with provider(PolicyProvider) as server:
        journey = Journey(root, "path-policy", server.server_port, configure)
        try:
            for path, body in [
                (PUBLIC, VISIBLE), (PRIVATE, HIDDEN), ("review.md", REVIEW), ("archive/draft.md", HIDDEN),
                ("guide.md", GUIDANCE), ("private-guide.md", HIDDEN), ("locked.md", "Locked"),
                (".alsvith/skills/visible/SKILL.md", "---\nname: visible\ndescription: Visible skill\n---\nUseful plan."),
                (".alsvith/skills/hidden/SKILL.md", f"---\nname: hidden\ndescription: Hidden skill\n---\n{HIDDEN}"),
            ]:
                put(journey.workspace, path, body)

            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, PROBE)
                wait_for(terminal, "Review pending | files_read")
                wait_for(terminal, "review.md")
                first = json.dumps(PolicyProvider.requests[0], ensure_ascii=False)
                assert GUIDANCE in first and HIDDEN not in first and REVIEW not in first
                assert not app.exists()
                terminal.sendcontrol("y")
                wait_for(terminal, "Review pending | files_replace")
                assert (journey.workspace / PUBLIC).read_text() == VISIBLE + "\n"
                terminal.sendcontrol("y")
                wait_for(terminal, DONE)
                wait_for(terminal, "Ready")
                session = journey.cli("sessions", "list").stdout.split()[0]
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0

            result = receipts(journey, session)
            assert VISIBLE in result["visible"]["content"] and GUIDANCE in result["guide"]["content"]
            assert REVIEW in result["ask"]["content"] and result["ask"]["status"] == "completed"
            assert result["hidden"]["status"] == "denied" and result["excluded"]["status"] != "completed"
            assert result["approved-edit"]["status"] == "completed"
            assert result["denied-edit"]["status"] == result["no-edit-preview"]["status"] == "denied"
            assert (journey.workspace / PUBLIC).read_text() == "APPROVED_MILESTONE\n"
            assert (journey.workspace / "locked.md").read_text() == "Locked\n"
            assert (journey.workspace / "review.md").read_text() == REVIEW + "\n"
            for id in ("list", "find"):
                content = result[id]["content"]
                assert PUBLIC in content
                assert not any(token in content for token in [PRIVATE, "review.md", "archive/draft.md", HIDDEN, REVIEW])

            shown = json.loads(journey.cli("tools", "path", "./review.md", "--json").stdout)
            assert shown["read"] == "ask" and shown["edit"] == "deny" and shown["attachment"] and not shown["automatic_read"]
            excluded = json.loads(journey.cli("tools", "path", "archive//./draft.md", "--json").stdout)
            assert excluded["read"] == "deny" and not excluded["attachment"] and "blocked" in excluded

            old_requests = len(PolicyProvider.requests)
            denied = journey.cli("run", "--attach", PRIVATE, "Read a hidden attachment.", check=False)
            assert denied.returncode != 0 and len(PolicyProvider.requests) == old_requests
            journey.cli("run", "--attach", "review.md", "Use this exact operator-selected attachment.")
            assert REVIEW in PolicyProvider.requests[-1]["messages"][-1]["content"]

            skills = json.loads(journey.cli("skills", "list", "--json").stdout)
            assert "visible" in [skill["name"] for skill in skills]
            assert "hidden" not in [skill["name"] for skill in skills]
            hidden_skill = journey.cli("skills", "show", ".alsvith/skills/hidden", check=False)
            assert hidden_skill.returncode != 0 and HIDDEN not in hidden_skill.stdout
            mcp = journey.cli("mcp", "list").stdout
            assert "Stdio withheld by workspace path policy" in mcp and not app.exists()

            exposed = json.loads(journey.cli("tools", "list", "--json").stdout)
            if any(tool["name"] == "process_run" for tool in exposed):
                process = str(uuid.uuid4())
                journey.cli("run", "--request-id", process, "Inspect the projection of a sandboxed process.")
                copy = receipts(journey, process)["snapshot"]
                assert copy["status"] == "completed" and PUBLIC in copy["content"]
                assert not any(path in copy["content"] for path in [PRIVATE, "review.md", "archive/draft.md", "private-guide.md"])
                print("Sandbox projection contained only automatically readable workspace files")
        finally:
            server.shutdown()
    print("Path rules governed exact reviews, reads, edits, directory exclusions, scans, attachments, skills, guidance and stdio")


def path_policy_queue(root):
    def configure(settings):
        settings["profiles"]["general"]["policy"] = "scoped"
        settings["policies"] = {"scoped": {"workspace_paths": [{"pattern": "first.md", "read": "deny"}]}}
        settings["workspace"] = {"instructions": ["first.md", "second.md"]}

    PolicyProvider.requests.clear()
    with provider(PolicyProvider) as server:
        journey = Journey(root, "queued-path-policy", server.server_port, configure)
        try:
            put(journey.workspace, "first.md", "FIRST_PRIVATE_GUIDE")
            put(journey.workspace, "second.md", "SECOND_PRIVATE_GUIDE")
            put(journey.workspace, "safe.md", "SAFE_NOTE")
            scheduled = str(uuid.uuid4())
            journey.cli("run", "--request-id", scheduled, "--enqueue", QUEUED)
            admitted = json.loads(journey.cli("queue", "policy", scheduled, "--json").stdout)
            assert admitted["workspace_paths"] == [{"pattern": "first.md", "read": "deny"}]
            cfg = Path(journey.arguments[1])
            cfg.write_text(cfg.read_text().replace('"first.md", ["read"]', '"second.md", ["read"]'))
            assert json.loads(journey.cli("tools", "path", "first.md", "--json").stdout)["read"] == "allow"
            assert json.loads(journey.cli("tools", "path", "second.md", "--json").stdout)["read"] == "deny"
            journey.cli("queue", "run", scheduled, "--json")
            result = receipts(journey, scheduled)
            assert result["first"]["status"] == result["second"]["status"] == "denied"
            assert "SAFE_NOTE" in result["safe"]["content"]
            sent = json.dumps(PolicyProvider.requests, ensure_ascii=False)
            assert "FIRST_PRIVATE_GUIDE" not in sent and "SECOND_PRIVATE_GUIDE" not in sent

            source = ".alsvith/skills/checklist/SKILL.md"
            put(journey.workspace, source, "---\nname: checklist\ndescription: A checklist\n---\nQUEUED_SKILL_CONTENT")
            skill = str(uuid.uuid4())
            journey.cli("skills", "run", "checklist", "Apply this checklist", "--request-id", skill, "--enqueue")
            cfg.write_text(cfg.read_text().replace('"second.md", ["read"]', f'"{source}", ["read"]'))
            seen = len(PolicyProvider.requests)
            withheld = journey.cli("queue", "run", skill, "--json", check=False)
            assert withheld.returncode != 0 and len(PolicyProvider.requests) == seen
            assert "unavailable for automatic reading" in withheld.stdout + withheld.stderr
        finally:
            server.shutdown()
    print("A worker intersected admitted and active path permissions before sending tools, guidance or a queued skill")


def path_policy_child(root):
    def configure(settings):
        settings["agents"]["general"]["delegation"] = {
            "profiles": ["checker"], "max_children": 1,
            "child_budget": {"steps": 3, "tool_calls": 3, "wall_seconds": 30, "output_tokens": 256},
        }
        settings["profiles"]["general"]["policy"] = "parent"
        settings["agents"]["checker"] = {"instructions": "Check the permitted notes."}
        settings["profiles"]["checker"] = {"agent": "checker", "provider": "local", "policy": "child"}
        settings["policies"] = {
            "parent": {"workspace_paths": [{"pattern": "first.md", "read": "deny"}]},
            "child": {"workspace_paths": [
                {"pattern": "first.md", "read": "allow"},
                {"pattern": "second.md", "read": "deny"},
            ]},
        }

    with provider(PolicyProvider) as server:
        journey = Journey(root, "child-path-policy", server.server_port, configure)
        try:
            put(journey.workspace, "first.md", "PARENT_PRIVATE_NOTE")
            put(journey.workspace, "second.md", "CHILD_PRIVATE_NOTE")
            put(journey.workspace, "safe.md", "SAFE_CHILD_NOTE")
            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, DELEGATE)
                wait_for(terminal, "Review pending | agents_delegate")
                parent = journey.cli("sessions", "list").stdout.split()[0]
                terminal.sendcontrol("y")
                wait_for(terminal, DONE)
                wait_for(terminal, "Ready")
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0
            child, = json.loads(journey.cli("agents", "list", parent, "--json").stdout)
            result = receipts(journey, child["session_id"])
            assert result["first"]["status"] == result["second"]["status"] == "denied"
            assert "SAFE_CHILD_NOTE" in result["safe"]["content"]
        finally:
            server.shutdown()
    print("A reviewed child retained the parent's deny, added its own deny and read the permitted note")


def path_policy_recovery(root):
    entered = threading.Event()
    release = threading.Event()

    class Interrupted(PolicyProvider):
        requests = []

        def send_chat_reply(self, request):
            if request["messages"][-1]["role"] == "tool" and not entered.is_set():
                entered.set()
                release.wait(timeout=16)
                return
            super().send_chat_reply(request)

    def configure(settings):
        settings["profiles"]["general"]["policy"] = "scoped"
        settings["policies"] = {"scoped": {"workspace_paths": [{"pattern": "first.md", "read": "allow"}]}}

    with provider(Interrupted) as server:
        journey = Journey(root, "recovered-path-policy", server.server_port, configure)
        request = str(uuid.uuid4())
        try:
            put(journey.workspace, "first.md", "ORIGINAL_NOTE")
            put(journey.workspace, "second.md", "SECOND_NOTE")
            put(journey.workspace, "safe.md", "SAFE_NOTE")
            with journey.tty("run", "--request-id", request, "--json", QUEUED) as owner:
                assert entered.wait(timeout=8)
                kill_owner(owner)
            assert journey.receipt(request)["status"] == "interrupted"
            cfg = Path(journey.arguments[1])
            original = cfg.read_text()
            cfg.write_text(original.replace('"first.md", ["read"] = "allow"', '"first.md", ["read"] = "deny"'))
            seen = len(Interrupted.requests)
            denied = journey.cli("queue", "recover", request, "--json", check=False)
            assert denied.returncode != 0 and "execution settings changed" in denied.stdout + denied.stderr
            assert len(Interrupted.requests) == seen
            cfg.write_text(original)
            journey.cli("queue", "recover", request, "--json")
            assert journey.receipt(request)["status"] == "completed"
            assert len(Interrupted.requests) == seen + 1
        finally:
            release.set()
            server.shutdown()
    print("Recovery stopped before replaying a read when the effective path policy changed")
