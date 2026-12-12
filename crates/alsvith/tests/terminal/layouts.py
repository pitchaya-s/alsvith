import base64
import re
from pathlib import Path

import pexpect

from .fixture import COPY_URL, Fixture, local_settings, turn, wait_for, write_config
from .recovery import Journey
from .rendering import FOLLOW, PAGE_UP


def configure(settings):
    settings["ui"] = {
        "layout": "desk",
        "reviews": {"auto_open": "manual"},
        "layouts": {
            "desk": {
                "columns": [{"fill": 1, "min": 24}, {"fill": 3, "min": 35}],
                "rows": ["content", "fill", "content"],
                "column_gap": 2,
                "row_gap": 1,
                "min_width": 100,
                "min_height": 20,
                "fallback": "column",
                "panels": {
                    "header": {"row": 1, "column": 1, "column_span": 2},
                    "inspector": {"row": 2, "column": 1, "components": ["wide-desk"]},
                    "transcript": {"row": 2, "column": 2},
                    "composer": {"row": 3, "column": 1},
                    "status": {"row": 3, "column": 2},
                },
            },
            "column": {
                "columns": [{"fill": 1, "min": 32}],
                "rows": [1, "content", "fill", "content"],
                "panels": {
                    "caption": {"row": 1, "column": 1, "components": ["column-desk"]},
                    "composer": {"row": 2, "column": 1},
                    "transcript": {"row": 3, "column": 1},
                    "status": {"row": 4, "column": 1},
                },
            },
        },
        "presentation": {"components": {
            "wide-desk": {"text": "Wide desk · {mode}"},
            "column-desk": {"text": "Column desk · {mode}"},
        }},
        "keys": {
            "global": {
                "f6": {"action": "layout.open", "args": {"text": "compact"}},
                "f7": "layout.reset",
                "f8": {"action": "layout.open", "args": {"query": "column"}},
            },
            "pickers": {"layouts": {"enter": "none", "f9": "picker.accept"}},
        },
    }


def resize(terminal, width, height):
    terminal.logfile_read.screen.resize(lines=height, columns=width)
    terminal.setwinsize(height, width)


def position(terminal, text):
    return next((row, line.index(text)) for row, line in enumerate(
        terminal.logfile_read.text().splitlines()) if text in line)


def contextual_picker(root, port):
    def configure(settings):
        settings["ui"] = {
            "picker": {"popup_width": 68, "placements": {"sessions": "popup"}},
            "keys": {"global": {"f6": {
                "action": "sessions.open", "args": {"placement": "fullscreen"},
            }}},
        }

    journey = Journey(root, "contextual-picker", port, configure)
    with journey.attended("Alsvith", size=(132, 32)) as terminal:
        turn(terminal, "Keep this conversation visible.")
        wait_for(terminal, "Ready")
        wait_for(terminal, "Agent   general")
        terminal.send("Draft stays here")
        wait_for(terminal, "Draft stays here")
        draft = position(terminal, "Draft stays here")
        terminal.sendcontrol("p")
        wait_for(terminal, "Search:")
        wait_for(terminal, "╭")
        assert position(terminal, "Draft stays here") == draft

        terminal.send("sesions")
        terminal.sendcontrol("a")
        terminal.send("\x1b[C" * 3 + "s")
        wait_for(terminal, "Search: sessions")
        resize(terminal, 48, 13)
        wait_for(terminal, "Draft stays here", present=False)
        wait_for(terminal, "Search: sessions")
        resize(terminal, 132, 32)
        wait_for(terminal, "Draft stays here")
        terminal.send("\x1b")
        wait_for(terminal, "Search:", present=False)

        terminal.send("\x1b[17~")
        wait_for(terminal, "Search:")
        wait_for(terminal, "Draft stays here", present=False)
        terminal.send("\x1b")
        wait_for(terminal, "Draft stays here")
    print("The popup kept its query and returned focus to the draft across resize")


def welcome_layout(root, port):
    def click(terminal, command):
        wait_for(terminal, command)
        row, column = position(terminal, command)
        terminal.send(f"\x1b[<0;{column + 1};{row + 1}M")

    journey = Journey(root, "start-screen", port)
    with journey.tty() as terminal:
        wait_for(terminal, "/mcps")
        heading, left = position(terminal, "Alsvith")
        prompt, prompt_left = position(terminal, "> Ask a question")
        shortcuts, _ = position(terminal, "/sessions")
        assert 0 < heading < prompt < shortcuts < 28
        assert 0 < prompt_left < left
        terminal.send("Draft from the start screen")
        wait_for(terminal, "> Draft from the start screen")
        for command, panel in [
            ("/tools", "Space toggle"),
            ("/tasks", "Tasks"),
            ("/sessions", "Sessions"),
            ("/workspace", "Path:"),
            ("/profile", "Profiles"),
            ("/skills", "Skills"),
            ("/mcps", "MCP servers"),
        ]:
            click(terminal, command)
            wait_for(terminal, panel)
            terminal.send("\x1b")
            wait_for(terminal, "> Draft from the start screen")

        resize(terminal, 70, 12)
        wait_for(terminal, "New conversation")
        wait_for(terminal, "/sessions", present=False)
        wait_for(terminal, "> Draft from the start screen")
        assert position(terminal, "> Draft from the start screen")[1] == 0
        resize(terminal, 118, 29)
        wait_for(terminal, "/mcps")
        terminal.send("\r")
        wait_for(terminal, "Fixture response.")
        wait_for(terminal, "Ready")
        draft = "Full width " + "x" * 94
        terminal.send(draft)
        wait_for(terminal, "> " + draft)
        full_prompt = position(terminal, "> " + draft)
        assert full_prompt[0] > prompt and full_prompt[1] == 0
        assert "/mcps" not in terminal.logfile_read.text()

    def customize(settings):
        settings["ui"] = {
            "actions": {"tools": {"enabled": False}, "open-tasks": {
                "action": "tasks.open", "args": {"query": "report"},
                "label": "Find report tasks", "aliases": ["reports"],
            }},
            "presentation": {
                "components": {"desk": {"text": "Notebook"}},
                "welcome": {"header": ["desk"], "width": 52,
                            "commands": ["tools", "reports", "plan", "note"]},
            },
        }
        settings["commands"] = {"write-note": {"kind": "prompt", "prompt": "Write a note.",
                                                "aliases": ["note"]}}

    custom = Journey(root, "custom-start-screen", port, customize)
    with custom.tty() as terminal:
        wait_for(terminal, "Notebook")
        assert "/tools" not in terminal.logfile_read.text()
        click(terminal, "/reports")
        wait_for(terminal, "Search: report")
        terminal.send("\x1b")
        click(terminal, "/plan")
        wait_for(terminal, "> /plan ")
        terminal.send("\x7f" * len("/plan "))
        wait_for(terminal, "> Ask a question")
        wait_for(terminal, "/reports   /plan   /note")
        click(terminal, "/note")
        wait_for(terminal, "Fixture response.")
        assert Fixture.requests[-1]["messages"][-1]["content"] == "Write a note."
    print("The terminal grouped its start screen, opened real panels, kept the draft on resize, and used full width after the first turn")


def responsive_layouts(root, port):
    journey = Journey(root, "responsive-layouts", port, configure)
    with journey.tty() as terminal:
        wait_for(terminal, "Wide desk · Insert")
        turn(terminal, "Show the fenced table and links.")
        wait_for(terminal, "Authentication link")
        wait_for(terminal, "Ready")
        assert position(terminal, "│ Node │ Ready │")[1] >= 42
        row, column = position(terminal, "Authentication link")
        assert column >= 42
        terminal.send(f"\x1b[<2;{column + 1};{row + 1}M")
        terminal.expect(r"\x1b\]52;c;([A-Za-z0-9+/=]+)\x1b\\")
        assert base64.b64decode(terminal.match.group(1)).decode() == COPY_URL

        turn(terminal, "/context")
        wait_for(terminal, "Recipient")
        assert position(terminal, "Recipient")[1] == 0
        assert "Authentication link" in terminal.logfile_read.text()
        resize(terminal, 89, 19)
        wait_for(terminal, "Authentication link", present=False)
        wait_for(terminal, "Recipient")
        assert position(terminal, "Context") == (0, 0)
        resize(terminal, 118, 29)
        wait_for(terminal, "Authentication link")
        assert position(terminal, "Recipient")[0] > 1
        terminal.send("\x1b")
        wait_for(terminal, "Wide desk · Insert")

        turn(terminal, "Show a long Markdown table.")
        wait_for(terminal, "Metric row 62")
        terminal.send(PAGE_UP)
        wait_for(terminal, "Metric row 62", present=False)
        anchor_rows = set(re.findall(r"Metric row \d{2}", terminal.logfile_read.text()))
        assert anchor_rows
        resize(terminal, 89, 19)
        wait_for(terminal, "Column desk · Insert")
        assert "Metric row 62" not in terminal.logfile_read.text()
        assert any(row in terminal.logfile_read.text() for row in anchor_rows)
        resize(terminal, 118, 29)
        wait_for(terminal, "Wide desk · Insert")
        terminal.send(FOLLOW)
        wait_for(terminal, "Metric row 62")

        draft = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZtail-123"
        terminal.send(draft)
        wait_for(terminal, "tail-123")
        terminal.send("\x1b[A!")
        wait_for(terminal, "01234567!89ABC")
        terminal.sendcontrol("e")
        terminal.sendcontrol("j")
        terminal.send("second-line")
        wait_for(terminal, "second-line")

        terminal.send("\x1b[17~")  # F6 applies the compact preset.
        wait_for(terminal, "> second-line")
        wait_for(terminal, "Wide desk", present=False)
        wait_for(terminal, "01234567!89ABC", present=False)
        terminal.send("\x1b[18~")  # F7 returns to the configured grid.
        wait_for(terminal, "Wide desk · Insert")
        wait_for(terminal, "01234567!89ABC")
        wait_for(terminal, "second-line")

        terminal.send("\x1b[19~")  # F8 opens the picker with a query.
        wait_for(terminal, "Terminal layouts")
        wait_for(terminal, "F9 choose")
        terminal.send("\x1b[20~")
        wait_for(terminal, "Column desk · Insert")
        wait_for(terminal, "Metric row 62")
        assert position(terminal, "second-line")[0] < position(terminal, "Metric row 62")[0]
        resize(terminal, 24, 9)
        wait_for(terminal, "Column desk", present=False)
        wait_for(terminal, "second-line")
        resize(terminal, 118, 29)
        wait_for(terminal, "Column desk · Insert")
        wait_for(terminal, "second-line")
        terminal.send("\r")
        wait_for(terminal, "Fixture response.")
        # The streamed reply can arrive before the turn commits. Rewriting
        # the config during that interval invalidates the running turn.
        wait_for(terminal, "Ready")
        assert Fixture.requests[-1]["messages"][-1]["content"] == (
            draft[:8] + "!" + draft[8:] + "\nsecond-line"
        )

        turn(terminal, "/layout desk")
        wait_for(terminal, "Wide desk · Insert")
        turn(terminal, "/layout")
        wait_for(terminal, "Terminal layouts")
        terminal.send("From configuration")
        wait_for(terminal, "Use desk from Lua")
        terminal.send("\x1b[20~")
        wait_for(terminal, "Wide desk · Insert")

        settings = local_settings(port, tool_mode="compatible")
        configure(settings)
        settings["ui"]["presentation"]["components"]["wide-desk"]["text"] = "Reloaded desk · {mode}"
        write_config(Path(journey.arguments[1]), settings)
        turn(terminal, "/reload")
        wait_for(terminal, "Reloaded desk · Insert")
        wait_for(terminal, "Configuration reloaded")

        turn(terminal, "Review the fixture edit.")
        wait_for(terminal, "F2 approvals")
        assert "F2 approvals" in terminal.logfile_read.text().splitlines()[-1]
        terminal.send("\x1bOQ")
        wait_for(terminal, "Review pending | files_replace")
        terminal.sendcontrol("n")
        wait_for(terminal, "F2 approvals", present=False)
        wait_for(terminal, "The tool returned a result.")
        wait_for(terminal, "Ready")
        assert journey.file.read_text() == "Before review.\n"
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    print("Lua grids rearranged live panels across two fallbacks while preserving a draft, scroll and link copying")
