"""Scenarios for the conversation that the terminal interface opens at launch."""

import json

from .fixture import wait_for
from .recovery import Journey

DOWN = "\x1b[B"


def launch_journeys(root, port):
    for scenario in (reopened_conversations, nothing_to_continue):
        scenario(root, port)
        print(f"{scenario.__name__} passed in a terminal")


def reopened_conversations(root, port):
    journey = Journey(root, "reopened_conversations", port)

    def saved(prompt):
        return json.loads(journey.cli("run", "--json", prompt).stdout.splitlines()[0])["session_id"]

    steps = saved("List the release steps.")
    saved("Start the archive planning discussion.")

    with journey.attended("The Aurora archive pin is 418.", arguments=["--continue"]) as terminal:
        wait_for(terminal, "The release steps are listed.", present=False)

    # The reopened history also restores the model's unfinished list.
    with journey.attended("The release steps are listed.", arguments=["--resume", steps]) as terminal:
        wait_for(terminal, "▸ Build the archive")
        wait_for(terminal, "To-do 1/3")

    with journey.attended("List the release steps.", arguments=["--resume"]) as terminal:
        wait_for(terminal, "Start the archive planning discussion.")
        terminal.send(DOWN + "\r")
        wait_for(terminal, "The release steps are listed.")

    refused = journey.cli("--continue", "run", "Hello.", check=False)
    assert refused.returncode == 2, refused
    assert "alsvth run --resume SESSION" in refused.stderr, refused.stderr


def nothing_to_continue(root, port):
    journey = Journey(root, "nothing_to_continue", port)
    with journey.attended("Ask a question", arguments=["--continue"]) as terminal:
        wait_for(terminal, "No earlier conversation to continue")
