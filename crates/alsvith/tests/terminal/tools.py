import json
import os
import subprocess

import pexpect

from .fixture import BINARY, Display, Fixture, local_settings, turn, wait_for, write_config


def parallel_reads_and_review(root, port):
    folder = root / "tool-order"
    folder.mkdir()
    config = folder / "config.lua"
    settings = local_settings(port, tool_mode="compatible")
    settings["profiles"]["general"]["tools"] = {
        "default": "off", "include": ["files_read", "files_replace"],
    }
    settings["agents"]["general"]["budgets"] = {"parallel_workspace_reads": 4}
    write_config(config, settings)
    workspace = folder / "workspace"
    workspace.mkdir()
    agenda = workspace / "agenda.md"
    agenda.write_text("Draft agenda\n")
    (workspace / "schedule.md").write_text("Tuesday at 10\n")
    arguments = ["--config", str(config), "--data-dir", str(folder / "data"),
                 "--workspace", str(workspace)]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    def cli(*args):
        return subprocess.check_output([BINARY, *arguments, *args], env=env, text=True)

    def journal(session):
        return [json.loads(line) for line in cli("sessions", "export", session, "--include-content").splitlines()]

    def results(records):
        return [record["result"] for record in records if record["event"] == "tool_finished"]

    with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                       dimensions=(30, 112), env=env) as terminal:
        terminal.logfile_read = Display(112, 30)
        wait_for(terminal, "Ask a question")
        turn(terminal, "Review the agenda and update its status.")
        wait_for(terminal, "Review pending | files_replace")
        assert agenda.read_text() == "Draft agenda\n"
        session = cli("sessions", "list").split()[0]
        before_review = journal(session)
        starts = [record for record in before_review if record["event"] == "tool_started"]
        assert [record["call_id"] for record in starts] == ["before", "schedule"]
        assert before_review.index(starts[-1]) < next(
            index for index, record in enumerate(before_review) if record["event"] == "tool_finished"
        )
        assert [record["call_id"] for record in results(before_review)] == ["before", "invalid", "schedule"]
        terminal.sendcontrol("y")
        wait_for(terminal, "The tool returned a result.")
        wait_for(terminal, "Ready")
        assert agenda.read_text() == "Ready agenda\n"
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0

    branch = cli("sessions", "branch", session).strip()
    observed = results(journal(branch))
    assert [result["call_id"] for result in observed] == ["before", "invalid", "schedule", "edit", "after"]
    assert observed[1]["status"] == "invalid"
    assert "Draft agenda" in observed[0]["content"]
    assert "Tuesday at 10" in observed[2]["content"]
    assert "Ready agenda" in observed[-1]["content"]
    cli("run", "--resume", branch, "Summarize the updated agenda.")
    assert [message["tool_call_id"] for message in Fixture.requests[-1]["messages"] if message["role"] == "tool"] == [
        "before", "invalid", "schedule", "edit", "after"
    ]
    print("parallel workspace reads kept receipt order around review and survived a session branch")


def default_policy_cycle(root, port):
    folder = root / "default-policy-cycle"
    folder.mkdir()
    config = folder / "config.lua"
    settings = local_settings(port, tool_mode="compatible")
    write_config(config, settings)
    workspace = folder / "workspace"
    workspace.mkdir()
    document = workspace / "fixture.md"
    document.write_text("Before review.\n")
    arguments = ["--config", str(config), "--data-dir", str(folder / "data"),
                 "--workspace", str(workspace)]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                       dimensions=(24, 132), env=env) as terminal:
        terminal.logfile_read = Display(132, 24)
        wait_for(terminal, "Ask for approval")
        turn(terminal, "/policy")
        wait_for(terminal, "Approval policies")
        names = ("Ask for approval", "Approve for me", "Full access", "Read only")
        positions = [terminal.logfile_read.text().index(name) for name in names]
        assert positions == sorted(positions)
        terminal.send("\x1b")
        wait_for(terminal, "Approval policies", present=False)
        for name in (*names[1:], names[0]):
            terminal.send("\t")
            wait_for(terminal, f"{name} |")
            assert f"Policy {name} loaded" not in terminal.logfile_read.text()
            if name == "Approve for me":
                turn(terminal, "Run the profile edit.")
                wait_for(terminal, "The profile edit returned a receipt.")
                wait_for(terminal, "Ready")
                assert document.read_text() == "Changed under review.\n"
            if name == "Read only":
                document.write_text("Before review.\n")
                before = len(Fixture.requests)
                turn(terminal, "Attempt the disabled edit.")
                wait_for(terminal, "The disabled edit returned a receipt.")
                wait_for(terminal, "Ready")
                names_sent = [item["function"]["name"] for item in Fixture.requests[before]["tools"]]
                assert "files_read" in names_sent and "files_replace" not in names_sent
                assert document.read_text() == "Before review.\n"

        settings["ui"] = {"keys": {"global": {"tab": "editor.complete_or_focus"}}}
        settings["policies"] = {"team": {"label": "Team policy", "workspace_edit": "allow"}}
        settings["defaults"] = {"policy": "team"}
        write_config(config, settings)
        turn(terminal, "/reload")
        wait_for(terminal, "Configuration reloaded")
        wait_for(terminal, "Team policy")
        terminal.send("/mo")
        wait_for(terminal, "Switch models or enter a model ID")
        terminal.send("\t")
        wait_for(terminal, "> /model ")
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    print("Tab cycled all shipped policies, enforced file access and accepted a Lua rebind")


def approval_profiles(root, port):
    folder = root / "approval-profiles"
    folder.mkdir()
    config = folder / "config.lua"
    settings = local_settings(port, tool_mode="compatible")
    settings["profiles"]["general"]["tools"] = {"default": "off", "include": ["files_replace"]}
    settings["policies"] = {"auto-edit": {"workspace_edit": "allow"}, "review": {}}
    settings["profiles"]["neutral"] = {"extends": "general"}
    settings["profiles"]["review-edit"] = {
        "extends": "general",
        "policy": "review",
    }
    write_config(config, settings)
    workspace = folder / "workspace"
    workspace.mkdir()
    document = workspace / "fixture.md"
    document.write_text("Before review.\n")
    arguments = ["--config", str(config), "--data-dir", str(folder / "data"),
                 "--workspace", str(workspace)]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    def cli(*args):
        return subprocess.check_output([BINARY, *arguments, *args], env=env, text=True, timeout=8)

    with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                       dimensions=(24, 104), env=env) as terminal:
        terminal.logfile_read = Display(104, 24)
        wait_for(terminal, "Ask a question")
        turn(terminal, "Review the fixture edit.")
        wait_for(terminal, "Review pending | files_replace")
        assert document.read_text() == "Before review.\n"
        terminal.sendcontrol("n")
        wait_for(terminal, "The tool returned a result.")
        wait_for(terminal, "Ready")
        reviewed = cli("sessions", "list").split()[0]
        existing_count = len(cli("sessions", "export", reviewed, "--include-content").splitlines())

        turn(terminal, "/policy")
        wait_for(terminal, "Approval policies")
        assert all(
            name not in terminal.logfile_read.text()
            for name in ("Approve for me", "Full access", "Read only")
        )
        turn(terminal, "auto-edit")
        wait_for(terminal, "auto-edit |")
        turn(terminal, "/profile neutral")
        turn(terminal, "")
        wait_for(terminal, "Profile neutral loaded")
        turn(terminal, "Run the profile edit.")
        wait_for(terminal, "The profile edit returned a receipt.")
        wait_for(terminal, "Ready")
        assert document.read_text() == "Changed under review.\n"
        edited = cli("sessions", "list").split()[0]
        assert reviewed == edited
        def journal():
            return [json.loads(line) for line in cli("sessions", "export", edited, "--include-content").splitlines()]

        events = journal()[existing_count:]
        assert not any(event["event"] == "approval_required" for event in events)
        intent, = [event for event in events if event["event"] == "tool_started"]
        receipt, = [event for event in events if event["event"] == "tool_finished"]
        assert intent["id"] == receipt["id"] and receipt["result"]["status"] == "completed"

        document.write_text("Before review.\n")
        for action, expected_status, exposure, contents, receipt_status in (
            ("disabled", "disabled in session", [], "Before review.\n", "denied"),
            ("restored", "allowed", ["files_replace"], "Changed under review.\n", "completed"),
        ):
            turn(terminal, "/tools")
            wait_for(terminal, "Space toggle")
            terminal.send("files_replace ")
            wait_for(terminal, expected_status)
            terminal.send("\x1b")
            wait_for(terminal, "Space toggle", present=False)
            if action == "disabled":
                turn(terminal, "/policy review")
                wait_for(terminal, "review |")
                turn(terminal, "/policy auto-edit")
                wait_for(terminal, "auto-edit |")
            before = len(Fixture.requests)
            turn(terminal, f"Attempt the {action} edit.")
            wait_for(terminal, f"The {action} edit returned a receipt.")
            wait_for(terminal, "Ready")
            assert [item["function"]["name"] for item in Fixture.requests[before].get("tools", [])] == exposure
            assert document.read_text() == contents
            result, = [event["result"] for event in journal() if event["event"] == "tool_finished"
                       and event["result"]["call_id"] == f"{action}_edit"]
            assert result["status"] == receipt_status
        turn(terminal, "/profile review-edit")
        turn(terminal, "")
        wait_for(terminal, "Profile review-edit loaded")
        document.write_text("Before review.\n")
        turn(terminal, "Review the fixture edit.")
        wait_for(terminal, "Review pending | files_replace")
        terminal.sendcontrol("n")
        wait_for(terminal, "Ready")
        assert cli("sessions", "list").split()[0] == edited
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    print("named approval policies and profile references changed review without losing the session or tool toggles")


def workspace_tool_access(root, port):
    folder = root / "workspace-tool-access"
    folder.mkdir()
    config = folder / "config.lua"
    settings = local_settings(port, tool_mode="compatible")
    settings["providers"]["local"]["base_url"] = "https://model.example.invalid/v1"
    write_config(config, settings)
    workspace = folder / "source files"
    workspace.mkdir()
    arguments = ["--config", str(config), "--data-dir", str(folder / "data"), "--no-workspace"]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                       dimensions=(24, 124), env=env) as terminal:
        terminal.logfile_read = Display(124, 24)
        wait_for(terminal, "Ask a question")
        turn(terminal, "/tools")
        wait_for(terminal, "Search:")
        turn(terminal, "files_replace")
        wait_for(terminal, "select a workspace folder")
        wait_for(terminal, "Input schema")
        terminal.send("\x1b")
        wait_for(terminal, "Ask a question")
        turn(terminal, f"/workspace {workspace}")
        wait_for(terminal, "Use folder with explicit attachments")
        wait_for(terminal, "Share with test-model")
        terminal.send("\r")
        wait_for(terminal, "Workspace sharing off")
        turn(terminal, "/tools")
        wait_for(terminal, "Search:")
        turn(terminal, "files_replace")
        wait_for(terminal, "enable workspace sharing for this provider")
        terminal.send("\x1b")
        wait_for(terminal, "Ask a question")
        turn(terminal, "/workspace")
        wait_for(terminal, "Share with test-model")
        terminal.send("\x1b[B\r")
        wait_for(terminal, "Workspace enabled")
        turn(terminal, "/tools")
        wait_for(terminal, "Search:")
        turn(terminal, "files_replace")
        wait_for(terminal, "review required")
        wait_for(terminal, "Input schema")
        terminal.send("\x1b")
        wait_for(terminal, "Ask a question")
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    print("terminal selected a workspace, explained withheld edits, then enabled tool access after explicit sharing")
