"""Scenarios that start the terminal with one configuration and check the behavior it changes.

A scenario that depends on Lua settings imports `fixtures/customization/SCENARIO.lua`, which
holds only the settings that scenario checks.
"""

import json
import shutil
import sys
import time
from contextlib import contextmanager
from pathlib import Path

import pexpect

from .fixture import Fixture, connection, turn, wait_for
from .recovery import Journey

CONFIGS = Path(__file__).resolve().parent / "fixtures" / "customization"


def customized(root, port, name):
    """A journey whose configuration imports the Lua file named after the scenario."""
    def configure(settings):
        shutil.copy(CONFIGS / f"{name}.lua", root / name / "scenario.lua")
        settings["imports"] = ["scenario.lua"]

    return Journey(root, name, port, configure)


@contextmanager
def attended(journey, ready, size=(118, 29)):
    """Open the terminal, wait for `ready`, and expect a clean exit after the scenario."""
    journey.cli("config", "check")
    with journey.tty(size=size) as terminal:
        wait_for(terminal, ready)
        yield terminal
        # Allow the reliable settled event to follow any provisional stream.
        time.sleep(0.2)
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0, (terminal.exitstatus, terminal.signalstatus)


def customization_journeys(root, port):
    for scenario in (
        shipped_defaults,
        bare_layout_without_tools,
        vim_normal_mode_keys,
        relevant_memory_notes,
        key_bound_prompt_command,
        sticky_key_submaps,
        external_editor_round_trip,
        completion_hooks,
        command_palette_and_suggestions,
    ):
        scenario(root, port)
        print(f"{scenario.__name__} passed in a terminal")


def shipped_defaults(root, port):
    def configure(settings):
        settings["providers"]["backup"] = connection(port, model="backup-model")
        settings["mcp"] = {"fixture": {
            "url": f"http://127.0.0.1:{port}/mcp",
            "tools": {"default": "off", "include": ["lookup"]},
        }}

    journey = Journey(root, "shipped_defaults", port, configure)
    tool = json.loads(journey.cli("tools", "show", "mcp__fixture__lookup", "--json").stdout)
    assert tool["review_required"] is True
    assert tool["effect"] == "integration"
    assert tool["schema"]["required"] == ["query"]
    assert tool["output_schema"]["properties"]["exists"]["type"] == "boolean"
    with attended(journey, "Ask a question") as terminal:
        terminal.send("/")
        wait_for(terminal, "Down browse")
        terminal.send("arch")
        wait_for(terminal, "Archive the conversation")
        wait_for(terminal, "Find archived conversations")
        terminal.send("\x7f" * len("arch"))
        terminal.send("\x1b[6~" * 10)
        wait_for(terminal, "/tasks")
        terminal.send("mo")
        wait_for(terminal, "Switch models or enter a model ID")
        terminal.send("\x00")
        wait_for(terminal, "> /model ")
        wait_for(terminal, "Switch models or enter a model ID", present=False)
        terminal.send("\x7f" * len("/model "))
        terminal.send("Caf")
        terminal.send("界")
        terminal.send("\x1b[D")
        terminal.send("é")
        terminal.sendcontrol("j")
        turn(terminal, "line two")
        wait_for(terminal, "Fixture response.")
        assert Fixture.requests[-1]["messages"][-1]["content"] == "Café\nline two界"
        turn(terminal, "Review the fixture edit.")
        wait_for(terminal, "Review pending | files_replace")
        wait_for(terminal, "fixture.md")
        assert journey.file.read_text() == "Before review.\n"
        terminal.sendcontrol("y")
        wait_for(terminal, "The tool returned a result.")
        assert journey.file.read_text() == "Changed under review.\n"
        wait_for(terminal, "Ready")
        turn(terminal, "Test malformed lookup input.")
        wait_for(terminal, "The malformed lookup was rejected locally.")
        assert not Fixture.approved_calls
        wait_for(terminal, "Ready")
        turn(terminal, "Review the fixture lookup.")
        wait_for(terminal, "Review pending | mcp__fixture__lookup")
        assert not Fixture.approved_calls
        terminal.sendcontrol("y")
        wait_for(terminal, "Ready")
        assert Fixture.approved_calls[0]["arguments"] == {"query": "Tuesday"}
        turn(terminal, "/branch")
        wait_for(terminal, "Resumed conversation")
        turn(terminal, "/provider")
        wait_for(terminal, "backup-model")
        terminal.send("backup")
        terminal.send("\r")
        wait_for(terminal, "Ask a question")
        turn(terminal, "Use the backup provider.")
        wait_for(terminal, "Fixture response.")
        assert Fixture.requests[-1]["model"] == "backup-model"
        wait_for(terminal, "Ready")
        turn(terminal, "/model")
        wait_for(terminal, "Catalog alternative")
        terminal.send("catalog alternative")
        terminal.send("\r")
        wait_for(terminal, "Ask a question")
        turn(terminal, "Use the discovered model.")
        wait_for(terminal, "Fixture response.")
        assert Fixture.requests[-1]["model"] == "catalog-model"


def bare_layout_without_tools(root, port):
    journey = customized(root, port, "bare_layout_without_tools")
    with attended(journey, "Start with anything.", size=(42, 12)) as terminal:
        assert "F1 palette" not in terminal.logfile_read.text()
        terminal.send("/bra")
        wait_for(terminal, "/branch")
        terminal.send("\x7f" * len("/bra"))
        turn(terminal, "Is this a conversation without tools?")
        wait_for(terminal, "Fixture response.")
        assert Fixture.requests[-1].get("tools", []) == []


def vim_normal_mode_keys(root, port):
    with attended(customized(root, port, "vim_normal_mode_keys"), "Insert") as terminal:
        terminal.send("\x1b")
        time.sleep(0.18)
        wait_for(terminal, "Normal")
        terminal.send("s")
        wait_for(terminal, "Sessions")
        terminal.send("\x1b")
        time.sleep(0.18)


def relevant_memory_notes(root, port):
    with attended(customized(root, port, "relevant_memory_notes"), "Ask a question") as terminal:
        terminal.send("/remX Tuesday | The study group is at 6 pm.")
        terminal.sendcontrol("a")
        terminal.send("\x1b[C" * len("/rem"))
        wait_for(terminal, "Save a note as title | content")
        terminal.send("\x00\r")
        wait_for(terminal, "Saved Tuesday")
        terminal.send("\x1b")
        time.sleep(0.18)
        turn(terminal, "What is happening on Tuesday?")
        wait_for(terminal, "Fixture response.")
        instructions = Fixture.requests[-1]["messages"][0]["content"]
        assert "The study group is at 6 pm." in instructions


def key_bound_prompt_command(root, port):
    with attended(customized(root, port, "key_bound_prompt_command"), "Ask a question") as terminal:
        terminal.sendcontrol("b")
        wait_for(terminal, "Fixture response.")
        assert "write a brief" in Fixture.requests[-1]["messages"][-1]["content"]


def sticky_key_submaps(root, port):
    with attended(customized(root, port, "sticky_key_submaps"), "Ask a question") as terminal:
        terminal.sendcontrol("k")
        wait_for(terminal, "Navigation keys")
        terminal.send("x")
        wait_for(terminal, "> x", present=False)
        terminal.send("p")
        wait_for(terminal, "H Search prompt history")
        terminal.send("\x1b")
        wait_for(terminal, "H Search prompt history", present=False)
        wait_for(terminal, "Navigation keys")
        terminal.send("p")
        wait_for(terminal, "H Search prompt history")
        terminal.send("c")
        wait_for(terminal, "Recipient")
        terminal.send("\x1b")
        wait_for(terminal, "Navigation keys")
        wait_for(terminal, "H Search prompt history", present=False)
        terminal.send("r")
        wait_for(terminal, "Configuration reloaded")
        wait_for(terminal, "Navigation keys", present=False)


def external_editor_round_trip(root, port):
    def configure(settings):
        script = root / "external_editor_round_trip" / "editor.py"
        script.write_text(
            "import os, pathlib, sys\n"
            "assert os.isatty(0) and os.isatty(1)\n"
            "file = pathlib.Path(sys.argv[1])\n"
            "file.write_text(file.read_text() + ' Editor round trip')\n"
        )
        settings["ui"] = {"editor": [sys.executable, str(script)]}

    journey = Journey(root, "external_editor_round_trip", port, configure)
    with attended(journey, "Ask a question") as terminal:
        terminal.send("A draft for the editor.")
        terminal.send("\x1be")
        wait_for(terminal, "Editor round trip")
        terminal.send("\r")
        wait_for(terminal, "Fixture response.")
        sent = Fixture.requests[-1]["messages"][-1]["content"]
        assert sent.startswith("A draft for the editor.") and sent.endswith("Editor round trip"), sent


def completion_hooks(root, port):
    journey = customized(root, port, "completion_hooks")
    with attended(journey, "Ask a question") as terminal:
        turn(terminal, "A slow background task")
        wait_for(terminal, "Waiting for model")
        turn(terminal, "/new")
        wait_for(terminal, "Ask a question")
        turn(terminal, "Release the background task.")
        wait_for(terminal, "Turn settled")
        deadline = time.monotonic() + 8
        while terminal.logfile_read.bells == 0 and time.monotonic() < deadline:
            try:
                terminal.read_nonblocking(size=8192, timeout=0.2)
            except pexpect.TIMEOUT:
                pass
        assert terminal.logfile_read.bells > 0

        config = journey.workspace.parent / "config.lua"
        original = config.read_text().replace("return ", "local settings = ", 1)
        config.write_text(original + '''
settings.ui = { hooks = {{
  on = "run_completed",
  effect = { kind = "script", code = "if then" }
}} }
return settings
''')
        turn(terminal, "/reload")
        wait_for(terminal, "invalid Lua hook")
        turn(terminal, "Use the previous valid hook settings.")
        wait_for(terminal, "Turn settled")
        sent = Fixture.requests[-1]["messages"][-1]["content"]
        assert sent == "Use the previous valid hook settings."

        config.write_text(original + '''
settings.ui = { hooks = {
  { on = "run_completed", effect = { kind = "script", code = "while true do end" } },
  { on = "run_completed", effect = { kind = "script", code = [[
    if event.name == "run_completed" and event.foreground then
      return { action = "notice", text = "Healthy Lua hook ran" }
    end
  ]] } },
} }
return settings
''')
        turn(terminal, "/reload")
        wait_for(terminal, "Configuration reloaded")
        turn(terminal, "Exercise Lua hook failure isolation.")
        wait_for(terminal, "Healthy Lua hook ran")
        sent = Fixture.requests[-1]["messages"][-1]["content"]
        assert sent == "Exercise Lua hook failure isolation."


def command_palette_and_suggestions(root, port):
    journey = customized(root, port, "command_palette_and_suggestions")
    with attended(journey, "Ask a question") as terminal:
        terminal.sendcontrol("p")
        wait_for(terminal, "Commands")
        terminal.send("jobs")
        wait_for(terminal, "Inspect active conversations")
        terminal.send("\x1b")
        time.sleep(0.18)
        terminal.send("/")
        wait_for(terminal, "Alt+J browse")
        terminal.send("\x1bj")
        wait_for(terminal, "2/")
        terminal.send("tasks")
        wait_for(terminal, "No command matches this filter.")
        terminal.send("\x1b")
        wait_for(terminal, "No command matches this filter.", present=False)
        wait_for(terminal, "> /tasks")
        terminal.send("\x7f" * len("tasks"))
        terminal.send("chk-p")
        wait_for(terminal, "/check-plan")
        terminal.send("\r")
        wait_for(terminal, "> /check-plan ")
        terminal.send("\r")
        wait_for(terminal, "The plan alias reached the model.")
        sent = Fixture.requests[-1]["messages"][-1]["content"]
        assert "Identify the open assumptions" in sent
