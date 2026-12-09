"""Scenarios for the list of steps that the model keeps with the to-do tool."""

from .fixture import turn, wait_for
from .recovery import Journey


def todo_journeys(root, port):
    for scenario in (list_in_transcript_and_status, declared_list_appearance):
        scenario(root, port)
        print(f"{scenario.__name__} passed in a terminal")


def list_in_transcript_and_status(root, port):
    journey = Journey(root, "list_in_transcript_and_status", port)
    with journey.attended("Ask a question") as terminal:
        turn(terminal, "List the release steps.")
        wait_for(terminal, "The release steps are listed.")
        wait_for(terminal, "[-] To-do 1 of 3 done | done")
        for row in ("☑ Tag the commit", "▸ Build the archive", "☐ Publish the release notes"):
            wait_for(terminal, row)
        wait_for(terminal, "To-do 1/3")

        turn(terminal, "Finish the release steps.")
        wait_for(terminal, "Every release step is done.")
        wait_for(terminal, "[-] To-do 3 of 3 done | done")
        wait_for(terminal, "☑ Build the archive")
        wait_for(terminal, "To-do 1/3", present=False)


def declared_list_appearance(root, port):
    def configure(settings):
        settings["ui"] = {
            "tools": {"todo_update": "collapsed"},
            "status": {"left": ["todo"], "right": ["model"]},
            "presentation": {
                "renderers": {"todo_update": {"label": "Steps"}},
                "todo": {"in_progress": {"marker": {"text": "now "}}},
            },
        }

    journey = Journey(root, "declared_list_appearance", port, configure)
    with journey.attended("Ask a question") as terminal:
        turn(terminal, "List the release steps.")
        wait_for(terminal, "The release steps are listed.")
        wait_for(terminal, "[+] Steps 1 of 3 done | done")
        wait_for(terminal, "Build the archive", present=False)
        wait_for(terminal, "To-do 1/3 ")

        # Once the reply is saved, focus the transcript, step back to the tool entry, and open it.
        wait_for(terminal, "Ready")
        terminal.sendcontrol("@")
        wait_for(terminal, "> The release steps are listed.")
        terminal.send("k")
        wait_for(terminal, "> [+] Steps 1 of 3 done | done")
        terminal.send("\r")
        wait_for(terminal, "[-] Steps 1 of 3 done | done")
        wait_for(terminal, "now Build the archive")
        wait_for(terminal, "☑ Tag the commit")
