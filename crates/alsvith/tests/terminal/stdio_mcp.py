import json
import os
from pathlib import Path
import subprocess
import sys

import pexpect

from .background import wait_for_value
from .fixture import BINARY, Display, Fixture, local_settings, turn, wait_for, write_config


def process_tree_stopped(row):
    if not sys.platform.startswith("linux"):
        return True
    for pid in (row["pid"], row["helper"]):
        try:
            state = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0]
        except (FileNotFoundError, ProcessLookupError):
            continue
        if state not in ("Z", "X"):
            return False
    return True


def stdio_connections(root, port):
    folder = root / "stdio-mcp"
    workspace = folder / "work"
    cwd = workspace / "local folder"
    cwd.mkdir(parents=True)
    log = folder / "server.jsonl"
    config = folder / "config.lua"
    fixture = Path(__file__).with_name("stdio_server.py").resolve()
    settings = local_settings(port, tool_mode="compatible")
    settings["mcp"] = {
        "fixture": {
            "command": [sys.executable, str(fixture), str(log), "literal & $argv"],
            "cwd": "local folder",
            "env": {"MCP_MODE": "test"},
            "env_vars": ["MCP_TEST_PASS"],
            "env_credentials": {"MCP_TOKEN": "env:MCP_TEST_REF"},
            "tools": {"default": "on", "include": ["ignored"], "exclude": ["ignored"]},
            "tool_timeout_sec": 1,
        },
        "bad": {
            "command": [str(folder / "missing-program")],
        },
        "stall": {
            "command": [sys.executable, str(fixture), str(log), "stall"],
            "startup_timeout_sec": 1,
        },
    }
    settings["policies"] = {"read-local": {"mcp": {"fixture": {"tools": {"lookup": "allow"}}}}}
    write_config(config, settings)
    args = ["--config", str(config), "--data-dir", str(folder / "data"),
            "--workspace", str(workspace)]
    env = {key: value for key, value in os.environ.items() if not key.startswith("ALSVITH_")}
    env.update(TERM="xterm-256color", MCP_TEST_PASS="pass-through", MCP_TEST_REF="fixture-credential",
               MCP_TEST_HIDDEN="hide-me")

    def events():
        return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []

    def started(marker="literal & $argv"):
        return [row for row in events() if row.get("marker") == marker]

    listing = subprocess.check_output([BINARY, *args, "mcp", "list", "--json"], env=env,
                                      text=True, timeout=12)
    servers = {row["id"]: row for row in json.loads(listing)}
    assert servers["fixture"]["transport"] == "stdio"
    assert servers["fixture"]["allowed_tools"] == ["lookup"]
    assert servers["fixture"]["exposed_tools"] == ["mcp__fixture__lookup"]
    assert "could not start MCP command" in servers["bad"]["error"]
    assert "MCP discovery timed out" in servers["stall"]["error"]
    assert all(value not in listing for value in ("fixture-credential", "hide-me", "literal & $argv"))
    wait_for_value(lambda: all(process_tree_stopped(row) for row in started() + started("stall")))

    with pexpect.spawn(str(BINARY), args, encoding="utf-8", timeout=14,
                       dimensions=(28, 116), env=env) as terminal:
        terminal.logfile_read = Display(116, 28)
        wait_for(terminal, "Ask a question")
        connection = started()[-1]
        assert connection["environment"] and connection["cwd"] == str(cwd)
        pid = connection["pid"]
        before = len(Fixture.requests)
        turn(terminal, "Review the fixture lookup.")
        wait_for(terminal, "Review pending | mcp__fixture__lookup")
        assert not any(row["pid"] == pid and row["method"] == "tools/call" for row in events())
        assert [item["function"]["name"] for item in Fixture.requests[before]["tools"]
                if item["function"]["name"].startswith("mcp__")] == ["mcp__fixture__lookup"]
        terminal.sendcontrol("y")
        wait_for(terminal, "The tool returned a result.")
        wait_for(terminal, "Ready")
        assert "Local MCP receipt." in Fixture.requests[-1]["messages"][-1]["content"]
        assert any(row["pid"] == pid and row["method"] == "response" for row in events())

        before = len(Fixture.requests)
        turn(terminal, "/policy read-local")
        turn(terminal, "Wait for a slow local MCP lookup.")
        wait_for(terminal, "> Wait for a slow local MCP lookup.")
        wait_for(terminal, "read-local |")
        assert len(Fixture.requests) == before
        assert started()[-1]["pid"] == pid
        terminal.send("\r")
        wait_for_value(lambda: any(row["pid"] == pid and row["method"] == "notifications/cancelled"
                                   for row in events()))
        wait_for(terminal, "MCP call timed out. The remote outcome is unknown.")
        wait_for(terminal, "Turn stopped")
        turn(terminal, "/new")
        wait_for(terminal, "Ask a question")
        turn(terminal, "Review the fixture lookup.")
        wait_for(terminal, "The tool returned a result.")
        wait_for(terminal, "Ready")
        assert "Local MCP receipt." in Fixture.requests[-1]["messages"][-1]["content"]

        turn(terminal, "/mcps fixture")
        wait_for(terminal, "Connected · 1 tool · stdio")
        terminal.send(" ")
        wait_for(terminal, "MCP connections updated")
        turn(terminal, "/mcps fixture")
        wait_for(terminal, "Disabled in session")
        terminal.send(" ")
        wait_for(terminal, "MCP connections updated")
        assert started()[-1]["pid"] != pid
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    wait_for_value(lambda: all(process_tree_stopped(row) for row in started() + started("stall")))
    print("stdio MCP negotiated, reviewed a real pipe call, correlated late replies, and stopped its child processes")
