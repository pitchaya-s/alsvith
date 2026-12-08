from hashlib import sha256
import json
import sqlite3

import pexpect

from .background import wait_for_value
from .fixture import Fixture, local_settings, wait_for, write_config
from .goals import reply, stop_supervisor, wait_for_goal
from .recovery import Journey, kill_owner, provider
from .schedules import events, install, schedule, wait_for_state, workflows
from .workflows import node, workflow_view


class FileMonitorProvider(Fixture):
    requests = []

    def send_chat_reply(self, request):
        assert "Draft a brief monitoring receipt" in request["messages"][-1]["content"]
        assert "private-sample" not in json.dumps(request)
        reply(self, "verify", "Monitoring receipt ready.")


def file_monitor_journeys(root):
    stable_changes_across_restart(root)
    guarded_monitor_paths(root)
    atomic_file_event(root)


def configure_watch(settings, path="notes/agenda.md", **options):
    settings["workflows"] = {"digest": {"tasks": {"brief": {
        "goal": {
            "objective": "Draft a brief monitoring receipt",
            "acceptance": "Record the workflow ran",
            "report_checks": [{"contains": "Monitoring receipt ready."}],
        },
    }}}}
    settings["schedules"] = {"agenda": {
        "workflow": "digest",
        "trigger": {"kind": "file_change", "path": path, "poll_seconds": 1, **options},
        "max_runs": 2,
    }}


def wait_for_event(journey, id, kind):
    return wait_for_value(lambda: events(journey, id, kind))


def pending_file(journey, id, digest):
    def fetch():
        candidate = schedule(journey, id)["file_monitor"]["pending"]
        return candidate if candidate and candidate["sha256"] == digest else None
    return wait_for_value(fetch)


def stable_changes_across_restart(root):
    def configure(settings):
        configure_watch(settings, debounce_seconds=2, changes=["modified", "removed"])

    with provider(FileMonitorProvider) as server:
        FileMonitorProvider.requests.clear()
        journey = Journey(root, "file-monitor-restart", server.server_port, configure)
        path = journey.workspace / "notes" / "agenda.md"
        initial = b"private-sample initial\n"
        changed = b"private-sample agenda update\n"
        initial_digest = sha256(initial).hexdigest()
        changed_digest = sha256(changed).hexdigest()
        installed = install(journey, "agenda")
        id = installed["id"]
        assert install(journey, "agenda")["id"] == id
        assert installed["file_monitor"] == {"baseline_sha256": None, "pending": None}
        assert "watch notes/agenda.md · poll every 1s" in journey.cli("schedules", "templates").stdout
        with journey.tty("queue", "serve") as first:
            wait_for(first, "Queue supervisor ready")
            path.parent.mkdir()
            path.write_bytes(initial)
            created, = wait_for_event(journey, id, "skipped_filter")
            assert created["file"]["change"] == "created" and created["file"]["sha256"] == initial_digest
            assert schedule(journey, id)["file_monitor"]["baseline_sha256"] == initial_digest
            assert not workflows(journey) and not FileMonitorProvider.requests

            transient = b"private-sample temporary draft\n"
            path.write_bytes(transient)
            pending_file(journey, id, sha256(transient).hexdigest())
            path.write_bytes(initial)
            wait_for_value(lambda: schedule(journey, id)["file_monitor"]["pending"] is None)
            assert not events(journey, id, "launched")

            replacement = path.with_suffix(".tmp")
            replacement.write_bytes(changed)
            replacement.replace(path)
            pending = pending_file(journey, id, changed_digest)
            kill_owner(first)
        assert schedule(journey, id)["file_monitor"]["pending"] == pending
        assert not workflows(journey) and not FileMonitorProvider.requests

        with journey.tty("queue", "serve") as restarted:
            wait_for(restarted, "Queue supervisor ready")
            modified, = wait_for_event(journey, id, "launched")
            assert modified["file"] == {
                "path": "notes/agenda.md", "change": "modified",
                "previous_sha256": initial_digest, "sha256": changed_digest,
                "first_seen_ms": pending["first_seen_ms"],
            }
            assert modified["due_ms"] == pending["first_seen_ms"] + 2_000
            goal = node(workflow_view(journey, modified["workflow_run_id"]), "brief")["goal"]["id"]
            wait_for_goal(journey, goal, "completed")
            assert journey.cli("schedules", "history", id).stdout.count("File notes/agenda.md") == 2

            unchanged = schedule(journey, id)["next_due_ms"]
            path.write_bytes(changed)
            wait_for_value(lambda: schedule(journey, id)["next_due_ms"] > unchanged)
            assert len(events(journey, id, "launched")) == 1
            assert len(FileMonitorProvider.requests) == 1

            journey.cli("schedules", "pause", id)
            path.unlink()
            path.parent.rmdir()
            assert schedule(journey, id)["state"] == "paused"
            assert len(events(journey, id, "launched")) == 1
            journey.cli("schedules", "resume", id)
            done = wait_for_state(journey, id, "finished")
            assert done["launches"] == 2 and done["file_monitor"]["baseline_sha256"] is None
            removal, original = events(journey, id, "launched")
            assert original == modified
            assert removal["file"]["change"] == "removed"
            assert removal["file"]["previous_sha256"] == changed_digest and removal["file"]["sha256"] is None
            goal = node(workflow_view(journey, removal["workflow_run_id"]), "brief")["goal"]["id"]
            wait_for_goal(journey, goal, "completed")
            assert len(FileMonitorProvider.requests) == 2
            stop_supervisor(restarted)
    print("File monitoring preserved an edit through restart, ignored reverted and identical changes, handled a filtered creation and detected removal")


def guarded_monitor_paths(root):
    def configure(settings):
        configure_watch(settings, path="agenda.md", debounce_seconds=0)
        settings["policies"] = {
            "allowed": {"workspace_read": "allow"},
            "denied": {"workspace_read": "deny"},
        }
        settings["defaults"] = {"policy": "allowed"}

    with provider(FileMonitorProvider) as server:
        FileMonitorProvider.requests.clear()
        journey = Journey(root, "file-monitor-scope", server.server_port, configure)
        settings_path = journey.workspace.parent / "config.lua"
        settings = local_settings(server.server_port, tool_mode="compatible")
        configure(settings)
        trigger = settings["schedules"]["agenda"]["trigger"]
        trigger["path"] = "../outside"
        write_config(settings_path, settings)
        invalid = journey.cli("config", "check", check=False)
        assert invalid.returncode == 2 and "relative workspace file path" in invalid.stderr
        trigger["path"] = ".env"
        write_config(settings_path, settings)
        protected = journey.cli("schedules", "install", "agenda", check=False)
        assert protected.returncode == 2 and "file policy" in protected.stderr
        trigger["path"] = "agenda.md"
        write_config(settings_path, settings)

        path = journey.workspace / "agenda.md"
        path.write_bytes(b"private-sample baseline")
        denied = journey.cli("--policy", "denied", "schedules", "install", "agenda", check=False)
        assert denied.returncode == 2 and "allow policy for workspace reads" in denied.stderr
        assert json.loads(journey.cli("schedules", "list", "--json").stdout) == []
        id = install(journey, "agenda")["id"]
        with journey.tty("--policy", "denied", "queue", "serve") as wrong:
            wait_for(wrong, "Queue supervisor ready")
            assert "settings changed" in wait_for_state(journey, id, "blocked")["detail"]
            stop_supervisor(wrong)
        assert not workflows(journey) and not FileMonitorProvider.requests

        outside = journey.workspace.parent / "outside"
        outside.write_bytes(b"private-sample outside selected workspace")
        path.unlink()
        path.symlink_to(outside)
        journey.cli("schedules", "resume", id)
        with journey.tty("queue", "serve") as supervisor:
            wait_for(supervisor, "Queue supervisor ready")
            blocked = wait_for_state(journey, id, "blocked")
            assert "monitor workspace file agenda.md" in blocked["detail"], blocked
            assert blocked["file_monitor"]["baseline_sha256"] == sha256(b"private-sample baseline").hexdigest()
            assert not workflows(journey) and not FileMonitorProvider.requests
            stop_supervisor(supervisor)
    print("File-monitor installation refused protected paths and disallowed reads, and polling blocked on changed authority and a symlink")


def atomic_file_event(root):
    def configure(settings):
        configure_watch(settings, path="agenda.md", debounce_seconds=0)
        settings["schedules"]["agenda"]["max_runs"] = 1

    with provider(FileMonitorProvider) as server:
        FileMonitorProvider.requests.clear()
        journey = Journey(root, "file-monitor-transaction", server.server_port, configure)
        path = journey.workspace / "agenda.md"
        path.write_bytes(b"private-sample earlier")
        installed = install(journey, "agenda")
        id = installed["id"]
        path.write_bytes(b"private-sample new")
        database = journey.workspace.parent / "data" / "sessions.sqlite3"
        with sqlite3.connect(database) as db:
            db.executescript("""
                CREATE TRIGGER reject_file_event
                BEFORE INSERT ON schedule_file_events
                BEGIN SELECT RAISE(ABORT, 'injected file event failure'); END;
            """)
        with journey.tty("queue", "serve") as failed:
            wait_for(failed, "Queue supervisor ready")
            failed.expect(pexpect.EOF)
            assert "injected file event failure" in failed.logfile_read.text()
        assert schedule(journey, id)["file_monitor"] == installed["file_monitor"]
        assert not events(journey, id, "launched")
        assert not workflows(journey) and not FileMonitorProvider.requests
        with sqlite3.connect(database) as db:
            db.execute("DROP TRIGGER reject_file_event")
        with journey.tty("queue", "serve") as restarted:
            wait_for(restarted, "Queue supervisor ready")
            assert wait_for_state(journey, id, "finished")["launches"] == 1
            occurrence, = events(journey, id, "launched")
            assert occurrence["file"]["sha256"] == sha256(b"private-sample new").hexdigest()
            goal = node(workflow_view(journey, occurrence["workflow_run_id"]), "brief")["goal"]["id"]
            wait_for_goal(journey, goal, "completed")
            assert len(workflows(journey)) == 1 and len(FileMonitorProvider.requests) == 1
            stop_supervisor(restarted)
    print("File-change admission, history and baseline rolled back together and the change launched once on recovery")
