"""Scenarios for viewing the workspace's uncommitted changes with /diff."""

import json
import subprocess
from threading import Event

from .background import wait_for_value
from .fixture import BINARY, Fixture, turn, wait_for
from .goals import stop_supervisor
from .recovery import Journey, kill_owner, provider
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


def code_review_recovery(root):
    captured, release = Event(), Event()

    def user_message(request):
        return next(message["content"] for message in reversed(request["messages"])
                    if message["role"] == "user")

    class Reviewer(Fixture):
        requests = []

        def send_chat_reply(self, request):
            if not captured.is_set():
                captured.set()
                release.wait(timeout=15)
                return
            self.chat_choice({"content": "Review findings are ready."})

    with provider(Reviewer) as server:
        journey = Journey(root, "git-review-recovery", server.server_port)
        try:
            git(journey.workspace, "init", "-q")
            git(journey.workspace, "add", "fixture.md")
            git(journey.workspace, "-c", "commit.gpgsign=false", "commit", "-qm", "Initial commit")
            journey.file.write_text("Captured worktree patch.\n")
            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, "/code-review working Look at the changed line.")
                assert captured.wait(timeout=8), terminal.logfile_read.text()
                session = json.loads(journey.cli("sessions", "list", "--json").stdout)[0]["id"]
                queued, = json.loads(journey.cli("queue", "list", session, "--json").stdout)
                request = queued["request_id"]
                kill_owner(terminal)

            assert journey.receipt(request)["status"] == "interrupted"
            journey.file.write_text("A later working change.\n")
            resumed = journey.cli("queue", "recover", request)
            assert "Review findings are ready." in resumed.stdout
            assert journey.receipt(request)["status"] == "completed"
            expected, recovered = (user_message(item) for item in Reviewer.requests)
            assert "Look at the changed line." in expected and "+Captured worktree patch." in expected
            assert expected == recovered
            assert journey.file.read_text() == "A later working change.\n"

            with journey.tty("queue", "serve", "--listen") as worker:
                try:
                    wait_for(worker, "Control socket")
                    endpoint = journey.workspace.parent / "data" / "control.sock"
                    submission = subprocess.check_output(
                        [BINARY, "--socket", str(endpoint), "code-review", "--commit", "HEAD",
                         "--background", "--json"], env=journey.env, text=True, timeout=8,
                        stderr=subprocess.PIPE,
                    )
                    queued = json.loads(submission)["request_id"]
                    wait_for_value(lambda: journey.receipt(queued)["status"] == "completed")
                    patch = user_message(Reviewer.requests[-1])
                    assert "+Before review." in patch and "A later working change." not in patch
                finally:
                    stop_supervisor(worker)
        finally:
            release.set()
            server.shutdown()
    print("Terminal and socket Git reviews retained the selected scope and recovered the recorded patch")
