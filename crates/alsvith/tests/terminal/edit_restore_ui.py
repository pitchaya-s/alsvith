import os

import pexpect

from .edit_restore import APPLY, DONE, saved_edits
from .fixture import Fixture, tool_call, turn, wait_for
from .patches import AFTER, BEFORE, NEW_NAME, REPORT, files, git_patch, session_of, snapshot
from .recovery import Journey, provider


APPROVE = "\x1b[17~"
DECLINE = "\x1b[18~"
OPEN = "\x1b[19~"
CHOOSE = "\x1b[20~"
INDEPENDENT = "Update the separate workshop checklist."
INDEPENDENT_DONE = "The separate checklist is ready."


def resize(terminal, rows, columns):
    terminal.logfile_read.screen.resize(lines=rows, columns=columns)
    terminal.setwinsize(rows, columns)


def select_restore(terminal):
    wait_for(terminal, "1/1")
    terminal.send(CHOOSE)
    wait_for(terminal, "Restore saved edit")
    wait_for(terminal, "F6 restore")


def interactive_restore(root):
    root.mkdir(parents=True, exist_ok=True)
    patch = git_patch(root)

    class EditProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            latest = request["messages"][-1]
            if latest["role"] == "tool":
                content = DONE if latest["tool_call_id"] == "bundle" else INDEPENDENT_DONE
                self.chat_choice({"content": content})
            elif latest["content"] == APPLY:
                self.chat_choice(tool_call("bundle", "files_patch", {"patch": patch}), "tool_calls")
            else:
                assert latest["content"] == INDEPENDENT
                self.chat_choice(tool_call("checklist", "files_replace", {
                    "path": "checklist.md", "old": "Pending", "new": "Ready",
                }), "tool_calls")

    def configure(settings):
        settings["ui"] = {
            "layout": "split",
            "keys": {
                "global": {"f8": {"action": "edits.open", "args": {
                    "placement": "inspector", "sort_by": "name", "query": REPORT,
                }}},
                "pickers": {"edits": {"f9": "picker.accept"}},
                "review": {
                    "ctrl+y": "none", "ctrl+n": "none", "f6": "review.approve", "f7": "review.decline",
                    "alt+j": {"action": "view.scroll", "args": {"steps": 400}},
                },
            },
        }

    with provider(EditProvider) as server:
        journey = Journey(root, "terminal-restore", server.server_port, configure)
        journey.file.unlink()
        files(journey.workspace, BEFORE | {"checklist.md": b"Pending\n"})
        unchanged = {"checklist.md": b"Ready\n"}
        try:
            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, "/edits")
                wait_for(terminal, "No saved edits in this conversation")
                terminal.send("\x1b")
                wait_for(terminal, "Saved workspace edits", present=False)

                turn(terminal, APPLY)
                wait_for(terminal, "Review pending | files_patch")
                terminal.send(APPROVE)
                wait_for(terminal, DONE)
                wait_for(terminal, "Ready")
                turn(terminal, INDEPENDENT)
                wait_for(terminal, "Review pending | files_replace")
                terminal.send(APPROVE)
                wait_for(terminal, INDEPENDENT_DONE)
                wait_for(terminal, "Ready")
                session = session_of(journey)
                recent, group = saved_edits(journey, session)
                assert recent["file_paths"] == ["checklist.md"] and REPORT in group["file_paths"]
                snapshot(journey, AFTER | unchanged)

                terminal.send("Keep this draft on screen")
                terminal.send(OPEN)
                wait_for(terminal, "Saved workspace edits")
                wait_for(terminal, REPORT)
                wait_for(terminal, "Keep this draft on screen")
                select_restore(terminal)
                wait_for(terminal, "+Draft agenda")
                terminal.send(DECLINE)
                wait_for(terminal, "Saved workspace edits")
                snapshot(journey, AFTER | unchanged)

                select_restore(terminal)
                resize(terminal, 11, 41)
                wait_for(terminal, "Resize to 42x12 to approve.")
                terminal.send(APPROVE)
                assert "F6 restore" not in terminal.logfile_read.text()
                snapshot(journey, AFTER | unchanged)
                resize(terminal, 29, 118)
                wait_for(terminal, "F6 restore")
                terminal.send("\x1bj")
                wait_for(terminal, f"--- {NEW_NAME}")

                replacement = journey.workspace / "same-text-new-inode"
                replacement.write_bytes(AFTER[REPORT])
                replacement.chmod(0o644)
                os.replace(replacement, journey.workspace / REPORT)
                terminal.send(APPROVE)
                wait_for(terminal, "Restore stopped")
                wait_for(terminal, "restore preview changed")
                snapshot(journey, AFTER | unchanged)
                terminal.send("\x1b")
                wait_for(terminal, "Saved workspace edits")

                config = journey.workspace.parent / "config.lua"
                admitted = config.read_text()
                config.write_text(admitted + "\n-- edited before preview\n")
                terminal.send(CHOOSE)
                wait_for(terminal, "Restore stopped")
                wait_for(terminal, "Reload or restart before continuing")
                assert "+Draft agenda" not in terminal.logfile_read.text()
                snapshot(journey, AFTER | unchanged)
                config.write_text(admitted)
                terminal.send("\x1b")
                wait_for(terminal, "Saved workspace edits")

                select_restore(terminal)
                terminal.send(APPROVE)
                wait_for(terminal, "Saved edit restored")
                snapshot(journey, BEFORE | unchanged, {path: 0o644 for path in BEFORE})
                wait_for(terminal, "restored ·")
                terminal.send("\x1b")
                wait_for(terminal, "Saved workspace edits", present=False)
                wait_for(terminal, "Keep this draft on screen")
                wait_for(terminal, "Workspace edit restored")
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0

            with journey.tty() as reopened:
                wait_for(reopened, "Ask a question")
                turn(reopened, f"/resume {session}")
                wait_for(reopened, "Workspace edit restored")
            assert len(EditProvider.requests) == 4
            assert {entry["id"]: entry["state"] for entry in saved_edits(journey, session)} == {
                recent["id"]: "applied", group["id"]: "restored",
            }
        finally:
            server.shutdown()
    print("The terminal restored one saved edit by a secondary file path, with custom keys, resize guards, an intact draft, and a durable receipt.")
