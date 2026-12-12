"""Exercise scoped preferences and a live reply longer than the viewport."""

import json
import threading

from .fixture import Fixture, local_settings, turn, wait_for, write_config
from .layouts import resize
from .recovery import Journey, provider
from .rendering import FOLLOW, PAGE_UP


def display_presets(root, port):
    journey = Journey(root, "display-presets", port)
    config = journey.workspace.parent / "config.lua"
    settings = local_settings(port)
    settings["agents"]["reviewer"] = {}
    settings["ui"] = {
        "displays": {
            "default": "trace",
            "agents": {"reviewer": "reading"},
            "workspaces": {str(journey.workspace): "desk"},
            "presets": {"desk": {
                "layout": "split", "density": "compact", "right": ["agent", "display"],
                "placement": "inspector",
            }},
        },
        "keys": {"global": {
            "f6": {"action": "display.open", "args": {"text": "reading"}},
            "f7": "display.reset",
            "f8": {"action": "agents.select", "args": {"text": "reviewer"}},
        }},
        "presentation": {"components": {"recipient": {"text": "Recipient {agent}"}}},
    }
    write_config(config, settings)
    with journey.attended("general | desk") as terminal:
        turn(terminal, "Check the workspace.")
        wait_for(terminal, "Last request")
        wait_for(terminal, "Recipient general")
        wait_for(terminal, "Ready")
        terminal.send("Unsent draft")
        terminal.send("\x1b[17~")
        wait_for(terminal, "Display | reading")
        wait_for(terminal, "Recipient general", present=False)
        terminal.send("\x1b[18~")
        wait_for(terminal, "Recipient general")
        resize(terminal, 70, 15)
        wait_for(terminal, "Recipient general", present=False)
        wait_for(terminal, "> Unsent draft")
        resize(terminal, 110, 28)
        wait_for(terminal, "Recipient general")
        terminal.send("\x7f" * len("Unsent draft"))
        turn(terminal, "/display")
        wait_for(terminal, "Display presets")
        resize(terminal, 24, 8)
        wait_for(terminal, "Enter choose  Esc back")
        resize(terminal, 110, 28)
        wait_for(terminal, "F3 chat")
        terminal.send("missing")
        wait_for(terminal, "No matching entries")
        terminal.sendcontrol("u")
        wait_for(terminal, "workbench")
        terminal.send("workbench\r")
        wait_for(terminal, "Display | workbench")
        turn(terminal, "/display typo")
        wait_for(terminal, "Unknown display typo")
        wait_for(terminal, "Recipient general")
    with journey.attended("general | desk") as terminal:
        terminal.send("\x1b[19~")
        wait_for(terminal, "reviewer | desk")
        settings["ui"]["displays"].pop("workspaces")
        write_config(config, settings)
        turn(terminal, "/reload")
        wait_for(terminal, "Configuration reloaded")
        wait_for(terminal, "New conversation", present=False)
        turn(terminal, "/display")
        wait_for(terminal, "Use reading from Lua")
        terminal.send("\x1b")
        wait_for(terminal, "Display presets", present=False)
        settings["ui"]["displays"]["agents"]["reviewer"] = "missing"
        write_config(config, settings)
        turn(terminal, "/reload")
        wait_for(terminal, "Reload rejected")
        wait_for(terminal, "Ask a question")
    print("Display presets followed workspace and agent scope, resize, reset, restart and reload")


def scroll_live_reply(root):
    release = threading.Event()

    class Stream(Fixture):
        def send_chat_reply(self, request):
            def chunk(text):
                event = {"choices": [{"delta": {"content": text}, "finish_reason": None}]}
                return f"data: {json.dumps(event)}\n\n".encode()

            first = chunk("\n\n".join(f"Line {i:02}" for i in range(60)))
            last = chunk("\n\nFinal line") + b'data: {"choices":[{"delta":{},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n'
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(first) + len(last)))
            self.end_headers()
            self.wfile.write(first)
            self.wfile.flush()
            release.wait(timeout=10)
            self.wfile.write(last)

    with provider(Stream) as server:
        journey = Journey(root, "live-scroll", server.server_port)
        try:
            with journey.attended("Ask a question") as terminal:
                turn(terminal, "Long answer")
                wait_for(terminal, "Line 59")
                terminal.send(PAGE_UP)
                wait_for(terminal, "Reading 2/2")
                wait_for(terminal, "Line 59", present=False)
                terminal.send(PAGE_UP * 10)
                wait_for(terminal, "Line 00")
                release.set()
                wait_for(terminal, "Ready")
                wait_for(terminal, "Line 00")
                wait_for(terminal, "Final line", present=False)
                terminal.send(FOLLOW)
                wait_for(terminal, "Final line")
                wait_for(terminal, "Reading 2/2", present=False)
        finally:
            release.set()
            server.shutdown()
    print("Live scrolling held position through settlement and resumed at the final line")
