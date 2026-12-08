import json
import os
import subprocess

import pexpect

from .background import wait_for_value
from .fixture import BINARY, Display, Fixture, local_settings, turn, wait_for, write_config
from .recovery import provider


def workspace_defaults(root):
    folder = root / "workspace-defaults"
    alpha, beta = folder / "alpha", folder / "beta"
    for directory in (alpha, beta):
        directory.mkdir(parents=True)
    (alpha / "fixture.md").write_text("Before review.\n")
    (beta / "fixture.md").write_text("Beta notes stay separate.\n")
    config = folder / "config.lua"
    data = folder / "data"
    opts = ["--config", str(config), "--data-dir", str(data)]
    env = dict(os.environ, TERM="xterm-256color")

    def cli(cwd, *args, check=True, config_override=None):
        arguments = ["--config", str(config_override), "--data-dir", str(data)] if config_override else opts
        return subprocess.run(
            [BINARY, *arguments, *args], cwd=cwd, env=env, capture_output=True,
            text=True, timeout=10, check=check,
        )

    def tty(cwd):
        terminal = pexpect.spawn(str(BINARY), opts, cwd=str(cwd), env=env, encoding="utf-8",
                                 timeout=12, dimensions=(29, 118))
        terminal.logfile_read = Display(118, 29)
        return terminal

    class WorkspaceProvider(Fixture):
        requests = []

    with provider(WorkspaceProvider) as model:
        settings = local_settings(model.server_port, tool_mode="compatible")
        settings["ui"] = {"actions": {
            "all-sessions": {"action": "sessions.open", "args": {"list_scope": "global"},
                             "label": "Browse all workspaces"},
            "work-tasks": {"action": "tasks.open", "args": {"list_scope": "workspace"},
                           "label": "Inspect work in this workspace"},
            "all-tasks": {"action": "tasks.open", "args": {"list_scope": "global"},
                          "label": "Inspect work in all workspaces"},
        }}
        write_config(config, settings)
        beta_session = json.loads(cli(beta, "run", "--json", "Workshop marker from beta.")
                                  .stdout.splitlines()[0])["session_id"]
        personal = json.loads(cli(alpha, "--no-workspace", "run", "--json", "Personal workshop marker.")
                               .stdout.splitlines()[0])["session_id"]

        with tty(alpha) as terminal:
            wait_for(terminal, "Workspace enabled")
            turn(terminal, "Review the fixture edit.")
            wait_for(terminal, "Review pending | files_replace")
            terminal.sendcontrol("y")
            wait_for(terminal, "Ready")
            assert (alpha / "fixture.md").read_text() == "Changed under review.\n"
            assert (beta / "fixture.md").read_text() == "Beta notes stay separate.\n"
            alpha_session = cli(alpha, "sessions", "list").stdout.split()[0]

            def background(path, prompt):
                return json.loads(cli(path, "run", "--background", "--json", prompt).stdout)

            alpha_task = background(alpha, "Workshop archive from alpha.")
            beta_task = background(beta, "Workshop archive from beta.")
            turn(terminal, "/tasks")
            wait_for(terminal, "Tasks")
            assert "Workshop archive from" not in terminal.logfile_read.text()
            terminal.send("\x1b")
            wait_for(terminal, "Search:", present=False)

            turn(terminal, "/work-tasks")
            wait_for(terminal, "Workshop archive from alpha.")
            assert "Workshop archive from beta." not in terminal.logfile_read.text()
            terminal.send("\x1b")
            wait_for(terminal, "Search:", present=False)

            turn(terminal, "/all-tasks Workshop archive from beta")
            wait_for(terminal, "> Workshop archive from beta.")
            terminal.sendcontrol("x")
            wait_for_value(lambda: json.loads(cli(beta, "queue", "show", beta_task["request_id"], "--json")
                                             .stdout)["status"] == "cancelled")
            assert json.loads(cli(alpha, "queue", "show", alpha_task["request_id"], "--json")
                              .stdout)["status"] == "queued"
            terminal.send("\x1b")
            wait_for(terminal, "Search:", present=False)

            turn(terminal, "/sessions")
            wait_for(terminal, "Workshop archive from alpha.")
            assert "Workshop marker from beta." not in terminal.logfile_read.text()
            assert "Personal workshop marker." not in terminal.logfile_read.text()
            terminal.send("\x1b")
            wait_for(terminal, "Search:", present=False)
            turn(terminal, "/all-sessions Workshop marker from beta")
            wait_for(terminal, "> Workshop marker from beta.")
            terminal.send("\r")
            wait_for(terminal, "Resumed conversation")
            assert "| beta |" in terminal.logfile_read.text()
            terminal.sendcontrol("d")
            terminal.expect(pexpect.EOF)

        scoped = cli(alpha, "sessions", "list").stdout
        assert alpha_session in scoped and beta_session not in scoped and personal not in scoped
        everything = cli(alpha, "sessions", "list", "--all").stdout
        assert all(session in everything for session in (alpha_session, beta_session, personal))
        query = ("sessions", "search", "workshop marker", "--messages", "--json")
        assert json.loads(cli(alpha, *query).stdout) == []
        found = json.loads(cli(alpha, *query, "--all").stdout)
        assert {hit["session_id"] for hit in found} == {beta_session, personal}
        assert personal in cli(alpha, "--no-workspace", "sessions", "list").stdout

        original = json.loads(cli(beta, "sessions", "preset", alpha_session, "--json").stdout)
        assert original["target"]["workspace"] == str(alpha)
        cli(beta, "run", "--resume", alpha_session, "--attach", "fixture.md", "Verify the original file.")
        sent = json.dumps(WorkspaceProvider.requests[-1]["messages"])
        assert "Changed under review." in sent and "Beta notes stay separate." not in sent
        mismatch = cli(beta, "--workspace", str(beta), "run", "--resume", alpha_session, "Invalid workspace.",
                       check=False)
        assert mismatch.returncode != 0 and "workspace differs" in mismatch.stderr

        configured = folder / "configured.lua"
        settings["workspace"] = {"root": str(beta), "list_scope": "global", "share": False}
        settings["providers"]["local"]["base_url"] = "https://model.example.invalid/v1"
        write_config(configured, settings)
        tool = ("tools", "show", "files_replace", "--json")
        restricted = json.loads(cli(alpha, *tool, config_override=configured).stdout)
        assert restricted["blocked"] == "workspace_sharing"
        enabled = json.loads(cli(alpha, "--share-workspace", *tool, config_override=configured).stdout)
        assert not enabled.get("blocked") and enabled["review_required"]
        assert beta_session in cli(alpha, "sessions", "list", config_override=configured).stdout
        settings["workspace"] = {"root": False}
        write_config(configured, settings)
        blocked = json.loads(cli(alpha, *tool, config_override=configured).stdout)
        assert blocked["blocked"] == "workspace"
        model.shutdown()
    print("Launch-directory tools edited only the active workspace, scope pickers filtered real tasks and histories, and resume kept the saved root")
