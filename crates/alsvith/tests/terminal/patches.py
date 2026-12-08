import json
import os
import stat
import subprocess

import pexpect

from .fixture import Fixture, tool_call, turn, wait_for
from .recovery import Journey, provider
from .workspace_paths import file_group, receipts


APPLY = "Apply the reviewed agenda and report changes."
INVALID = "Exercise the invalid proposals."
DONE = "Patch results recorded."
REPORT = "review/summary.md"
OLD_NAME = "review/notes café.md"
NEW_NAME = "review/final café.md"
BEFORE = {
    "agenda.md": b"Draft agenda\nNext topic\n",
    REPORT: b"Draft report\r\nMore details\r\n",
    "review/obsolete.md": b"Retired draft\n",
    OLD_NAME: b"Keep these notes\n",
    "runner.sh": b"#!/bin/sh\nprintf 'ready\\n'\n",
    "empty-before.md": b"",
}
AFTER = {
    "agenda.md": b"Ready agenda\nNext topic\n",
    REPORT: b"Ready report\r\nMore details\r\n",
    NEW_NAME: BEFORE[OLD_NAME],
    "runner.sh": BEFORE["runner.sh"],
    "new.md": b"New file without a final newline",
    "empty.md": b"",
}


def files(workspace, contents):
    for path, data in contents.items():
        target = workspace / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
        target.chmod(0o644)


def git_patch(root, *, no_prefix=False):
    source = root / ("git-unprefixed" if no_prefix else "git-standard")
    source.mkdir()
    env = dict(os.environ, GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

    def git(*args):
        return subprocess.run(
            ["git", "-c", "user.email=fixture@example.invalid", "-c", "user.name=Fixture",
             "-c", "commit.gpgSign=false", "-c", "core.autocrlf=false", "-c", "core.filemode=true",
             "-c", "core.quotePath=true", *args], cwd=source, env=env, check=True,
            capture_output=True, timeout=10,
        ).stdout

    git("init", "--quiet", "--template=")
    files(source, BEFORE)
    git("add", "-A")
    git("commit", "--quiet", "-m", "Fixture baseline")
    for path in BEFORE.keys() - AFTER.keys():
        (source / path).unlink()
    files(source, AFTER)
    (source / "runner.sh").chmod(0o744)
    git("add", "-A")
    prefix = ["--no-prefix"] if no_prefix else []
    patch = git("diff", "--cached", "--no-ext-diff", "--no-textconv", "--find-renames", "--no-rename-empty",
                *prefix, "HEAD")
    assert b"rename from" in patch and b"\\303\\251" in patch and b"new mode 100755" in patch
    return patch.decode()


def change(path, old="before", new="after"):
    return f"--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-{old}\n+{new}\n"


def snapshot(journey, expected, modes=None):
    actual = {str(path.relative_to(journey.workspace)): path for path in journey.workspace.rglob("*") if path.is_file()}
    assert {name: path.read_bytes() for name, path in actual.items()} == expected
    for name, mode in (modes or {}).items():
        assert stat.S_IMODE(actual[name].stat().st_mode) == mode, name


def session_of(journey):
    return journey.cli("sessions", "list").stdout.split()[0]


def scoped(settings):
    settings["profiles"]["general"]["policy"] = "patch-policy"
    settings["policies"] = {"patch-policy": {
        "workspace_edit": "allow",
        "workspace_paths": [{"pattern": REPORT, "edit": "ask"}, {"pattern": "private.md", "read": "deny"}],
    }}


def reviewed_patch(journey, *, stale=False):
    journey.file.unlink()
    files(journey.workspace, BEFORE)
    with journey.tty() as terminal:
        wait_for(terminal, "Ask a question")
        turn(terminal, APPLY)
        wait_for(terminal, "Review pending | files_patch")
        wait_for(terminal, "agenda.md")
        snapshot(journey, BEFORE)
        session = session_of(journey)
        review, = journey.reviews(session)
        preview = review["review"]["plan"]["preview"]
        for path in BEFORE.keys() | AFTER.keys():
            assert path in preview, (path, preview)
        assert "new mode 100744" in preview and "No newline at end of file" in preview
        if stale:
            (journey.workspace / REPORT).write_bytes(b"Operator changed this before approval.\r\n")
        terminal.sendcontrol("y")
        wait_for(terminal, DONE)
        wait_for(terminal, "Ready")
        if not stale:
            wait_for(terminal, f"Patch {len(BEFORE.keys() | AFTER.keys())} files")
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    receipt, = receipts(journey, session).values()
    intents = [event for event in journey.events(session) if event["event"] == "tool_started"]
    intent, = intents
    assert intent["name"] == "files_patch" and ".alsvith-recovery-" in intent["recovery_hint"]
    assert not json.loads(journey.cli("sessions", "pending", session, "--json").stdout)
    if stale:
        assert receipt["status"] == "failed" and "file changed after review" in receipt["content"]
        snapshot(journey, BEFORE | {REPORT: b"Operator changed this before approval.\r\n"})
    else:
        assert receipt["status"] == "completed"
        assert f"Removed {OLD_NAME}" in receipt["content"] and f"Saved {NEW_NAME}" in receipt["content"]
        snapshot(journey, AFTER, {"runner.sh": 0o744, "new.md": 0o600, "empty.md": 0o600})


def patch_journeys(root):
    standard = git_patch(root)
    unprefixed = git_patch(root, no_prefix=True)
    protected = change("agenda.md", "Draft agenda", "Ready agenda") + change("private.md")
    bad_patches = {
        "private": protected,
        "traversal": change("../private.md"),
        "repeated": change("agenda.md") + change("./agenda.md"),
        "shifted": change("agenda.md", "Draft agenda").replace("@@ -1 +1 @@", "@@ -2 +2 @@"),
        "link": change("link.md", "Draft agenda"),
        "hardlink": change("hardlink.md"),
        "incomplete-removal": change("agenda.md", "Draft agenda").replace("+++ b/agenda.md", "+++ /dev/null"),
    }

    class PatchProvider(Fixture):
        patch = standard

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last["role"] == "tool":
                self.chat_choice({"content": DONE})
            elif last["content"] == APPLY:
                self.chat_choice(tool_call("agenda-patch", "files_patch", {"patch": self.patch}), "tool_calls")
            elif last["content"] == INVALID:
                self.chat_choice(file_group(*(
                    (id, "files_patch", {"patch": patch}) for id, patch in bad_patches.items()
                )), "tool_calls")
            else:
                raise AssertionError(last["content"])

    with provider(PatchProvider) as server:
        try:
            completed = Journey(root, "patch-approved", server.server_port, scoped)
            access = json.loads(completed.cli("tools", "check", "files_patch", json.dumps({"patch": standard}), "--json").stdout)
            assert (access["permission"], access["catalog_permission"], access["path_permission"]) == ("ask", "allow", "ask")
            report_access = json.loads(completed.cli("tools", "path", REPORT, "--json").stdout)
            assert report_access["patch"] == "ask"
            reviewed_patch(completed)

            PatchProvider.patch = unprefixed
            reviewed_patch(Journey(root, "patch-no-prefix", server.server_port, scoped))

            PatchProvider.patch = standard
            reviewed_patch(Journey(root, "patch-stale", server.server_port, scoped), stale=True)

            invalid = Journey(root, "patch-invalid", server.server_port, scoped)
            invalid.file.unlink()
            files(invalid.workspace, BEFORE | {"private.md": b"Private draft\n", "hard-source.md": b"before\n"})
            (invalid.workspace / "link.md").symlink_to("agenda.md")
            os.link(invalid.workspace / "hard-source.md", invalid.workspace / "hardlink.md")
            denied = json.loads(invalid.cli("tools", "check", "files_patch", json.dumps({"patch": protected}), "--json").stdout)
            assert denied["permission"] == denied["path_permission"] == "deny"
            result = invalid.cli("run", "--json", INVALID)
            assert DONE in result.stdout
            session = session_of(invalid)
            outcomes = receipts(invalid, session)
            assert {id: result["status"] for id, result in outcomes.items()} == {
                id: "denied" if id == "private" else "invalid" for id in bad_patches
            }
            assert not any(event["event"] in {"approval_required", "tool_started"} for event in invalid.events(session))
            assert (invalid.workspace / "agenda.md").read_bytes() == BEFORE["agenda.md"]
            assert (invalid.workspace / "private.md").read_bytes() == b"Private draft\n"
            assert (invalid.workspace / "link.md").is_symlink()
            assert (invalid.workspace / "hard-source.md").read_bytes() == b"before\n"
        finally:
            server.shutdown()
    print("Reviewed Git patches applied from both prefix styles. Stale and forbidden targets blocked the entire patch.")
