import json
import os
import subprocess

import pexpect

from .fixture import BINARY, Display, Fixture, local_settings, turn, wait_for, write_config


def managed_connections(root, port):
    folder = root / "mcp-management"
    folder.mkdir()
    config = folder / "config.lua"
    settings = local_settings(port, tool_mode="compatible")
    server = {"url": f"http://127.0.0.1:{port}/mcp", "tools": {"default": "off", "include": ["lookup"]}}
    settings["mcp"] = {"fixture": server, "paused": {**server, "enabled": False}}
    write_config(config, settings)
    arguments = ["--config", str(config), "--data-dir", str(folder / "data")]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    def cli(*args):
        return subprocess.check_output([BINARY, *arguments, *args], env=env, text=True, timeout=8)

    def exposed(request):
        return [item["function"]["name"] for item in request.get("tools", [])]

    initial = {entry["id"]: entry for entry in json.loads(cli("mcp", "list", "--json"))}
    assert initial["fixture"]["state"] == "connected"
    assert initial["fixture"]["exposed_tools"] == ["mcp__fixture__lookup"]
    assert initial["paused"]["state"] == "disabled_in_config"
    before = len(Fixture.approved_calls)
    with pexpect.spawn(str(BINARY), [*arguments, "--ask-key"], encoding="utf-8", timeout=12,
                       dimensions=(28, 112), env=env) as terminal:
        terminal.logfile_read = Display(112, 28)
        wait_for(terminal, "API key for this invocation")
        turn(terminal, "synthetic-key-for-local-fixture")
        wait_for(terminal, "Ask a question")
        turn(terminal, "Start an MCP management test.")
        wait_for(terminal, "Ready")
        session_id = cli("sessions", "list").split()[0]

        discoveries = Fixture.mcp_methods.count("server/discover")
        turn(terminal, "/tools")
        wait_for(terminal, "Space toggle")
        terminal.send("mcp__fixture__lookup ")
        wait_for(terminal, "disabled in session")
        terminal.send("\x1b")
        wait_for(terminal, "Space toggle", present=False)
        turn(terminal, "/mcps")
        wait_for(terminal, "Connected · 0 tools")
        assert Fixture.mcp_methods.count("server/discover") == discoveries
        terminal.send("\x1b")
        wait_for(terminal, "MCP servers", present=False)
        turn(terminal, "/tools")
        wait_for(terminal, "Space toggle")
        terminal.send("mcp__fixture__lookup ")
        wait_for(terminal, "review required")
        terminal.send("\x1b")
        wait_for(terminal, "Space toggle", present=False)
        turn(terminal, "/reload")
        wait_for(terminal, "Restart to reload with an ephemeral key")

        turn(terminal, "/mcps")
        wait_for(terminal, "Connected")
        terminal.send("fixture ")
        wait_for(terminal, "MCP connections updated")
        turn(terminal, "/mcps")
        wait_for(terminal, "Disabled in session")
        terminal.send("\x1b")
        wait_for(terminal, "MCP servers", present=False)
        request = len(Fixture.requests)
        turn(terminal, "Review the fixture lookup.")
        wait_for(terminal, "The tool returned a result.")
        wait_for(terminal, "Ready")
        assert "mcp__fixture__lookup" not in exposed(Fixture.requests[request])
        assert len(Fixture.approved_calls) == before

        turn(terminal, "/mcps")
        wait_for(terminal, "Disabled in session")
        terminal.send("fixture ")
        wait_for(terminal, "MCP connections updated")
        request = len(Fixture.requests)
        turn(terminal, "Review the fixture lookup.")
        wait_for(terminal, "Review pending | mcp__fixture__lookup")
        assert "mcp__fixture__lookup" in exposed(Fixture.requests[request])
        assert len(Fixture.approved_calls) == before
        terminal.sendcontrol("y")
        wait_for(terminal, "Ready")
        assert len(Fixture.approved_calls) == before + 1
        assert [line.split()[0] for line in cli("sessions", "list").splitlines()] == [session_id]
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    print("MCP picker disabled a server, reconnected it, and approved its tool without switching conversation")


def profile_connections(root, port):
    folder = root / "profile-mcp"
    folder.mkdir()
    config = folder / "config.lua"
    settings = local_settings(port, tool_mode="compatible")
    settings["mcp"] = {
        "fixture": {
            "url": f"http://127.0.0.1:{port}/mcp",
            "tools": {"default": "off", "include": ["lookup", "ignored"]},
            "headers": {"x-root": "inherited", "x-mode": "root"},
        },
        "shared": {"url": f"http://127.0.0.1:{port}/mcp-shared", "tools": {"default": "off", "include": ["lookup"]}},
    }
    settings["profiles"]["review"] = {
        "extends": "general",
        "policy": "calendar-review",
        "mcp": {
            "fixture": {
                "url": f"http://127.0.0.1:{port}/mcp-profile",
                "headers": {"x-mode": "profile"},
                "header_credentials": {"x-profile-auth": "env:ALSVITH_TEST_MCP_HEADER"},
                "tools": {"exclude": ["ignored"]},
                "startup_timeout_sec": 4,
                "tool_timeout_sec": 6,
            },
            "shared": {"enabled": False},
            "extra": {"url": f"http://127.0.0.1:{port}/mcp-extra", "tools": {"default": "off", "include": ["lookup"]}},
        },
    }
    settings["policies"] = {
        "calendar-review": {"mcp": {"fixture": {"default": "deny", "tools": {"lookup": "allow"}}}},
        "blocked": {"extends": "calendar-review", "integration": "deny"},
    }
    settings["profiles"]["quiet"] = {"extends": "review", "mcp": None}
    settings["profiles"]["blocked"] = {"extends": "review", "policy": "blocked"}
    write_config(config, settings)
    arguments = ["--config", str(config), "--data-dir", str(folder / "data")]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["ALSVITH_TEST_MCP_HEADER"] = "synthetic-profile-value"

    def cli(profile, *args):
        return subprocess.run([BINARY, *arguments, "--profile", profile, *args], env=env,
                              text=True, timeout=12, capture_output=True, check=True)

    before = len(Fixture.mcp_requests)
    listing = cli("review", "mcp", "list", "--json")
    servers = {row["id"]: row for row in json.loads(listing.stdout)}
    assert servers["fixture"]["allowed_tools"] == ["lookup"]
    assert servers["fixture"]["exposed_tools"] == ["mcp__fixture__lookup"]
    assert servers["fixture"]["filter"]["exclude"] == ["ignored"]
    assert servers["fixture"]["startup_timeout_sec"] == 4 and servers["fixture"]["tool_timeout_sec"] == 6
    assert servers["extra"]["state"] == "connected"
    assert servers["shared"]["state"] == "disabled_in_config"
    observed = Fixture.mcp_requests[before:]
    assert {path for path, *_ in observed} == {"/mcp-profile", "/mcp-extra"}
    for path, _, headers in observed:
        if path == "/mcp-profile":
            assert headers["x-root"] == "inherited" and headers["x-mode"] == "profile"
            assert headers["x-profile-auth"] == "synthetic-profile-value"
    assert "synthetic-profile-value" not in listing.stdout + listing.stderr
    source = cli("review", "config", "explain", "profiles.review.mcp.fixture.headers.x-root")
    assert source.stdout.startswith('"inherited"\n')
    root_rule = json.loads(cli("general", "tools", "show", "mcp__fixture__lookup", "--json").stdout)
    assert root_rule["permission"] == "ask"
    automatic = json.loads(cli("review", "tools", "show", "mcp__fixture__lookup", "--json").stdout)
    assert automatic["permission"] == "allow" and not automatic["review_required"]

    attempts = len(Fixture.approved_calls)
    dispatched = cli("review", "run", "--json", "Review the fixture lookup.")
    events = [json.loads(line) for line in dispatched.stdout.splitlines()]
    assert not any(event["event"] == "approval_required" for event in events)
    assert len(Fixture.approved_calls) == attempts + 1
    assert Fixture.mcp_requests[-1][0:2] == ("/mcp-profile", "tools/call")
    assert "mcp__fixture__ignored" not in {
        item["function"]["name"] for item in Fixture.requests[-1].get("tools", [])
    }
    before = len(Fixture.mcp_requests)
    quiet = json.loads(cli("quiet", "mcp", "list", "--json").stdout)
    assert quiet and all(entry["state"] == "disabled_in_config" for entry in quiet)
    blocked = json.loads(cli("blocked", "mcp", "list", "--json").stdout)
    assert all(entry["state"] != "connected" for entry in blocked)
    assert len(Fixture.mcp_requests) == before

    env["TERM"] = "xterm-256color"
    with pexpect.spawn(str(BINARY), [*arguments, "--profile", "review"], encoding="utf-8",
                       timeout=12, dimensions=(28, 112), env=env) as terminal:
        terminal.logfile_read = Display(112, 28)
        wait_for(terminal, "Ask a question")
        turn(terminal, "Start a conversation under the review preset.")
        wait_for(terminal, "Fixture response.")
        wait_for(terminal, "Ready")
        before = len(Fixture.mcp_requests)
        turn(terminal, "/mcps shared")
        wait_for(terminal, "Disabled in Lua")
        terminal.send(" ")
        wait_for(terminal, "MCP connections updated")
        assert any(path == "/mcp-shared" for path, *_ in Fixture.mcp_requests[before:])
        turn(terminal, "/mcps shared")
        wait_for(terminal, "Connected · 1 tool")
        terminal.send("\x1b")
        wait_for(terminal, "MCP servers", present=False)
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    print("MCP profile overrides changed discovery, headers, tool filter and approvals without connecting disabled servers")
