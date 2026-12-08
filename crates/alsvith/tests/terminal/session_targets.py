from copy import deepcopy
import json
from pathlib import Path
import subprocess
import threading

import pexpect

from .fixture import BINARY, Display, Fixture, connection, turn, wait_for, write_config
from .recovery import Journey, kill_owner, provider
from .session_presets import quit_terminal


STUDIO_REPLY = "Studio notebook recorded."
DEFAULT_REPLY = "Default notebook recorded."
STUDIO_FILE = "Studio room is available Thursday at noon."
DEFAULT_FILE = "Default room is available Friday at noon."
RECOVERY_PROMPT = "Recover the saved studio notes."


class App:
    def __init__(self, journey):
        self.args = [str(BINARY), *journey.arguments[:-2]]
        self.env = journey.env

    def cli(self, *args, check=True):
        result = subprocess.run([*self.args, *args], env=self.env, text=True,
                                capture_output=True, timeout=12)
        if check:
            assert result.returncode == 0, result.stderr
        return result

    def tty(self, *args):
        terminal = pexpect.spawn(self.args[0], [*self.args[1:], *args], env=self.env,
                                 dimensions=(29, 118), encoding="utf-8", timeout=12)
        terminal.logfile_read = Display(118, 29)
        return terminal

    def start(self, title, *options):
        response = self.cli(*options, "run", "--json", title)
        return json.loads(response.stdout.splitlines()[0])["session_id"]

    def preset(self, session):
        return json.loads(self.cli("sessions", "preset", session, "--json").stdout)


def send_with_file(terminal, session, previous, prompt):
    turn(terminal, f"/resume {session}")
    wait_for(terminal, previous)
    wait_for(terminal, "Resumed conversation")
    turn(terminal, "/attach fixture.md")
    wait_for(terminal, "fixture.md")
    turn(terminal, prompt)
    wait_for(terminal, prompt)
    wait_for(terminal, "Ready")


def session_targets(root):
    configured = {}
    recovering = threading.Event()
    release = threading.Event()

    class DefaultProvider(Fixture):
        requests = []
        mcp_methods = []
        mcp_requests = []
        approved_calls = []

        def send_chat_reply(self, request):
            self.chat_choice({"content": DEFAULT_REPLY})

    class StudioProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            if request["messages"][-1]["content"] == RECOVERY_PROMPT and not recovering.is_set():
                recovering.set()
                release.wait(timeout=12)
                return
            self.chat_choice({"content": STUDIO_REPLY})

    with provider(DefaultProvider) as primary, provider(StudioProvider) as studio:
        def configure(settings):
            settings["providers"]["studio"] = connection(studio.server_port, model="published-model")
            settings["mcp"] = {
                "guard": {"url": f"http://127.0.0.1:{primary.server_port}/mcp-studio",
                          "enabled": False},
            }
            settings["profiles"]["studio"] = {
                "extends": "general", "provider": "studio",
                "mcp": {"guard": {"enabled": True}},
            }
            configured.update(deepcopy(settings))

        journey = Journey(root, "resume-original-target", primary.server_port, configure)
        app = App(journey)
        journey.file.write_text(STUDIO_FILE + "\n")
        default_folder = journey.workspace.parent / "default-folder"
        default_folder.mkdir()
        (default_folder / "fixture.md").write_text(DEFAULT_FILE + "\n")
        local_id = app.start("Prepare the default notebook.", "--workspace", str(default_folder))
        studio_id = app.start("Prepare the studio notebook.", "--workspace", str(journey.workspace),
                              "--profile", "studio", "--model", "catalog-model", "--share-workspace")
        target = {
            "connection": "studio", "model": "catalog-model",
            "workspace": str(journey.workspace), "share_workspace": True,
        }
        assert app.preset(studio_id)["target"] == target
        assert StudioProvider.requests[-1]["model"] == "catalog-model"

        before = len(DefaultProvider.requests)
        app.cli("run", "--resume", studio_id, "Continue the studio notebook from the CLI.")
        assert StudioProvider.requests[-1]["model"] == "catalog-model"
        assert len(DefaultProvider.requests) == before

        with app.tty() as terminal:
            wait_for(terminal, "Ask a question")
            send_with_file(terminal, studio_id, STUDIO_REPLY, "Summarize the studio file.")
            assert STUDIO_FILE in json.dumps(StudioProvider.requests[-1]["messages"])
            assert StudioProvider.requests[-1]["model"] == "catalog-model"
            assert len(DefaultProvider.requests) == before
            send_with_file(terminal, local_id, DEFAULT_REPLY, "Summarize the default file.")
            transcript = json.dumps(DefaultProvider.requests[-1]["messages"])
            assert DEFAULT_FILE in transcript and STUDIO_FILE not in transcript
            send_with_file(terminal, studio_id, STUDIO_REPLY, "Return to the studio file.")
            assert STUDIO_FILE in json.dumps(StudioProvider.requests[-1]["messages"])
            assert StudioProvider.requests[-1]["model"] == "catalog-model"
            quit_terminal(terminal)

        branch = app.cli("sessions", "branch", studio_id).stdout.strip()
        assert app.preset(branch)["target"] == target
        app.cli("run", "--resume", branch, "Continue a branch of the studio notebook.")
        assert StudioProvider.requests[-1]["model"] == "catalog-model"
        verify_queue_targets(app, studio_id, StudioProvider.requests, recovering, release)
        verify_goal_target(app, target)
        print("CLI, terminal, branches, and recovered requests restored the exact saved model and workspace")

        verify_scope_changes(app, journey, studio_id, configured, default_folder, primary.server_port,
                             StudioProvider, DefaultProvider)


def verify_queue_targets(app, session, requests, recovering, release):
    def enqueue(prompt):
        return json.loads(app.cli("run", "--resume", session, "--enqueue", "--json", prompt).stdout)

    def receipt(id):
        return json.loads(app.cli("queue", "show", id, "--json").stdout)

    queued = enqueue("Process the queued studio notebook.")
    app.cli("--profile", "studio", "queue", "run", session)
    assert receipt(queued["request_id"])["status"] == "completed"
    assert requests[-1]["model"] == "catalog-model"

    interrupted = enqueue(RECOVERY_PROMPT)["request_id"]
    try:
        with app.tty("--profile", "studio", "queue", "run", session) as worker:
            assert recovering.wait(timeout=8)
            kill_owner(worker)
        assert receipt(interrupted)["status"] == "interrupted"
        app.cli("--profile", "studio", "queue", "recover", interrupted)
        assert receipt(interrupted)["status"] == "completed"
        attempts = [item["model"] for item in requests if item["messages"][-1]["content"] == RECOVERY_PROMPT]
        assert attempts == ["catalog-model", "catalog-model"]
    finally:
        release.set()


def verify_goal_target(app, target):
    workspace = target["workspace"]
    goal = json.loads(app.cli(
        "--profile", "studio", "--model", "catalog-model", "--workspace", workspace, "--share-workspace",
        "goals", "start", "Review the studio notebook.", "--acceptance", "List the dates.",
        "--paused", "--json",
    ).stdout)
    assert app.preset(goal["id"])["target"] == target
    app.cli("--workspace", workspace, "goals", "assign", goal["id"])
    assert app.preset(goal["id"])["target"] == {
        "connection": "local", "model": "test-model", "workspace": workspace, "share_workspace": False,
    }


def verify_scope_changes(app, journey, session, configured, other_workspace, primary_port,
                         studio, primary):
    def counts():
        return len(studio.requests), len(primary.requests), len(primary.mcp_requests)

    def refuse(*options):
        before = counts()
        result = app.cli(*options, "run", "--resume", session, "Continue after the scope change.", check=False)
        assert result.returncode == 2 and "destination or workspace differs" in result.stderr, result.stderr
        assert counts() == before

    refuse("--connection", "local")
    refuse("--model", "published-model")
    refuse("--workspace", str(other_workspace))
    moved = journey.workspace.with_name("studio-previous-directory")
    journey.workspace.rename(moved)
    journey.workspace.mkdir()
    try:
        refuse()
    finally:
        journey.workspace.rmdir()
        moved.rename(journey.workspace)

    config = Path(journey.arguments[1])
    changed_key = deepcopy(configured)
    changed_key["providers"]["studio"]["credential"] = "env:ALSVITH_TARGET_FIXTURE_KEY"
    app.env["ALSVITH_TARGET_FIXTURE_KEY"] = "temporary-fixture-key"
    write_config(config, changed_key)
    refuse()

    changed = deepcopy(configured)
    changed["providers"]["studio"]["base_url"] = f"http://127.0.0.1:{primary_port}/v1"
    write_config(config, changed)
    refuse()
    before = counts()
    with app.tty() as terminal:
        wait_for(terminal, "Ask a question")
        turn(terminal, f"/resume {session}")
        wait_for(terminal, STUDIO_REPLY)
        wait_for(terminal, "Browse only")
        assert counts() == before
        write_config(config, configured)
        turn(terminal, "/reload")
        wait_for(terminal, "Configuration reloaded")
        turn(terminal, "Continue after restoring the studio connection.")
        wait_for(terminal, "Continue after restoring the studio connection.")
        wait_for(terminal, "Ready")
        quit_terminal(terminal)
    assert len(studio.requests) == before[0] + 1
    assert len(primary.requests) == before[1]
    assert studio.requests[-1]["model"] == "catalog-model"
    print("Explicit mismatches, a replaced directory, a changed key, and a changed endpoint were refused before discovery")
