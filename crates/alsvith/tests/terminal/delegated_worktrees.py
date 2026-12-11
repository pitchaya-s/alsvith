import json
from pathlib import Path
import subprocess
from threading import Event
from uuid import uuid4

import pexpect

from .background import wait_for_value
from .changes import git
from .fixture import Fixture, tool_call
from .recovery import Journey, kill_owner, provider
from .sibling_agents import children, configure_delegation, receipts


PARENT = "Delegate the two isolated drafts."
TASKS = ["Update the first draft.", "Update the second draft.", "Decline this draft."]
EDITS = dict(zip(TASKS, ["First draft updated.", "Second draft updated.", "Declined."]))


class IsolatedProvider(Fixture):
    requests = []

    def send_chat_reply(self, request):
        last = request["messages"][-1]
        if last["role"] == "user" and last["content"] == PARENT:
            calls = []
            for index, task in enumerate(TASKS):
                call, = tool_call(f"draft-{index}", "agents_delegate", {
                    "profile": "reviewer", "task": task,
                })["tool_calls"]
                call["index"] = index
                calls.append(call)
            return self.chat_choice({"tool_calls": calls}, "tool_calls")
        if last["role"] == "user" and last["content"] in EDITS:
            names = {tool["function"]["name"] for tool in request["tools"]}
            assert names == {"files_read", "files_replace"}, names
            return self.chat_choice(tool_call("draft-edit", "files_replace", {
                "path": "fixture.md", "old": "Before review.", "new": EDITS[last["content"]],
            }), "tool_calls")
        if last["role"] == "user" and last["content"].startswith("Inspect the saved checkout."):
            assert EDITS[TASKS[0]] in last["content"], last
            return self.chat_choice(tool_call("private-read", "files_read", {
                "path": "private.md",
            }), "tool_calls")
        return self.chat_choice({"content": "Draft task settled."})


def configure(settings):
    configure_delegation(settings, 3, 2)
    settings["agents"]["general"]["delegation"].update({
        "isolation": "worktree",
        "child_budget": {"steps": 3, "tool_calls": 2, "output_tokens": 128},
    })
    settings["profiles"]["general"].update({
        "policy": "parent",
        "tools": {"default": "off", "include": ["agents_delegate", "files_read", "files_replace"]},
    })
    settings["profiles"]["reviewer"]["policy"] = "child"
    settings["policies"] = {
        "parent": {"workspace_edit": "ask", "workspace_paths": [
            {"pattern": "private.md", "read": "deny", "edit": "deny"},
        ]},
        "child": {"workspace_edit": "allow", "process": "allow", "integration": "allow"},
    }


def setup(root, name, server):
    journey = Journey(root, name, server.server_port, configure)
    git(journey.workspace, "init", "-q")
    (journey.workspace / "private.md").write_text("FIXTURE_PRIVATE_DRAFT_NOTE\n")
    git(journey.workspace, "add", "fixture.md", "private.md")
    git(journey.workspace, "-c", "commit.gpgsign=false", "commit", "-qm", "Start")
    journey.file.write_text("Uncommitted parent draft.\n")
    return journey


def pending(journey, session, tool, call=None):
    def matching():
        result = journey.cli("review", "list", session, "--json", check=False)
        if result.returncode and "does not exist" in result.stderr:
            return []
        assert result.returncode == 0, result.stderr
        return [
            item["review"] for item in json.loads(result.stdout)
            if item["approved"] is None and item["review"]["tool"] == tool
            and (call is None or item["review"]["call_id"] == call)
        ]

    review, = wait_for_value(matching)
    return review


def list_worktrees(journey):
    return json.loads(journey.cli("worktrees", "list", "--json").stdout)


def checkout_for(journey, parent, review):
    session = review["plan"]["target"]
    child, = wait_for_value(lambda: [
        entry for entry in children(journey, parent) if entry["session_id"] == session
    ])
    checkout = child["worktree"]
    assert all(checkout[key] in review["plan"]["preview"] for key in ("name", "path", "base_commit"))
    entry, = [item for item in list_worktrees(journey) if item["name"] == checkout["name"]]
    assert entry["head"] == checkout["base_commit"]
    assert entry["branch"] == f"alsvith/{checkout['name']}"
    return checkout


def writable_child_worktrees(root):
    with provider(IsolatedProvider) as server:
        journey = setup(root, "editable-child-worktrees", server)
        parent = str(uuid4())
        try:
            with journey.tty("run", "--request-id", parent, "--wait-for-review", "--json", PARENT) as owner:
                first = pending(journey, parent, "agents_delegate", "draft-0")
                assert not list_worktrees(journey)
                base = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=journey.workspace,
                                               text=True).strip()
                assert f"Starting commit {base}" in first["plan"]["preview"]
                git(journey.workspace, "-c", "commit.gpgsign=false", "commit", "--allow-empty", "-qm", "Advance")
                journey.cli("review", "approve", first["id"])
                second = pending(journey, parent, "agents_delegate", "draft-1")
                journey.cli("review", "approve", second["id"])

                first_checkout = checkout_for(journey, parent, first)
                second_checkout = checkout_for(journey, parent, second)
                assert first_checkout["base_commit"] == base
                assert first_checkout["path"] != second_checkout["path"]
                for index, (delegation, checkout) in enumerate(zip([first, second], [first_checkout, second_checkout])):
                    session = delegation["plan"]["target"]
                    review = pending(journey, session, "files_replace")
                    file = Path(checkout["path"]) / "fixture.md"
                    assert file.read_text() == "Before review.\n"
                    busy = journey.cli("worktrees", "remove", checkout["name"], check=False)
                    assert busy.returncode != 0 and "in use" in busy.stderr
                    journey.cli("review", "approve", review["id"])
                    wait_for_value(lambda: file.read_text() == EDITS[TASKS[index]] + "\n")

                third = pending(journey, parent, "agents_delegate", "draft-2")
                journey.cli("review", "decline", third["id"])
                owner.expect(pexpect.EOF)
            assert owner.exitstatus == 0, owner.before
            assert len(list_worktrees(journey)) == 2
            assert journey.file.read_text() == "Uncommitted parent draft.\n"
            first_child = first["plan"]["target"]
            answer = json.loads(journey.cli("agents", "result", parent, first_child, "--json").stdout)
            assert answer["worktree"] == first_checkout
            assert receipts(journey, parent)[0]["source"] == f"session {first_child} · worktree {first_checkout['name']}"

            # Widen the parent policy. The original child admission still withholds this path.
            config = Path(journey.arguments[1])
            config.write_text(config.read_text().replace('"deny"', '"allow"'))
            prompt = "Inspect the saved checkout."
            run = journey.cli("agents", "delegate", parent, "reviewer", prompt,
                              "--resume", first_child, "--attach", "fixture.md")
            assert "Draft task settled." in run.stdout
            denied = [item for item in receipts(journey, first_child) if item["call_id"] == "private-read"]
            assert len(denied) == 1 and denied[0]["status"] == "denied"
            assert "FIXTURE_PRIVATE_DRAFT_NOTE" not in json.dumps(IsolatedProvider.requests)

            manual = str(uuid4())
            direct = ("agents", "delegate", parent, "reviewer", "Start a manual child.", "--request-id", manual)
            created = journey.cli(*direct, check=False)
            assert created.returncode == 0, created.stderr
            count = len(IsolatedProvider.requests)
            retried = journey.cli(*direct, check=False)
            assert retried.returncode == 0, retried.stderr
            assert len(IsolatedProvider.requests) == count
            manual_child, = [child for child in children(journey, parent) if child["session_id"] == manual]
            checkout = manual_child["worktree"]
            assert len(list_worktrees(journey)) == 3
            journey.cli("worktrees", "remove", checkout["name"])
            removed = journey.cli("agents", "delegate", parent, "reviewer", "Continue the removed child.",
                                  "--resume", manual, check=False)
            assert removed.returncode != 0 and "worktree" in removed.stderr and "missing" in removed.stderr
            assert len(list_worktrees(journey)) == 2
        finally:
            server.shutdown()
    print("Reviewed siblings edited separate checkouts at pinned commits and resumed under their original grants")


def recover_child_worktree(root):
    interrupted, release = Event(), Event()
    prompt = "Start an isolated draft that will be interrupted."

    class InterruptedChild(IsolatedProvider):
        requests = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last["content"] == prompt:
                return self.chat_choice(tool_call("recover-draft", "agents_delegate", {
                    "profile": "reviewer", "task": TASKS[0],
                }), "tool_calls")
            if last.get("tool_call_id") == "draft-edit" and not interrupted.is_set():
                interrupted.set()
                release.wait(timeout=15)
                return
            super().send_chat_reply(request)

    with provider(InterruptedChild) as server:
        journey = setup(root, "recover-child-worktree", server)
        parent = str(uuid4())
        try:
            with journey.tty("run", prompt, "--request-id", parent, "--wait-for-review", "--json") as owner:
                delegation = pending(journey, parent, "agents_delegate", "recover-draft")
                journey.cli("review", "approve", delegation["id"])
                child = delegation["plan"]["target"]
                review = pending(journey, child, "files_replace")
                checkout = checkout_for(journey, parent, delegation)
                journey.cli("review", "approve", review["id"])
                assert interrupted.wait(timeout=8)
                kill_owner(owner)

            assert journey.receipt(child)["status"] == "interrupted"
            result = journey.cli("queue", "recover", child)
            assert "Draft task settled." in result.stdout
            assert journey.receipt(child)["status"] == "completed"
            journey.cli("queue", "recover", parent)
            delegated, = receipts(journey, parent)
            assert delegated["status"] == "completed"
            assert delegated["source"] == f"session {child} · worktree {checkout['name']}"
            outcome, = receipts(journey, child)
            assert outcome["status"] == "completed"
            assert (Path(checkout["path"]) / "fixture.md").read_text() == EDITS[TASKS[0]] + "\n"
            assert journey.file.read_text() == "Uncommitted parent draft.\n"
            assert len(list_worktrees(journey)) == 1
        finally:
            release.set()
            server.shutdown()
    print("Recovered an interrupted child in its saved checkout and joined its result back to the parent")
