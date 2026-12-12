"""Scenarios for finding and running commands: the palette, /help, and the shipped /init."""

from .fixture import Fixture, wait_for
from .recovery import Journey

ESCAPE = "\x1b"


def command_journeys(root, port):
    for scenario in (palette_and_shipped_commands, declared_palette_and_commands):
        scenario(root, port)
        print(f"{scenario.__name__} passed in a terminal")


def palette_and_shipped_commands(root, port):
    journey = Journey(root, "palette_and_shipped_commands", port)
    with journey.attended("Ask a question") as terminal:
        terminal.send("/help\r")
        wait_for(terminal, "> /sessions")
        terminal.send("commands")
        wait_for(terminal, "List commands and their keys · F1")
        terminal.sendcontrol("u")
        terminal.send("copy")
        wait_for(terminal, "Copy the selected transcript entry · Alt+Y")
        terminal.sendcontrol("u")
        terminal.send("init")
        wait_for(terminal, "> /init")
        wait_for(terminal, "Write or update the workspace guide for agents")
        terminal.send("\r")
        wait_for(terminal, "Write or update AGENTS.md at the root of this workspace")
        wait_for(terminal, "Fixture response.")
        prompt = Fixture.requests[-1]["messages"][-1]["content"]
        assert prompt.startswith("Write or update AGENTS.md"), prompt

        terminal.send("/init Cover the release process.\r")
        wait_for(terminal, "Cover the release process.")
        wait_for(terminal, "Ready")
        prompt = Fixture.requests[-1]["messages"][-1]["content"]
        assert prompt.rstrip().endswith("correct the rest.\n\nCover the release process."), prompt


def declared_palette_and_commands(root, port):
    def configure(settings):
        settings["ui"] = {"picker": {
            "show_keys": False, "name_share": 20, "command_pins": ["commands"],
        }}
        settings["commands"] = {
            "init": {"enabled": False},
            "release-notes-for-every-platform": {
                "kind": "prompt", "prompt": "Draft the notes.", "description": "Draft release notes",
            },
        }

    journey = Journey(root, "declared_palette_and_commands", port, configure)
    with journey.attended("Ask a question") as terminal:
        terminal.send("/help\r")
        wait_for(terminal, "List commands and their keys")
        wait_for(terminal, "· F1", present=False)
        wait_for(terminal, "/init ", present=False)
        # A long name stops at its share of the row, and the detail keeps the rest.
        terminal.send("release")
        wait_for(terminal, "Draft release notes")
        wait_for(terminal, "/release-notes-for-every-platform", present=False)
        terminal.send(ESCAPE)
        # A disabled command is no longer offered.
        terminal.send("/init")
        wait_for(terminal, "No matching commands")
        terminal.sendcontrol("u")
