"""Scenarios for commands the model leaves running in the background."""

import subprocess
import time

from .fixture import turn, wait_for
from .recovery import Journey


def process_journeys(root, port):
    for scenario in (background_processes,):
        scenario(root, port)
        print(f"{scenario.__name__} passed in a terminal")


def background_processes(root, port):
    def configure(settings):
        settings["policies"] = {"build": {"process": "allow", "process_mode": "workspace"}}
        settings["profiles"]["general"]["policy"] = "build"

    journey = Journey(root, "background_processes", port, configure)
    with journey.attended("Ask a question") as terminal:
        turn(terminal, "/processes")
        wait_for(terminal, "The model has not started background processes in this conversation")

        # The command keeps running after the turn, and the status line counts it.
        turn(terminal, "Start the preview server.")
        wait_for(terminal, "The preview server runs.")
        wait_for(terminal, "1 process")

        turn(terminal, "/processes")
        wait_for(terminal, "Background processes · 1 running")
        wait_for(terminal, "Process 1 · running for")
        wait_for(terminal, "  preview ready")
        terminal.send("\x1b")
        wait_for(terminal, "Background processes · 1 running", present=False)

        turn(terminal, "/stop-process 1")
        wait_for(terminal, "Stopped process 1")
        wait_for(terminal, "1 process", present=False)
        turn(terminal, "/stop-process all")
        wait_for(terminal, "No background process is running")
        turn(terminal, "/processes")
        wait_for(terminal, "Background processes · 0 running")
        wait_for(terminal, "Process 1 · was stopped after")
        terminal.send("\x1b")
        wait_for(terminal, "Background processes · 0 running", present=False)

        # A process that still runs when Alsvith quits stops with it.
        turn(terminal, "Start the preview server.")
        wait_for(terminal, "1 process")
        assert running(SERVER)
    deadline = time.monotonic() + 8
    while running(SERVER):
        assert time.monotonic() < deadline, "the background process outlived Alsvith"
        time.sleep(0.2)


def running(pattern):
    return subprocess.run(["pgrep", "-f", pattern], capture_output=True).returncode == 0


# The sandbox and the command in it, and nothing that only mentions the command.
SERVER = "^/usr/bin/(bwrap|sh) .*echo preview ready"
