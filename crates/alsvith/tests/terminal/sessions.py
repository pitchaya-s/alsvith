import json
import os
import signal
import sqlite3
import subprocess
import time
import uuid

import pexpect

from .fixture import BINARY, Display, Fixture, local_settings, turn, wait_for, write_config


def session_search(root, port):
    folder = root / "session-search"
    folder.mkdir()
    config = folder / "config.lua"
    settings = local_settings(port, window=16384)
    settings["ui"] = {"keys": {"global": {"ctrl+g": "sessions.open"}}}
    write_config(config, settings)
    data = folder / "data"
    arguments = ["--config", str(config), "--data-dir", str(data)]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"
    initial = subprocess.run(
        [str(BINARY), *arguments, "run", "--json", "Archive planning discussion."],
        env=env, check=True, capture_output=True,
    )
    session = json.loads(initial.stdout.splitlines()[0])["session_id"]
    effect = str(uuid.uuid4())
    with sqlite3.connect(data / "sessions.sqlite3") as database:
        scope, model = database.execute("SELECT scope, model FROM sessions").fetchone()
        database.executemany(
            "INSERT INTO sessions (id, scope, model, updated_at) VALUES (?, ?, ?, '2038-01-01')",
            [(str(uuid.uuid4()), scope, model) for _ in range(150)],
        )
        database.execute(
            "INSERT INTO pending_effects (session_id, id, description) VALUES (?, ?, ?)",
            (session, effect, "files_edit · planning.md"),
        )

    with pexpect.spawn(str(BINARY), [*arguments, "--model", "other-model"],
                       encoding="utf-8", timeout=12,
                       dimensions=(24, 62), env=env) as terminal:
        terminal.logfile_read = Display(62, 24)
        wait_for(terminal, "Ask a question")
        turn(terminal, "/sessions")
        wait_for(terminal, "Search:")
        terminal.send("garbled")
        terminal.send("\x7f" * len("garbled"))
        terminal.send("budget quarterly")
        wait_for(terminal, "Archive planning discussion.")
        wait_for(terminal, "The quarterly budget is approved.")
        terminal.send("\r")
        wait_for(terminal, "Browse only")
        wait_for(terminal, "/context recovery")
        requests_before_recovery = len(Fixture.requests)
        turn(terminal, "Draft for the saved scope")
        wait_for(terminal, "> Draft for the saved scope")
        assert len(Fixture.requests) == requests_before_recovery
        terminal.send("\x7f" * len("Draft for the saved scope"))
        turn(terminal, "/model test-model")
        wait_for(terminal, "Ask a question")
        turn(terminal, f"/resume {session}")
        wait_for(terminal, "Effect pending")
        turn(terminal, "What budget did we discuss?")
        wait_for(terminal, "> What budget did we discuss?")
        assert len(Fixture.requests) == requests_before_recovery
        subprocess.run(
            [str(BINARY), *arguments, "sessions", "acknowledge", session, effect],
            env=env, check=True, capture_output=True,
        )
        terminal.sendcontrol("g")
        wait_for(terminal, "Sessions")
        terminal.send("budget quarterly")
        wait_for(terminal, "Archive planning discussion.")
        wait_for(terminal, "The quarterly budget is approved.")
        terminal.send("\r")
        wait_for(terminal, "Resumed conversation")
        wait_for(terminal, "> What budget did we discuss?")
        terminal.send("\r")
        wait_for(terminal, "Fixture response.")
        assert Fixture.requests[-1]["model"] == "test-model"
        assert any(
            message["content"] == "The quarterly budget is approved."
            for message in Fixture.requests[-1]["messages"]
        )
        time.sleep(0.2)
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    print("session search reopened an older conversation after scope and effect recovery")


def durable_followup(root, port):
    folder = root / "durable-followup"
    folder.mkdir()
    config = folder / "config.lua"
    write_config(config, local_settings(port))
    data = folder / "data"
    arguments = ["--config", str(config), "--data-dir", str(data)]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"
    previous = len(Fixture.requests)
    with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                       dimensions=(29, 100), env=env) as terminal:
        terminal.logfile_read = Display(100, 29)
        wait_for(terminal, "Ask a question")
        turn(terminal, "Prepare a long running report.")
        wait_for(terminal, "Waiting for model")
        turn(terminal, "Save the findings for tomorrow.")
        wait_for(terminal, "1 queued")
        turn(terminal, "Withdraw this draft.")
        wait_for(terminal, "2 queued")
        turn(terminal, "/queue")
        wait_for(terminal, "Session queue")
        wait_for(terminal, "Save the findings for tomorrow.")
        terminal.send("Withdraw this draft")
        wait_for(terminal, "Search: Withdraw this draft")
        terminal.sendcontrol("x")
        wait_for(terminal, "cancelled")
        with sqlite3.connect(data / "sessions.sqlite3") as database:
            session, = database.execute("SELECT id FROM sessions").fetchone()
            interrupted, = database.execute(
                "SELECT request_id FROM turn_queue WHERE session_id = ? AND status = 'running'",
                [session],
            ).fetchone()
        assert len(Fixture.requests) == previous + 1
        terminal.kill(signal.SIGKILL)
        terminal.expect(pexpect.EOF)
    Fixture.stop_long_turn.set()

    with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                       dimensions=(29, 100), env=env) as terminal:
        terminal.logfile_read = Display(100, 29)
        wait_for(terminal, "Ask a question")
        turn(terminal, f"/resume {session}")
        wait_for(terminal, "Resumed conversation")
        wait_for(terminal, "1 queued")
        assert len(Fixture.requests) == previous + 1
        turn(terminal, "/queue")
        wait_for(terminal, "Run queued requests")
        wait_for(terminal, "interrupted")
        terminal.send("\r")
        wait_for(terminal, "Findings saved for tomorrow.")
        wait_for(terminal, "Ready")
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    assert len(Fixture.requests) == previous + 2
    assert Fixture.requests[-1]["messages"][-1]["content"] == "Save the findings for tomorrow."
    assert "Withdraw this draft." not in json.dumps(Fixture.requests[-1])
    stale = subprocess.run(
        [BINARY, *arguments, "queue", "recover", interrupted, "--json"],
        env=env, capture_output=True, text=True, timeout=8,
    )
    assert stale.returncode != 0 and "session journal advanced" in stale.stderr
    assert len(Fixture.requests) == previous + 2
    print("queued follow-up survived a killed terminal and resumed only on request")


def long_history_search(root, port):
    folder = root / "long-history"
    folder.mkdir()
    config = folder / "config.lua"
    write_config(config, local_settings(port))
    data = folder / "data"
    arguments = ["--config", str(config), "--data-dir", str(data)]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"
    initial = subprocess.run(
        [str(BINARY), *arguments, "run", "--json", "Start the archive planning discussion."],
        env=env, check=True, capture_output=True,
    )
    session = json.loads(initial.stdout.splitlines()[0])["session_id"]
    with sqlite3.connect(data / "sessions.sqlite3") as database:
        baseline, = database.execute("SELECT max(seq) FROM events").fetchone()
        sequence = baseline
        paragraph = "\n\nA project delivery checklist keeps milestones and dependencies visible."
        for number in range(1, 181):
            prompt = f"Review delivery plan {number}."
            reply = f"Delivery plan {number}." + paragraph * 400 + f"\n\nEnd of plan {number}."
            run = {"session_id": session, "run_id": str(uuid.uuid4())}
            for body in [
                {"event": "run_started", "model": "test-model"},
                {"event": "user_message", "text": prompt},
                {"event": "model_finished", "response": {"text": reply, "calls": []}},
                {"event": "run_finished", "outcome": "completed", "detail": None},
            ]:
                sequence += 1
                event = json.dumps({**run, **body, "sequence": sequence})
                database.execute("INSERT INTO events VALUES (?, ?, ?)", (session, sequence, event))
        database.execute("""
            INSERT INTO session_search (session_id, sequence, text)
            SELECT session_id, seq,
                   coalesce(json_extract(body, '$.text'), json_extract(body, '$.response.text'))
            FROM events WHERE seq > ? AND json_extract(body, '$.event') IN ('user_message', 'model_finished')
        """, (baseline,))
        size, = database.execute("SELECT sum(length(body)) FROM events").fetchone()
        assert size > 4 * 1024 * 1024

    count = len(Fixture.requests)
    with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                       dimensions=(28, 96), env=env) as terminal:
        terminal.logfile_read = Display(96, 28)
        wait_for(terminal, "Ask a question")
        turn(terminal, "/sessions")
        wait_for(terminal, "Sessions")
        terminal.send("Aurora")
        wait_for(terminal, "Search: Aurora")
        wait_for(terminal, "The Aurora archive pin is 418.")
        terminal.send("\r")
        wait_for(terminal, "Resumed conversation")
        wait_for(terminal, "The Aurora archive pin is 418.")
        wait_for(terminal, "newer messages")

        terminal.send("\x1b[5;3~")
        wait_for(terminal, "Start of conversation")
        terminal.send("\x1b[6;3~")
        wait_for(terminal, "Reading saved messages")
        wait_for(terminal, "The Aurora archive pin is 418.", present=False)
        terminal.send("\x1b[1;5F")
        wait_for(terminal, "Latest messages")
        wait_for(terminal, "End of plan 180.")
        assert len(Fixture.requests) == count
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    with sqlite3.connect(data / "sessions.sqlite3") as database:
        status, = database.execute("SELECT status FROM turn_queue WHERE request_id = ?", (session,)).fetchone()
        assert status == "completed"
    print(f"search opened its archived event in a {sequence}-event, {size}-byte journal")
