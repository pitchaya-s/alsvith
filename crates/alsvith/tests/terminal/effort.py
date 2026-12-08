import json
import os
import subprocess

import pexpect

from .fixture import BINARY, Display, Fixture, local_settings, turn, wait_for, write_config


def reasoning_effort(root, port):
    folder = root / "reasoning-effort"
    folder.mkdir()
    config = folder / "config.lua"
    settings = local_settings(port, model="gpt-6-luna")
    settings["providers"]["local"].update(
        kind="openai_responses", credential="env:ALSVITH_TEST_EFFORT_KEY",
    )
    settings["defaults"] = {"effort": "low"}
    settings["agents"]["general"]["effort"] = "medium"
    write_config(config, settings)
    workspace = folder / "workspace"
    workspace.mkdir()
    (workspace / "report.md").write_text("Friday is confirmed.\n")
    arguments = ["--config", str(config), "--data-dir", str(folder / "data"),
                 "--workspace", str(workspace)]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env.update(TERM="xterm-256color", ALSVITH_TEST_EFFORT_KEY="fixture-key")

    def cli(*args, check=True):
        return subprocess.run(
            [BINARY, *arguments, *args], capture_output=True, text=True,
            env=env, check=check, timeout=8,
        )

    with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                       dimensions=(28, 132), env=env) as terminal:
        terminal.logfile_read = Display(132, 28)
        wait_for(terminal, "Effort medium")
        turn(terminal, "/effort")
        wait_for(terminal, "Reasoning effort")
        wait_for(terminal, "xhigh")
        wait_for(terminal, "max")
        turn(terminal, "high")
        wait_for(terminal, "Reasoning effort set to high")
        before = len(Fixture.requests)
        turn(terminal, "Check the report with high effort.")
        wait_for(terminal, "The report was read.")
        wait_for(terminal, "Ready")
        initial, followup = Fixture.requests[before:]
        assert initial["reasoning"] == followup["reasoning"] == {"effort": "high"}
        assert "Friday is confirmed." in followup["input"][-1]["output"]
        session = cli("sessions", "list").stdout.split()[0]

        turn(terminal, "/effort default")
        wait_for(terminal, "Reasoning effort uses the provider default")
        turn(terminal, "Summarize the follow-up using the provider default.")
        wait_for(terminal, "The effort response is ready.")
        wait_for(terminal, "Ready")
        assert "reasoning" not in Fixture.requests[-1]
        assert cli("sessions", "list").stdout.split()[0] == session
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0

    queue = cli("--effort", "xhigh", "run", "--enqueue", "--json",
                "Keep the queued effort.")
    queued = json.loads(queue.stdout.strip())
    cli("--effort", "default", "queue", "run", queued["session_id"])
    assert Fixture.requests[-1]["reasoning"] == {"effort": "xhigh"}
    unsupported = cli("--effort", "high", "--model", "test-model", "config", "check", check=False)
    assert unsupported.returncode and "does not offer reasoning effort high" in unsupported.stderr
    print("Reasoning effort changed in the same session, reached both Responses calls and survived the queue")
