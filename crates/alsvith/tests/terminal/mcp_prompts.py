"""Scenarios for sending an MCP server's prompt as a turn from its slash command."""

from pathlib import Path

from .fixture import Fixture, local_settings, turn, wait_for, write_config
from .recovery import Journey


def mcp_prompt_journeys(root, port):
    for scenario in (prompt_commands, chosen_prompts):
        scenario(root, port)
        print(f"{scenario.__name__} passed in a terminal")


def library(port, **extra):
    return {"url": f"http://127.0.0.1:{port}/mcp-prompts",
            "tools": {"default": "off", "include": ["lookup"]}, **extra}


def prompt_commands(root, port):
    def configure(settings):
        settings["mcp"] = {"library": library(port)}

    journey = Journey(root, "prompt_commands", port, configure)
    shown = journey.cli("mcp", "show", "library").stdout
    assert "/library:review" in shown and "/library:assistant-voice" in shown, shown
    with journey.attended("Ask a question") as terminal:
        terminal.send("/library:re")
        wait_for(terminal, "Review one part of the release · FOCUS [TONE]")
        terminal.sendcontrol("u")

        # Enter completes a command that takes arguments, and a second Enter sends it as it is.
        turn(terminal, "/library:review")
        wait_for(terminal, "> /library:review")
        terminal.send("\r")
        wait_for(terminal, "/library:review was not sent")
        wait_for(terminal, "/library:review needs focus. Usage: /library:review FOCUS [TONE]")

        sent = len(Fixture.requests)
        turn(terminal, "/library:review checklist formal and brief")
        wait_for(terminal, "Fixture response.")
        assert len(Fixture.requests) > sent
        content = Fixture.requests[-1]["messages"][-1]["content"]
        assert content == "Review the release checklist in a formal and brief tone.", content
        wait_for(terminal, "Review the release checklist in a formal and brief tone.")

        turn(terminal, "/library:assistant-voice")
        wait_for(terminal, "/library:assistant-voice was not sent")
        wait_for(terminal, "/library:assistant-voice: the prompt speaks for the assistant")
        assert Fixture.requests[-1]["messages"][-1]["content"] == content


def chosen_prompts(root, port):
    def configure(settings):
        settings["mcp"] = {"library": library(port, prompts={"exclude": ["assistant-voice"]})}

    journey = Journey(root, "chosen_prompts", port, configure)
    shown = journey.cli("mcp", "show", "library").stdout
    assert "/library:review" in shown and "assistant-voice" not in shown, shown
    with journey.attended("Ask a question") as terminal:
        terminal.send("/library:")
        wait_for(terminal, "Review one part of the release")
        wait_for(terminal, "Speaks for the assistant", present=False)
        terminal.sendcontrol("u")

    invalid = local_settings(port, tool_mode="compatible")
    invalid["mcp"] = {"library": library(port, prompts={"include": ["bad name"]})}
    write_config(Path(journey.arguments[1]), invalid)
    result = journey.cli("config", "check", check=False)
    assert result.returncode == 2 and 'invalid prompt name "bad name" in prompts.include' in result.stderr, result.stderr
