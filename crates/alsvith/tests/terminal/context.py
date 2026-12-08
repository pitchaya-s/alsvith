import json
import os
import subprocess

import pexpect

from .fixture import BINARY, Display, Fixture, local_settings, turn, wait_for, write_config


def provider_overflow(root, port):
    folder = root / "provider-overflow"
    folder.mkdir()
    config = folder / "config.lua"
    write_config(config, local_settings(port, tool_mode="compatible"))
    workspace = folder / "workspace"
    workspace.mkdir()
    worksheet = workspace / "worksheet.md"
    worksheet.write_text("Pending review\n")
    arguments = ["--config", str(config), "--data-dir", str(folder / "data"),
                 "--workspace", str(workspace)]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    def cli(*args, check=True):
        return subprocess.run([BINARY, *arguments, *args], env=env, text=True,
                              capture_output=True, check=check, timeout=10)

    initial = cli("run", "--json", "Plan the Nimbus reading group.")
    session = json.loads(initial.stdout.splitlines()[0])["session_id"]
    start = len(Fixture.requests)
    with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                       dimensions=(30, 112), env=env) as terminal:
        terminal.logfile_read = Display(112, 30)
        wait_for(terminal, "Ask a question")
        turn(terminal, f"/resume {session}")
        wait_for(terminal, "Resumed conversation")
        turn(terminal, "Apply the reviewed worksheet edit.")
        wait_for(terminal, "Review pending | files_replace")
        assert worksheet.read_text() == "Pending review\n"
        terminal.sendcontrol("y")
        wait_for(terminal, "Worksheet updated after context recovery.")
        wait_for(terminal, "Ready")
        assert worksheet.read_text() == "Reviewed\n"
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0

    proposed, rejected, summary, retried = Fixture.requests[start:]
    assert "Archived agenda detail." in json.dumps(proposed["messages"])
    assert "Archived agenda detail." in json.dumps(rejected["messages"])
    assert not summary.get("tools") and "Archived agenda detail." in summary["messages"][-1]["content"]
    assert "Mira leads Nimbus on Tuesday." in json.dumps(retried["messages"])
    assert "Archived agenda detail." not in json.dumps(retried["messages"])
    assert retried["messages"][-2:] == rejected["messages"][-2:]

    journal = [json.loads(line) for line in
               cli("sessions", "export", session, "--include-content").stdout.splitlines()]
    started, = [event for event in journal if event["event"] == "tool_started"]
    finished, = [event for event in journal if event["event"] == "tool_finished"]
    retry, = [event for event in journal if event["event"] == "context_overflow_retry"]
    checkpoint, = [event for event in journal if event["event"] == "context_checkpoint"]
    assert started["id"] == finished["id"] and finished["sequence"] < retry["sequence"]
    assert checkpoint["checkpoint"]["through_sequence"] < started["sequence"]
    assert retry["step"] == 2
    attempts = [entry["context"]["estimated_input_tokens"] for entry in journal
                if entry["event"] == "model_started" and entry["step"] == 2]
    assert len(attempts) == 2 and attempts[1] < attempts[0]
    assert "ALSVITH_OVERFLOW_FIXTURE_MARKER" not in json.dumps(journal)
    cli("sessions", "branch", session)

    before = len(Fixture.requests)
    too_large = cli("run", "--json", "Only this prompt exceeds the provider window.", check=False)
    assert too_large.returncode == 4
    assert "cannot be reduced further" in too_large.stdout
    assert "ALSVITH_OVERFLOW_FIXTURE_MARKER" not in too_large.stdout + too_large.stderr
    assert len(Fixture.requests) == before + 1
    print("provider overflow recovery compacted history, preserved the reviewed effect, and refused a futile retry")


def compaction_recovery(root, port):
    folder = root / "compaction"
    folder.mkdir()
    config = folder / "config.lua"
    write_config(config, local_settings(port, window=4096))
    arguments = ["--config", str(config), "--data-dir", str(folder / "data")]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"
    initial = subprocess.run(
        [str(BINARY), *arguments, "run", "--json", "Plan the Nimbus reading group."],
        env=env, check=True, capture_output=True,
    )
    session = json.loads(initial.stdout.splitlines()[0])["session_id"]
    start = len(Fixture.requests)

    def ask(question, answer, inspect_context=False):
        with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                           dimensions=(30, 112), env=env) as terminal:
            terminal.logfile_read = Display(112, 30)
            wait_for(terminal, "Ask a question")
            turn(terminal, f"/resume {session}")
            wait_for(terminal, "Resumed conversation")
            turn(terminal, question)
            wait_for(terminal, answer)
            wait_for(terminal, "Ready")
            if inspect_context:
                turn(terminal, "/context")
                wait_for(terminal, "Earlier context summarized through event")
                terminal.send("\x1b")
                wait_for(terminal, "Earlier context summarized through event", present=False)
            terminal.sendcontrol("d")
            terminal.expect(pexpect.EOF)
        assert terminal.exitstatus == 0

    ask("Who coordinates Nimbus?", "Mira is the coordinator.", inspect_context=True)
    ask("When is the Nimbus group meeting?", "The reading group meets Tuesday.")
    requests = Fixture.requests[start:]
    assert len(requests) == 3
    assert "Archived agenda detail." in requests[0]["messages"][-1]["content"]
    assert not requests[0].get("tools")
    for request in requests[1:]:
        messages = json.dumps(request["messages"])
        assert "Mira leads Nimbus on Tuesday." in messages
        assert "Archived agenda detail." not in messages
    print("terminal inspected a checkpoint and reused it after restarting")


def manual_compaction(root, port):
    folder = root / "manual-compaction"
    folder.mkdir()
    config = folder / "config.lua"
    settings = local_settings(port)
    settings["agents"]["general"]["context"] = {"compaction": {"keep_recent_turns": 1}}
    write_config(config, settings)
    arguments = ["--config", str(config), "--data-dir", str(folder / "data")]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    def cli(*args, check=True):
        return subprocess.run([BINARY, *arguments, *args], env=env, text=True,
                              capture_output=True, check=check, timeout=10)

    initial = cli("run", "--json", "Plan the Nimbus reading group.")
    session = json.loads(initial.stdout.splitlines()[0])["session_id"]
    retained = "Keep this recent decision in full."
    cli("run", "--resume", session, retained)

    def events(kind):
        exported = cli("sessions", "export", session, "--include-content").stdout
        return [event for line in exported.splitlines() if (event := json.loads(line))["event"] == kind]

    assert not events("context_checkpoint")
    start = len(Fixture.requests)
    with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                       dimensions=(30, 112), env=env) as terminal:
        terminal.logfile_read = Display(112, 30)
        wait_for(terminal, "Ask a question")
        turn(terminal, f"/resume {session}")
        wait_for(terminal, "Resumed conversation")
        turn(terminal, "/compact")
        wait_for(terminal, "Context compacted through event")
        checkpoint, = events("context_checkpoint")
        first, recent = events("user_message")
        assert checkpoint["checkpoint"]["first_sequence"] == first["sequence"]
        assert checkpoint["checkpoint"]["through_sequence"] < recent["sequence"]
        assert len(Fixture.requests) == start + 1
        summary = Fixture.requests[start]
        assert not summary.get("tools")
        assert "Archived agenda detail." in summary["messages"][-1]["content"]
        assert retained not in summary["messages"][-1]["content"]
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0

    assert "No earlier turns" in cli("compact", session).stdout
    cli("run", "--resume", session, "When is the Nimbus group meeting?")
    used = json.dumps(Fixture.requests[-1]["messages"])
    assert "Mira leads Nimbus on Tuesday." in used and retained in used
    assert "Archived agenda detail." not in used
    assert len(events("user_message")) == 3
    Fixture.reject_compaction.set()
    try:
        failed = cli("compact", session, check=False)
        assert failed.returncode != 0 and "context compaction failed" in failed.stderr
        assert events("context_checkpoint") == [checkpoint]
    finally:
        Fixture.reject_compaction.clear()

    Fixture.pause_compaction.set()
    try:
        with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                           dimensions=(30, 112), env=env) as terminal:
            terminal.logfile_read = Display(112, 30)
            wait_for(terminal, "Ask a question")
            turn(terminal, f"/resume {session}")
            wait_for(terminal, "Resumed conversation")
            turn(terminal, "/compact")
            wait_for(terminal, "Summarizing earlier context")
            assert Fixture.compaction_started.wait(5)
            busy = cli("compact", session, check=False)
            assert busy.returncode != 0 and "already active" in busy.stderr
            terminal.sendcontrol("c")
            wait_for(terminal, "Context compaction cancelled")
            terminal.sendcontrol("d")
            terminal.expect(pexpect.EOF)
        assert terminal.exitstatus == 0
        assert len(events("context_compaction_failed")) == 2
        assert events("context_checkpoint") == [checkpoint]
    finally:
        Fixture.release_compaction.set()
        Fixture.pause_compaction.clear()
    print("manual compaction retained recent turns, reused the checkpoint and survived failure and cancellation")
