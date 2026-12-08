import base64
import threading

import pexpect

from .fixture import COPY_URL, Fixture, turn, wait_for
from .layouts import configure as configure_layout, position, resize
from .recovery import Journey, provider
from .rendering import FOLLOW


F4 = "\x1bOS"
F5 = "\x1b[15~"
F10 = "\x1b[21~"


def configure(settings):
    configure_layout(settings)
    ui = settings["ui"]
    ui["picker"] = {"placement": "inspector"}
    ui["reviews"] = {"auto_open": "local"}
    ui["actions"] = {"tasks-modal": {
        "action": "tasks.open",
        "label": "Inspect tasks full-screen",
        "args": {"placement": "fullscreen"},
    }}
    ui["keys"]["global"].update({"f3": "none", "f4": "panel.focus"})
    ui["keys"]["pickers"]["tasks"] = {"f3": "none", "f5": "panel.focus"}
    ui["keys"]["detail"] = {"f3": "none", "f10": "panel.focus"}
    ui["presentation"]["command_suggestions"] = {"enabled": False}


def point_at(terminal, text, button):
    row, column = position(terminal, text)
    terminal.send(f"\x1b[<{button};{column + 1};{row + 1}M")


def docked_panel_focus(root):
    started = threading.Event()
    release = threading.Event()
    review_started = threading.Event()
    release_review = threading.Event()

    class PausedTable(Fixture):
        requests = []

        def send_chat_reply(self, request):
            content = request["messages"][-1]["content"]
            if content == "Show a long Markdown table.":
                started.set()
                assert release.wait(timeout=12)
            elif content == "Review the fixture edit.":
                review_started.set()
                assert release_review.wait(timeout=12)
            super().send_chat_reply(request)

    with provider(PausedTable) as server:
        journey = Journey(root, "docked-panel-focus", server.server_port, configure)
        try:
            with journey.tty() as terminal:
                wait_for(terminal, "Wide desk · Insert")
                turn(terminal, "Show the fenced table and links.")
                wait_for(terminal, "Authentication link")
                wait_for(terminal, "Ready")
                turn(terminal, "Show a long Markdown table.")
                assert started.wait(timeout=8)
                terminal.sendcontrol("t")
                wait_for(terminal, "F5 chat")
                assert position(terminal, "Tasks")[1] < 38
                terminal.send("\x1b[200~Show a long\x1b[201~")
                wait_for(terminal, "Search: Show a long")
                point_at(terminal, "Authentication link", 2)
                terminal.expect(r"\x1b\]52;c;([A-Za-z0-9+/=]+)\x1b\\")
                assert base64.b64decode(terminal.match.group(1)).decode() == COPY_URL

                terminal.send(F5)
                wait_for(terminal, "F4 focus panel")
                terminal.send("Unsent \x1b[200~draft café\x1b[201~")
                wait_for(terminal, "> Unsent draft café")
                assert "Search: Show a long" in terminal.logfile_read.text()
                release.set()
                wait_for(terminal, "Metric row 62")
                wait_for(terminal, "Ready")
                point_at(terminal, "Metric row 62", 64)
                wait_for(terminal, "Metric row 62", present=False)
                assert "Search: Show a long" in terminal.logfile_read.text()

                resize(terminal, 89, 19)
                wait_for(terminal, "Search: Show a long", present=False)
                terminal.send("!")
                wait_for(terminal, "> Unsent draft café!")
                terminal.send(F4)
                wait_for(terminal, "Search: Show a long")
                wait_for(terminal, "Unsent draft café!", present=False)
                terminal.send(F5 + "z")
                wait_for(terminal, "Search: Show a longz")
                resize(terminal, 118, 29)
                wait_for(terminal, "F5 chat")
                wait_for(terminal, ". Unsent draft café!")

                point_at(terminal, "Unsent draft café!", 0)
                wait_for(terminal, "> Unsent draft café!")
                terminal.send("?")
                wait_for(terminal, "> Unsent draft café!?")
                point_at(terminal, "Search: Show a longz", 0)
                wait_for(terminal, "F5 chat")
                terminal.send("\x7f")
                wait_for(terminal, "Search: Show a longz", present=False)
                terminal.send(F5)
                wait_for(terminal, "> Unsent draft café!?")
                terminal.send(FOLLOW + "\r")
                wait_for(terminal, "Fixture response.")
                wait_for(terminal, "Ready")
                assert PausedTable.requests[-1]["messages"][-1]["content"] == "Unsent draft café!?"
                assert "Search: Show a long" in terminal.logfile_read.text()

                turn(terminal, "/tasks-modal")
                wait_for(terminal, "Fixture response.", present=False)
                wait_for(terminal, "Search:")
                terminal.send("\x1b")
                wait_for(terminal, "Fixture response.")

                turn(terminal, "/context")
                wait_for(terminal, "F10 chat")
                terminal.send(F10 + "Compose beside context")
                wait_for(terminal, "> Compose beside context")
                assert "Recipient" in terminal.logfile_read.text()
                terminal.sendcontrol("a")
                terminal.send("\x1b[3~" * len("Compose beside context"))
                terminal.send(F4)
                wait_for(terminal, "F10 chat")
                terminal.send("\x1b")
                wait_for(terminal, "Wide desk · Insert")

                terminal.send("/ta\x00")
                wait_for(terminal, "Search: ta")
                wait_for(terminal, "Fixture response.", present=False)
                terminal.send("\x1b")
                wait_for(terminal, "> /ta")
                terminal.send("\x7f" * 3)

                terminal.sendcontrol("t")
                wait_for(terminal, "F5 chat")
                terminal.send("fixture edit")
                wait_for(terminal, "Search: fixture edit")
                terminal.send(F5)
                wait_for(terminal, "F4 focus panel")
                turn(terminal, "Review the fixture edit.")
                assert review_started.wait(timeout=8)
                terminal.send("Draft during review")
                wait_for(terminal, "> Draft during review")
                release_review.set()
                wait_for(terminal, "Review pending | files_replace")
                wait_for(terminal, "Search: fixture edit", present=False)
                terminal.send(F4 + "Guarded text")
                terminal.sendcontrol("n")
                wait_for(terminal, "Search: fixture edit")
                wait_for(terminal, "> Draft during review")
                wait_for(terminal, "The tool returned a result.")
                wait_for(terminal, "Ready")
                assert "Guarded text" not in terminal.logfile_read.text()
                assert journey.file.read_text() == "Before review.\n"
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0
        finally:
            release.set()
            release_review.set()
            server.shutdown()
    print("Docked tasks shared focus, paste, scrolling, and copy during inference and restored the view after an automatic approval")
