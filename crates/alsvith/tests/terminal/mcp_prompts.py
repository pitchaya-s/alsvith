"""Scenarios for an MCP server's prompts as slash commands and its resources as mentions."""

import re
from pathlib import Path

import pexpect

from .fixture import Fixture, local_settings, turn, wait_for, wait_until, write_config
from .recovery import Journey


def mcp_prompt_journeys(root, port):
    for scenario in (prompt_commands, chosen_prompts, resource_mentions, resources_turned_off):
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


def resource_mentions(root, port):
    def configure(settings):
        settings["mcp"] = {"library": library(port)}

    journey = Journey(root, "resource_mentions", port, configure)
    shown = journey.cli("mcp", "show", "library").stdout
    assert "@library:plan" in shown and "@library:logo" in shown, shown
    with journey.attended("Ask a question") as terminal:
        terminal.send("Compare @library:pl")
        wait_for(terminal, "The release plan")
        terminal.send("\t")
        wait_for(terminal, "> Compare [@library:plan +2 lines]")
        wait_for(terminal, "@library:plan is in the draft")

        # A resource without a description shows its address, and one that is not text is refused.
        terminal.send("@library:lo")
        wait_for(terminal, "file:///library/logo.png")
        terminal.send("\t")
        wait_for(terminal, "@library:logo was not read")
        wait_for(terminal, "@library:logo: the resource is not text")

        sent = len(Fixture.requests)
        terminal.send("with the notes\r")
        wait_until(terminal, lambda: len(Fixture.requests) > sent, "the turn with the resource")
        content = Fixture.requests[-1]["messages"][-1]["content"]
        assert content.startswith(
            "Compare Contents of the MCP resource file:///library/plan.md from library:\n"
            "Ship the release on Friday.\nTell the team.\n with the notes"), content

        terminal.send("/mcps\r")
        wait_for(terminal, "2 prompts · 2 resources")
        terminal.send("\r")
        wait_for(terminal, "MCP · library")
        listed = re.compile(r"Resources\s+@library:logo\s+@library:plan")
        wait_until(terminal, lambda: listed.search(terminal.logfile_read.text()), "the resource list")
        terminal.send("\x1b")


def resources_turned_off(root, port):
    def configure(settings):
        settings["mcp"] = {"library": library(port)}
        settings["ui"] = {"mentions": {"mcp_resources": False}}

    journey = Journey(root, "resources_turned_off", port, configure)
    with journey.attended("Ask a question") as terminal:
        terminal.send("@library:pl")
        wait_for(terminal, "> @library:pl")
        # The first search would list the resource. Read the screen for a while to be sure.
        terminal.expect(pexpect.TIMEOUT, timeout=1.5)
        assert "The release plan" not in terminal.logfile_read.text()
        terminal.sendcontrol("u")

    settings = local_settings(port, tool_mode="compatible")
    settings["mcp"] = {"library": library(port, resources=False)}
    write_config(Path(journey.arguments[1]), settings)
    shown = journey.cli("mcp", "show", "library").stdout
    assert "/library:review" in shown and "@library:" not in shown, shown
