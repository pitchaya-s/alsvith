"""Scenarios for finding a message in the conversation on screen."""

from .fixture import turn, wait_for
from .recovery import Journey


def find_journeys(root, port):
    for scenario in (find_messages,):
        scenario(root, port)
        print(f"{scenario.__name__} passed in a terminal")


def find_messages(root, port):
    journey = Journey(root, "find_messages", port)
    with journey.attended("Ask a question") as terminal:
        terminal.sendcontrol("f")
        wait_for(terminal, "Find in this conversation")
        wait_for(terminal, "Type words from a message")
        terminal.send("\x1b")
        wait_for(terminal, "Find in this conversation", present=False)

        turn(terminal, "Who coordinates Nimbus?")
        wait_for(terminal, "Mira is the coordinator.")
        # Later turns push the first answer out of view.
        for _ in range(6):
            turn(terminal, "Archive planning discussion.")
            wait_for(terminal, "The quarterly budget is approved.")
        turn(terminal, "When is the Nimbus group meeting?")
        wait_for(terminal, "The reading group meets Tuesday.")
        wait_for(terminal, "Mira is the coordinator.", present=False)

        # A word typed in part matches, and every word must appear.
        terminal.sendcontrol("f")
        wait_for(terminal, "Find in this conversation")
        terminal.send("nimb")
        wait_for(terminal, "You · event")
        wait_for(terminal, "When is the Nimbus group meeting?")
        wait_for(terminal, "Who coordinates Nimbus?")
        terminal.send(" coord")
        wait_for(terminal, "When is the Nimbus group meeting?", present=False)
        terminal.send("\r")
        wait_for(terminal, "Reading saved messages")
        wait_for(terminal, "▎  Who coordinates Nimbus?")
        wait_for(terminal, "Find in this conversation", present=False)
        # The message is selected, and Down steps to the answer after it.
        terminal.send("\x1b[B")
        wait_for(terminal, "Mira is the coordinator.")

        terminal.sendcontrol("f")
        terminal.send("quarterly")
        wait_for(terminal, "Model · event")
        terminal.send("\x1b")
        terminal.send("\x1b[1;5F")
        wait_for(terminal, "The reading group meets Tuesday.")

        # Ctrl+Space returns to the draft, where /find takes the words to look for.
        terminal.send("\x00")
        turn(terminal, "/find zebra")
        wait_for(terminal, "No message in this conversation has these words")
        terminal.send("\x1b")
        wait_for(terminal, "Find in this conversation", present=False)
