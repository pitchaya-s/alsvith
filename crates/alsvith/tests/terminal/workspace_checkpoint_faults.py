import json
from pathlib import Path
import sqlite3
import subprocess

from .edit_restore_faults import assert_fault, inject
from .recovery import Journey


def checkpoint_faults(root):
    journey = Journey(root, "checkpoint-faults", 9)
    journey.file.unlink()
    first = journey.workspace / "first.md"
    second = journey.workspace / "second.md"
    first.write_text("Saved first.\n")
    second.write_text("Saved second.\n")
    database = Path(journey.arguments[3]) / "sessions.sqlite3"

    def run(*args):
        return json.loads(journey.cli("checkpoints", *args, "--json").stdout)

    target = run("save", "Before changing two files")["id"]
    first.write_text("Current first.\n")
    second.write_text("Current second.\n")
    restore = ("checkpoints", "restore", target)
    preview = run("restore", target, "--prune")
    approve = (*restore, "--prune", "--approve", preview["confirmation"])

    with sqlite3.connect(database) as db:
        db.execute("""CREATE TRIGGER fail_checkpoint_capture BEFORE INSERT ON workspace_checkpoints
            WHEN NEW.full_workspace = 0
            BEGIN SELECT RAISE(FAIL, 'fixture could not save pre-write versions'); END""")
    failed = journey.cli(*approve, check=False)
    assert failed.returncode != 0 and "could not save pre-write versions" in failed.stderr, failed
    assert first.read_text() == "Current first.\n" and second.read_text() == "Current second.\n"
    assert run("pending") is None and len(run("list")) == 1
    with sqlite3.connect(database) as db:
        db.execute("DROP TRIGGER fail_checkpoint_capture")

    trace, command = inject(journey, "checkpoint.trace", *approve)
    crash = subprocess.run(["strace", *command], env=journey.env,
                           text=True, capture_output=True, timeout=10)
    assert crash.returncode != 0
    assert_fault(trace)
    assert first.read_text() == "Saved first.\n" and second.read_text() == "Current second.\n"
    state = run("pending")
    assert state["prune"] and state["target"] == target and state["inverse"], state
    inverse = state["inverse"]
    pinned = journey.cli("checkpoints", "delete", inverse, "--yes", check=False)
    assert pinned.returncode != 0 and "belongs to a pending restore" in pinned.stderr, pinned
    late = journey.workspace / "late.md"
    late.write_text("Made after interruption.\n")

    resume = run("restore", target)
    assert resume["prune"] and resume["pending"]["id"] == state["id"], resume
    assert [change["path"] for change in resume["changes"]] == ["second.md"], resume
    with sqlite3.connect(database) as db:
        db.execute("""CREATE TRIGGER fail_checkpoint_receipt BEFORE DELETE ON workspace_checkpoint_restores
            BEGIN SELECT RAISE(FAIL, 'fixture receipt unavailable'); END""")
    failed = journey.cli(*restore, "--approve", resume["confirmation"], check=False)
    assert failed.returncode != 0 and "fixture receipt unavailable" in failed.stderr, failed
    assert first.read_text() == "Saved first.\n" and second.read_text() == "Saved second.\n"
    assert late.read_text() == "Made after interruption.\n"
    assert run("pending")["inverse"] == inverse

    with sqlite3.connect(database) as db:
        db.execute("DROP TRIGGER fail_checkpoint_receipt")
    settled = run("restore", target)
    assert not settled["changes"], settled
    inodes = (first.stat().st_ino, second.stat().st_ino)
    receipt = run("restore", target, "--approve", settled["confirmation"])
    assert receipt["changes"] == 0 and receipt["preserved"] == inverse, receipt
    assert run("pending") is None and (first.stat().st_ino, second.stat().st_ino) == inodes

    undo = run("restore", inverse)
    run("restore", inverse, "--approve", undo["confirmation"])
    assert first.read_text() == "Current first.\n" and second.read_text() == "Current second.\n"
    assert late.read_text() == "Made after interruption.\n"
    print("Checkpoint fault journey recovered a partial restore, then finalized a failed receipt without rewriting files.")
