"""Scenarios for status modules fed by the workspace's Git branch and commands of your own."""

from .fixture import wait_for
from .recovery import Journey


def status_line_journeys(root, port):
    for scenario in (command_modules,):
        scenario(root, port)
        print(f"{scenario.__name__} passed in a terminal")


def command_modules(root, port):
    def configure(settings):
        settings["ui"] = {"status": {
            "left": ["branch", "build"],
            "right": ["checked", "broken"],
            "commands": {
                "build": {"argv": ["sh", "-c", "printf '\\n  build %s  \\nsecond line\\n' \"$(cat state)\""],
                          "interval_seconds": 1},
                "checked": {"argv": ["sh", "-c", "echo \"profile=$ALSVITH_PROFILE\""]},
                "broken": {"argv": ["sh", "-c", "exit 3"]},
            },
        }}

    journey = Journey(root, "command_modules", port, configure)
    (journey.workspace / ".git").mkdir()
    (journey.workspace / ".git" / "HEAD").write_text("ref: refs/heads/feature/status\n")
    (journey.workspace / "state").write_text("passing")
    with journey.attended("Ask a question") as terminal:
        # A command prints its first line that has text, and a failed one says so.
        wait_for(terminal, "feature/status | build passing")
        wait_for(terminal, "profile=general | broken unavailable")
        wait_for(terminal, "second line", present=False)

        # The command runs again after its interval, and the branch is read again.
        (journey.workspace / "state").write_text("failing")
        (journey.workspace / ".git" / "HEAD").write_text("ref: refs/heads/main\n")
        wait_for(terminal, "main | build failing")
