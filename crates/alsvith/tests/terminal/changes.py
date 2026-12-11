"""Scenarios for viewing the workspace's uncommitted changes with /diff."""

import subprocess

from .fixture import turn, wait_for
from .recovery import Journey
from .themes import wait_for_color


def change_journeys(root, port):
    for scenario in (workspace_changes,):
        scenario(root, port)
        print(f"{scenario.__name__} passed in a terminal")


def git(folder, *arguments):
    subprocess.run(
        ["git", "-c", "user.name=Alsvith", "-c", "user.email=alsvith@example.invalid", *arguments],
        cwd=folder, check=True, capture_output=True,
    )


def workspace_changes(root, port):
    journey = Journey(root, "workspace_changes", port)
    journey.env.pop("NO_COLOR", None)
    journey.env["COLORTERM"] = "truecolor"
    with journey.attended("Ask a question") as terminal:
        # Outside a repository the reason stays in the transcript.
        turn(terminal, "/diff")
        wait_for(terminal, "Cannot show changes")
        wait_for(terminal, "Changes not shown")
        wait_for(terminal, "the workspace is not a Git repository")

        git(journey.workspace, "init", "-q")
        git(journey.workspace, "add", "fixture.md")
        git(journey.workspace, "commit", "-q", "-m", "Start")
        turn(terminal, "/diff")
        wait_for(terminal, "No changes in the workspace")

        # Edits and new files show on a page of their own, with added and removed lines colored.
        journey.file.write_text("After review.\n")
        (journey.workspace / "notes.md").write_text("A new note.\n")
        turn(terminal, "/diff")
        wait_for(terminal, "Changes · 2 files")
        wait_for(terminal, "-Before review.")
        wait_for(terminal, "+A new note.")
        wait_for_color(terminal, "+After review.", "8fd3a2", "fg")
        wait_for_color(terminal, "-Before review.", "f1c27b", "fg")
        terminal.send("\x1b")
        wait_for(terminal, "Changes · 2 files", present=False)
        wait_for(terminal, "Ask a question")
