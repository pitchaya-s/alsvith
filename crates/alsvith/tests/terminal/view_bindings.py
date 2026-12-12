from pathlib import Path

import pexpect

from .fixture import Fixture, tool_call, turn, wait_for
from .recovery import Journey, provider


def scoped_view_bindings(root: Path):
    replacement = "\n".join(f"Review row {row:02d}" for row in range(1, 71))

    class ReviewFixture(Fixture):
        requests = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last["role"] == "tool":
                self.chat_choice({"content": "The reviewed request settled."})
                return
            call = tool_call("scoped_review", "files_replace", {
                "path": "fixture.md", "old": "Before review.", "new": replacement,
            })
            self.chat_choice(call, finish="tool_calls")

    def configure(settings):
        settings["ui"] = {"keys": {
            "global": {"f2": "none", "f8": "review.open"},
            "review": {
                "ctrl+y": "none", "ctrl+n": "none", "escape": "none",
                "f6": "review.approve", "f7": "review.decline", "ctrl+g": "view.dismiss",
                "j": {"action": "view.scroll", "args": {"steps": 6}},
                "k": {"action": "view.scroll", "args": {"direction": "previous", "steps": 3}},
                "alt+j": {"action": "view.scroll", "args": {"steps": 400}},
                "wheeldown": {"action": "view.scroll", "args": {"steps": 2}},
            },
            "detail": {
                "escape": "none", "ctrl+b": "view.dismiss",
                "j": {"action": "view.scroll", "args": {"steps": 3}},
            },
        }}

    def resize(terminal, rows, columns):
        terminal.logfile_read.screen.resize(lines=rows, columns=columns)
        terminal.setwinsize(rows, columns)

    with provider(ReviewFixture) as server:
        journey = Journey(root, "scoped-view-bindings", server.server_port, configure)
        with journey.tty() as terminal:
            wait_for(terminal, "Ask a question")
            resize(terminal, 12, 80)
            turn(terminal, "/context")
            wait_for(terminal, "Recipient")
            wait_for(terminal, "Up/J scroll")
            wait_for(terminal, "Ctrl+B back")
            terminal.send("j")
            wait_for(terminal, "Recipient", present=False)
            assert terminal.logfile_read.text().splitlines()[1].strip() == "Workspace"
            terminal.sendcontrol("b")
            wait_for(terminal, "Ask a question")

            resize(terminal, 29, 118)
            turn(terminal, "Apply the fixture edit after review.")
            wait_for(terminal, "Review pending | files_replace")
            screen = terminal.logfile_read.text()
            assert screen.index("▎  Apply the fixture edit after review.") < screen.index("Review pending | files_replace"), screen
            for hint in ("F6 apply", "F7 decline", "Ctrl+G back", "K/J scroll 1-"):
                wait_for(terminal, hint)
            terminal.sendcontrol("y")
            terminal.send("j")
            wait_for(terminal, "K/J scroll 7-")
            terminal.send("\x1b[<65;4;8M")  # Wheel over the transcript leaves the diff in place.
            terminal.send("\x1b[<65;4;22M")
            wait_for(terminal, "K/J scroll 9-")
            assert journey.file.read_text() == "Before review.\n"

            terminal.send("\x1bj")
            wait_for(terminal, "+Review row 70")
            terminal.send("k")
            wait_for(terminal, "+Review row 70", present=False)
            terminal.sendcontrol("g")
            wait_for(terminal, "F8 approvals")
            terminal.send("\x1b[19~")
            wait_for(terminal, "F6 apply")

            resize(terminal, 11, 41)
            wait_for(terminal, "Resize to 42x12 to approve.")
            wait_for(terminal, "F7 decline")
            assert "F6 apply" not in terminal.logfile_read.text()
            terminal.send("\x1b[17~")
            terminal.sendcontrol("g")
            wait_for(terminal, "F8 approvals")
            assert journey.file.read_text() == "Before review.\n"
            resize(terminal, 29, 118)
            terminal.send("\x1b[19~")
            wait_for(terminal, "F6 apply")
            terminal.send("\x1b[17~")
            wait_for(terminal, "The reviewed request settled.")
            wait_for(terminal, "Ready")
            assert journey.file.read_text() == replacement + "\n"

            journey.file.write_text("Before review.\n")
            turn(terminal, "Decline the next fixture edit.")
            wait_for(terminal, "F7 decline")
            terminal.send("\x1b[18~")
            wait_for(terminal, "Ready")
            assert journey.file.read_text() == "Before review.\n"
            terminal.sendcontrol("d")
            terminal.expect(pexpect.EOF)
        assert terminal.exitstatus == 0

        session = journey.cli("sessions", "list").stdout.split()[0]
        decisions = [event["approved"] for event in journey.events(session)
                     if event["event"] == "approval_resolved"]
        assert decisions == [True, False]
    print("Review and detail used independent scroll bindings, kept their previews bounded, and applied only the configured review keys")
