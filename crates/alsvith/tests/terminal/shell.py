"""Scenarios for running a command of the user's own from the composer."""

from .fixture import Fixture, turn, wait_for
from .recovery import Journey


def shell_journeys(root, port):
    for scenario in (commands_from_the_composer, declared_shell, shell_turned_off):
        scenario(root, port)
        print(f"{scenario.__name__} passed in a terminal")


def commands_from_the_composer(root, port):
    journey = Journey(root, "commands_from_the_composer", port)
    with journey.attended("Ask a question") as terminal:
        requests = len(Fixture.requests)
        terminal.send("!echo shell-ran; pwd\r")
        wait_for(terminal, "shell-ran")
        wait_for(terminal, str(journey.workspace))
        wait_for(terminal, "[Command finished] Press Enter to return to Alsvith")
        terminal.send("\r")
        wait_for(terminal, "Ask a question")
        wait_for(terminal, "Command finished")

        terminal.send("!exit 3\r")
        wait_for(terminal, "[Command exited with status 3] Press Enter to return to Alsvith")
        terminal.send("\r")
        wait_for(terminal, "Command exited with status 3")

        terminal.send("/shell echo from-the-slash-command\r")
        wait_for(terminal, "from-the-slash-command")
        terminal.send("\r")
        wait_for(terminal, "Command finished")

        terminal.send("!\r")
        wait_for(terminal, "Type a command after !")
        terminal.sendcontrol("u")

        # The commands stayed on this machine, and the conversation still works afterward.
        assert len(Fixture.requests) == requests
        turn(terminal, "Hello after the shell.")
        wait_for(terminal, "Fixture response.")
        assert Fixture.requests[-1]["messages"][-1]["content"].strip() == "Hello after the shell."


def declared_shell(root, port):
    def configure(settings):
        settings["ui"] = {"shell": {"prefix": "$", "command": ["sh", "-c"], "pause": False}}

    journey = Journey(root, "declared_shell", port, configure)
    with journey.attended("Ask a question") as terminal:
        terminal.send("$printf made > made-by-shell.txt\r")
        wait_for(terminal, "Command finished")
        assert (journey.workspace / "made-by-shell.txt").read_text() == "made"

        # Ctrl+C belongs to the command. The conversation is still there afterward.
        terminal.send("$echo started; sleep 30\r")
        wait_for(terminal, "started")
        terminal.sendintr()
        wait_for(terminal, "Command was stopped by a signal")
        # The shipped prefix is ordinary text once another one is configured.
        turn(terminal, "!echo not a command")
        wait_for(terminal, "Fixture response.")
        assert Fixture.requests[-1]["messages"][-1]["content"].strip() == "!echo not a command"


def shell_turned_off(root, port):
    def configure(settings):
        settings["ui"] = {"shell": {"enabled": False}}

    journey = Journey(root, "shell_turned_off", port, configure)
    with journey.attended("Ask a question") as terminal:
        turn(terminal, "!echo stays a prompt")
        wait_for(terminal, "Fixture response.")
        assert Fixture.requests[-1]["messages"][-1]["content"].strip() == "!echo stays a prompt"
        terminal.send("/shell echo no\r")
        wait_for(terminal, "Shell commands are turned off")
