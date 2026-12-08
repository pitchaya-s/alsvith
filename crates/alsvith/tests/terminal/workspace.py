import os
import time

import pexpect

from .fixture import BINARY, Display, Fixture, local_settings, turn, wait_for, write_config


def large_workspace_source(root, port):
    folder = root / "large-workspace"
    project = folder / "project"
    source_dir = project / "src"
    source_dir.mkdir(parents=True)
    for number in range(7200):
        (source_dir / f"module_{number:05}.txt").write_text("Synthetic product requirements.\n")
    with os.scandir(source_dir) as entries:
        candidate = list(entries)[5700].name
    relative = f"src/{candidate}"
    (project / relative).write_text("Selector audit evidence: route ALPHA-418.\n")
    (source_dir / ".env-private").write_text("This path is excluded from discovery.\n")

    config = folder / "config.lua"
    settings = local_settings(port)
    write_config(config, settings)
    args = ["--config", str(config), "--data-dir", str(folder / "data"), "--workspace", str(project)]
    env = {key: value for key, value in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"
    with pexpect.spawn(str(BINARY), args, env=env, encoding="utf-8", dimensions=(29, 95)) as terminal:
        terminal.logfile_read = Display(95, 29)
        wait_for(terminal, "Ask a question")
        turn(terminal, "/attach")
        wait_for(terminal, "Attach a source")
        terminal.send(".env-private")
        wait_for(terminal, "Search: .env-private")
        wait_for(terminal, "No matching entries")

        obsolete = ".env-private"
        started = time.monotonic()
        terminal.send("\x7f" * len(obsolete) + candidate + "\r")
        wait_for(terminal, "Selected source will go to the active model")
        milliseconds = round(1000 * (time.monotonic() - started))
        turn(terminal, "Summarize the requirements in the selected source.")
        wait_for(terminal, "Fixture response.")
        assert "Selector audit evidence: route ALPHA-418." in Fixture.requests[-1]["messages"][-1]["content"]
        wait_for(terminal, "Ready")
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0

    settings["workspace"] = {"source_scan_limit": 12}
    write_config(config, settings)
    with pexpect.spawn(str(BINARY), args, env=env, encoding="utf-8", dimensions=(29, 95)) as terminal:
        terminal.logfile_read = Display(95, 29)
        wait_for(terminal, "Ask a question")
        turn(terminal, "/attach")
        wait_for(terminal, "Workspace scan limit reached")
        terminal.send("missing-file")
        wait_for(terminal, "No matching entries")
        wait_for(terminal, "Workspace scan limit reached")
        terminal.send("\x1b")
        wait_for(terminal, "Ask a question")
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    print(f"attachment discovery found a late file in 7,200 entries in {milliseconds} ms")
