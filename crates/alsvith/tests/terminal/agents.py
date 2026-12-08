import json
import os
import subprocess

import pexpect

from .background import wait_for_value
from .fixture import BINARY, Display, Fixture, local_settings, turn, wait_for, write_config


def reviewed_delegation(root, port):
    folder = root / "child-delegation"
    folder.mkdir()
    config = folder / "config.lua"
    settings = local_settings(port, tool_mode="compatible")
    settings["profiles"]["general"]["tools"] = {
        "default": "off", "include": ["files_read", "files_edit", "agents_delegate"],
    }
    settings["agents"]["general"].update({
        "budgets": {"steps": 9, "tool_calls": 8, "output_tokens": 1024},
        "delegation": {
            "profiles": ["reviewer"],
            "max_children": 1,
            "child_budget": {"steps": 3, "tool_calls": 2, "wall_seconds": 30, "output_tokens": 256},
        },
    })
    settings["policies"] = {"review-reads": {"workspace_read": "ask"}}
    settings["agents"]["reviewer"] = {
        "instructions": "Check agenda facts independently.",
        "budgets": {"output_tokens": 512},
    }
    settings["profiles"]["reviewer"] = {
        "agent": "reviewer",
        "tools": {"default": "off", "include": ["files_read", "files_edit"]},
        "policy": "review-reads",
    }
    write_config(config, settings)
    workspace = folder / "workspace"
    workspace.mkdir()
    (workspace / "agenda.md").write_text("Planning meeting on Tuesday.\n")
    arguments = ["--config", str(config), "--data-dir", str(folder / "data"),
                 "--workspace", str(workspace)]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    def cli(*args):
        return subprocess.check_output([BINARY, *arguments, *args], env=env, text=True,
                                       stderr=subprocess.PIPE, timeout=8)

    def children(parent):
        return json.loads(cli("agents", "list", parent, "--json"))

    def journal(session):
        return [json.loads(line) for line in cli("sessions", "export", session, "--include-content").splitlines()]

    info = json.loads(cli("tools", "show", "agents_delegate", "--json"))
    assert info["effect"] == "agent_delegation" and info["review_required"]
    before = len(Fixture.requests)
    with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                       dimensions=(32, 112), env=env) as terminal:
        terminal.logfile_read = Display(112, 32)
        wait_for(terminal, "Ask a question")
        turn(terminal, "Delegate the agenda check.")
        wait_for(terminal, "Review pending | agents_delegate")
        parent = cli("sessions", "list").split()[0]
        assert not children(parent)
        assert len(Fixture.requests) == before + 1
        terminal.sendcontrol("y")
        info, = wait_for_value(lambda: children(parent))
        child = info["session_id"]
        assert info["profile"] == "reviewer"
        read_review, = wait_for_value(lambda: json.loads(cli("review", "list", child, "--json")))
        assert read_review["request_id"] == info["initial_request"]
        assert read_review["review"]["tool"] == "files_read"
        assert read_review["review"]["plan"]["target"] == "agenda.md"
        assert len(Fixture.requests) == before + 2
        cli("review", "approve", read_review["review"]["id"])
        wait_for(terminal, "Child summary verified.")
        wait_for(terminal, "Ready")
        records = [entry["result"] for entry in journal(parent) if entry["event"] == "tool_finished"]
        assert records[0]["call_id"] == "delegate_check"
        assert records[0]["status"] == "completed"
        assert records[0]["source"] == f"session {child}"
        assert records[0]["content"] == "The agenda confirms Tuesday."
        answer = json.loads(cli("agents", "result", parent, child, "--json"))
        assert answer["request_id"] == info["initial_request"]
        assert answer["text"] == records[0]["content"]
        assert records[1]["call_id"] == "second_delegate" and records[1]["status"] == "invalid"
        assert "child allotment" in records[1]["content"]
        child_input = Fixture.requests[before + 1]
        assert child_input["max_tokens"] == 256
        assert "Check agenda facts independently." in child_input["messages"][0]["content"]
        assert "Delegate the agenda check." not in json.dumps(child_input["messages"])
        assert [entry["function"]["name"] for entry in child_input["tools"]] == ["files_read"]
        assert any(entry["event"] == "tool_finished" for entry in journal(child))

        try:
            turn(terminal, "Delegate a delayed check.")
            wait_for(terminal, "Review pending | agents_delegate")
            terminal.sendcontrol("y")
            assert Fixture.child_started.wait(timeout=8)
            request = next(entry for entry in json.loads(cli("queue", "list", parent, "--json"))
                           if entry["status"] == "running")
            cli("queue", "cancel", request["request_id"])
            wait_for(terminal, "Cancelled")
            latest = children(parent)[0]
            receipt = json.loads(cli("queue", "show", latest["initial_request"], "--json"))
            assert receipt["status"] == "cancelled"
            assert json.loads(cli("sessions", "pending", parent, "--json")) == []
        finally:
            Fixture.stop_child_turn.set()
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    print("delegated task and child read waited for separate reviews, respected the allotment and inherited cancellation")
