import os
from pathlib import Path
import subprocess
import sys

import pexpect

from .fixture import BINARY, Display, Fixture, local_settings, turn, wait_for, write_config


def edit_session_extensions(root, port):
    folder = root / "session-extension-editor"
    folder.mkdir()
    config = folder / "config.lua"
    workspace = folder / "project"
    skill = workspace / "custom-skills" / "session-notes" / "SKILL.md"
    skill.parent.mkdir(parents=True)
    skill.write_text("---\nname: session-notes\ndescription: Draft session notes\n---\n"
                     "Start the notes with the work completed this session.\n")
    skill_source = folder / "skill-edit.lua"
    mcp_source = folder / "mcp-edit.lua"
    write_config(skill_source, {
        "default": "off",
        "include": ["session-notes"],
        "paths": {"workspace": ["custom-skills"]},
    })
    server = {"url": f"http://127.0.0.1:{port}/mcp", "tools": {"default": "off", "include": ["lookup"]}, "enabled": False}
    write_config(mcp_source, {"fixture": {
        **server,
        "url": f"http://127.0.0.1:{port}/mcp-session-edit",
        "enabled": True,
        "headers": {"x-edit": "session"},
        "tool_timeout_sec": 7,
    }})
    editor = folder / "edit.py"
    editor.write_text(
        "from pathlib import Path\n"
        "import sys\n"
        "draft = Path(sys.argv[-1])\n"
        f"root = Path({str(folder)!r})\n"
        "if draft.name == 'skills.lua':\n"
        "    if 'session-notes' in draft.read_text():\n"
        "        draft.write_text('return { default = \"invalid\" }')\n"
        "    else:\n"
        "        draft.write_bytes((root / 'skill-edit.lua').read_bytes())\n"
        "elif draft.name == 'mcp.lua':\n"
        "    draft.write_bytes((root / 'mcp-edit.lua').read_bytes())\n"
        "else:\n"
        "    raise AssertionError(draft.name)\n"
    )
    settings = local_settings(port, tool_mode="compatible")
    settings["policies"] = {"editor-test": {"mcp": {"fixture": {"tools": {"lookup": "allow"}}}}}
    settings["skills"] = {"paths": {"user": []}}
    settings["ui"] = {"editor": [sys.executable, str(editor)]}
    settings["mcp"] = {"fixture": server}
    write_config(config, settings)
    saved = config.read_bytes()
    args = ["--config", str(config), "--data-dir", str(folder / "data"),
            "--workspace", str(workspace)]
    env = {key: value for key, value in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    def sessions():
        return subprocess.check_output([BINARY, *args, "sessions", "list"],
                                       env=env, text=True, timeout=8)

    with pexpect.spawn(str(BINARY), args, encoding="utf-8", timeout=12,
                       dimensions=(28, 116), env=env) as terminal:
        terminal.logfile_read = Display(116, 28)
        wait_for(terminal, "Ask a question")
        turn(terminal, "/skills")
        wait_for(terminal, "Ctrl+E edit")
        terminal.sendcontrol("e")
        wait_for(terminal, "Session skill settings updated")
        turn(terminal, "/skills")
        wait_for(terminal, "session-notes")
        terminal.sendcontrol("e")
        wait_for(terminal, "Session settings rejected")
        wait_for(terminal, "unknown variant")
        terminal.send("\x1b")
        wait_for(terminal, "Session settings rejected", present=False)
        turn(terminal, "/skill session-notes Draft notes for the editor test.")
        wait_for(terminal, "Fixture response.")
        wait_for(terminal, "Ready")
        assert "Start the notes with the work completed this session." in Fixture.requests[-1]["messages"][0]["content"]
        session = sessions().split()[0]

        before = len(Fixture.mcp_requests)
        turn(terminal, "/mcps")
        wait_for(terminal, "Disabled in Lua")
        terminal.sendcontrol("e")
        wait_for(terminal, "MCP connections updated")
        assert any(path == "/mcp-session-edit" and headers["x-edit"] == "session"
                   for path, _, headers in Fixture.mcp_requests[before:])
        turn(terminal, "/mcps fixture")
        wait_for(terminal, "Connected · 1 tool")
        terminal.send("\r")
        wait_for(terminal, "7s per tool")
        terminal.send("\x1b")
        wait_for(terminal, "7s per tool", present=False)
        turn(terminal, "/policy editor-test")
        wait_for(terminal, "editor-test |")
        turn(terminal, "Review the fixture lookup.")
        wait_for(terminal, "The tool returned a result.")
        wait_for(terminal, "Ready")
        assert Fixture.mcp_requests[-1][0:2] == ("/mcp-session-edit", "tools/call")

        turn(terminal, "/profile")
        wait_for(terminal, "Profiles")
        turn(terminal, "general")
        wait_for(terminal, "Profile general loaded")
        turn(terminal, "/mcps")
        wait_for(terminal, "Disabled in Lua")
        terminal.send("\x1b")
        wait_for(terminal, "MCP servers", present=False)
        turn(terminal, "/skill session-notes Test the active profile.")
        wait_for(terminal, "Cannot use skill")
        assert [line.split()[0] for line in sessions().splitlines()] == [session]
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    assert config.read_bytes() == saved
    print("edited and validated session skill and MCP tables through a real terminal editor")
