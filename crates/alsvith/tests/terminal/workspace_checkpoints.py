import json
import os
import sqlite3
import subprocess

from .fixture import BINARY, turn, wait_for
from .recovery import Journey


def git_checkpoint(root):
    work = root / "checkpoint-git"
    work.mkdir()
    private_store = work / "private-store"
    config = work / "host-settings.lua"
    config.write_text("return {}\n")
    git_env = {name: value for name, value in os.environ.items() if not name.startswith("GIT_")}
    git_env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

    def git(*args, cwd=work):
        return subprocess.run(
            ["git", "-C", str(cwd), *args], env=git_env, check=True, capture_output=True,
        ).stdout

    def invoke(*args, workspace=work):
        return subprocess.run(
            [BINARY, "--workspace", workspace, "--config", config, "--data-dir", private_store,
             "checkpoints", *args],
            text=True, capture_output=True, timeout=15,
        )

    def run(*args, workspace=work):
        result = invoke(*args, "--json", workspace=workspace)
        assert result.returncode == 0, result.stderr
        return json.loads(result.stdout)

    git("init", "-q")
    (work / ".gitignore").write_text("ignored/\n")
    (work / "ignored").mkdir()
    (work / "ignored/private.txt").write_text("excluded\n")
    (work / ".env.local").write_text("EXCLUDED=1\n")
    (work / "symlink").symlink_to("note.md")
    nested = work / "nested/deeper/file.md"
    nested.parent.mkdir(parents=True)
    nested.write_bytes(b"initial nested file\r\n")
    note = work / "note.md"
    note.write_text("original note\n")
    note.chmod(0o640)
    binary_file = work / "binary.dat"
    binary_data = bytes(range(256)) * 4096
    binary_file.write_bytes(binary_data)
    git("add", ".gitignore", "note.md", "nested/deeper/file.md")
    git("-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "fixture")
    base = run("save", "Before external work")
    assert base["paths"] == 4 and base["git_head"] == git("rev-parse", "HEAD").decode().strip(), base
    duplicate = run("save", "Same contents")
    with sqlite3.connect(private_store / "sessions.sqlite3") as store:
        stored, = store.execute("SELECT SUM(size) FROM workspace_checkpoint_objects").fetchone()
    assert stored == base["bytes"] == duplicate["bytes"], (stored, base, duplicate)
    assert invoke("delete", duplicate["id"], "--yes").returncode == 0

    note.write_text("staged separately\n")
    git("add", "note.md")
    index = (work / ".git/index").read_bytes()
    note.write_text("unstaged work\n")
    note.chmod(0o600)
    binary_file.write_bytes(b"new\x00data")
    nested.unlink()
    nested.parent.rmdir()
    nested.parent.parent.rmdir()
    additional = work / "another.md"
    additional.write_text("new untracked\n")
    (work / "ignored/private.txt").write_text("new excluded\n")

    preview = run("restore", base["id"])
    assert {file["path"] for file in preview["changes"]} == {
        "note.md", "binary.dat", "nested/deeper/file.md",
    }, preview
    prune = run("restore", base["id"], "--prune")
    assert {file["path"] for file in prune["changes"]} == {
        file["path"] for file in preview["changes"]
    } | {"another.md"}, prune
    assert prune["create_directories"] == ["nested", "nested/deeper"], prune
    assert "binary.dat" in prune["diff"] and "another.md" in prune["diff"], prune

    replacement = root / "different-inode.md"
    replacement.write_bytes(note.read_bytes())
    replacement.chmod(0o600)
    replacement.replace(note)
    stale = invoke("restore", base["id"], "--prune", "--approve", prune["confirmation"])
    assert stale.returncode != 0 and "preview changed" in stale.stderr, stale
    assert not nested.exists() and additional.exists() and run("pending") is None
    denied = invoke("restore", base["id"], "--policy", "read-only")
    assert denied.returncode != 0 and "withholds workspace checkpoint restoration" in denied.stderr, denied

    prune = run("restore", base["id"], "--prune")
    restored = run("restore", base["id"], "--prune", "--approve", prune["confirmation"])
    assert restored["changes"] == 4 and restored["preserved"], restored
    assert binary_file.read_bytes() == binary_data
    assert nested.read_bytes() == b"initial nested file\r\n"
    assert note.read_text() == "original note\n" and note.stat().st_mode & 0o777 == 0o640
    assert not additional.exists()
    assert (work / "ignored/private.txt").read_text() == "new excluded\n"
    assert (work / ".env.local").read_text() == "EXCLUDED=1\n"
    assert (work / "symlink").is_symlink()
    assert (work / ".git/index").read_bytes() == index

    inverse = restored["preserved"]
    undo = run("restore", inverse)
    run("restore", inverse, "--approve", undo["confirmation"])
    assert note.read_text() == "unstaged work\n" and note.stat().st_mode & 0o777 == 0o600
    assert additional.read_text() == "new untracked\n"
    assert not nested.exists() and nested.parent.exists()
    assert binary_file.read_bytes() == b"new\x00data"
    assert (work / ".git/index").read_bytes() == index

    linked = root / "checkpoint-linked"
    git("worktree", "add", "--detach", "-q", linked, "HEAD")
    folder = linked / "nested"
    linked_saved = run("save", "Nested worktree", workspace=folder)
    assert linked_saved["paths"] == 1, linked_saved
    outside = linked / "outside.md"
    outside.write_text("Outside selected workspace.\n")
    linked_note = folder / "deeper/file.md"
    linked_note.write_text("Changed on a new commit.\n")
    git("add", "nested/deeper/file.md", cwd=linked)
    git("-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "different head", cwd=linked)
    head = git("rev-parse", "HEAD", cwd=linked).decode().strip()
    linked_preview = run("restore", linked_saved["id"], "--prune", workspace=folder)
    assert linked_preview["current_git_head"] == head != linked_saved["git_head"], linked_preview
    assert [change["path"] for change in linked_preview["changes"]] == ["deeper/file.md"], linked_preview
    run("restore", linked_saved["id"], "--prune", "--approve", linked_preview["confirmation"],
        workspace=folder)
    assert linked_note.read_bytes() == b"initial nested file\r\n" and outside.exists()
    assert git("rev-parse", "HEAD", cwd=linked).decode().strip() == head

    config.write_text("return { workspace = { checkpoints = { max_file_bytes = 524288 } } }\n")
    smaller = invoke("restore", base["id"])
    assert smaller.returncode != 0 and "current checkpoint file limit" in smaller.stderr, smaller
    print("Workspace checkpoint restored a binary, CRLF, mode changes, missing parents and an extra file with a separate recovery checkpoint.")
    print("A linked worktree restored its selected subfolder across a changed HEAD and retained both commit and outside files.")


def terminal_checkpoint(root):
    def configure(settings):
        settings["ui"] = {"keys": {
            "global": {"f8": {"action": "checkpoints.open", "args": {"query": "Named fixture"}}},
            "review": {"ctrl+y": "none", "f6": "review.approve"},
        }}

    journey = Journey(root, "checkpoint-terminal", 9, configure)
    added = journey.workspace / "scratch.md"
    with journey.tty() as terminal:
        wait_for(terminal, "Ask a question")
        turn(terminal, "/checkpoint Named fixture")
        wait_for(terminal, "Checkpoint saved")
        journey.file.write_text("External edit.\n")
        added.write_text("Temporary draft.\n")
        turn(terminal, "/checkpoints Named fixture")
        wait_for(terminal, "Workspace checkpoints")
        wait_for(terminal, "1/1")
        wait_for(terminal, "include removals")
        terminal.send("\x14")
        wait_for(terminal, "Includes additional files")
        terminal.send("\r")
        wait_for(terminal, "Restore checkpoint | Named fixture")
        wait_for(terminal, "scratch.md")
        wait_for(terminal, "F6 restore")
        terminal.send("\x1b")
        wait_for(terminal, "Restore checkpoint | Named fixture", present=False)
        wait_for(terminal, "Workspace checkpoints")
        assert journey.file.read_text() == "External edit.\n" and added.exists()

        terminal.send("\x1b")
        wait_for(terminal, "Workspace checkpoints", present=False)
        terminal.send("Keep this composer draft")
        terminal.send("\x1b[19~")
        wait_for(terminal, "Workspace checkpoints")
        wait_for(terminal, "1/1")
        terminal.send("\r")
        wait_for(terminal, "Restore checkpoint | Named fixture")
        wait_for(terminal, "scratch.md", present=False)
        wait_for(terminal, "Before review.")
        terminal.send("\x1b[17~")
        wait_for(terminal, "Checkpoint restored")
        terminal.send("\x1b")
        wait_for(terminal, "Keep this composer draft")
    assert journey.file.read_text() == "Before review.\n" and added.exists()
    saved = json.loads(journey.cli("checkpoints", "list", "--json").stdout)
    assert len(saved) == 2 and saved[0]["name"].startswith("Before restoring Named fixture"), saved
    print("Workspace checkpoint terminal review exercised cancellation, prune, a custom dispatcher and approval key, and draft preservation.")


def workspace_checkpoints(root):
    git_checkpoint(root)
    terminal_checkpoint(root)
