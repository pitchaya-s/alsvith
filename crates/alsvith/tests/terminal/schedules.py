from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
import json
import sqlite3
from threading import Event

import pexpect

from .background import wait_for_value
from .fixture import Fixture, connection, local_settings, wait_for, write_config
from .goals import reply, stop_supervisor, wait_for_goal
from .recovery import Journey, kill_owner, provider
from .workflows import node, workflow_view


def schedule_journeys(root):
    saved_workflow_and_workers(root)
    timing_and_overlap(root)
    atomic_occurrence(root)
    capacity_and_admission(root)


def iso_time(seconds_from_now):
    return (datetime.now(timezone.utc) + timedelta(seconds=seconds_from_now)).isoformat(
        timespec="seconds",
    )


def schedule(journey, id):
    return json.loads(journey.cli("schedules", "show", id, "--json").stdout)


def wait_for_state(journey, id, state):
    def fetch():
        saved = schedule(journey, id)
        return saved if saved["state"] == state else None
    return wait_for_value(fetch)


def history(journey, id):
    return json.loads(journey.cli("schedules", "history", id, "--json").stdout)


def events(journey, id, kind):
    return [event for event in history(journey, id) if event["kind"] == kind]


def install(journey, name, *flags):
    return json.loads(journey.cli("schedules", "install", name, "--json", *flags).stdout)


def workflows(journey):
    return json.loads(journey.cli("workflows", "list", "--json").stdout)


def write_settings(journey, configure, port):
    settings = local_settings(port, tool_mode="compatible")
    configure(settings)
    write_config(journey.workspace.parent / "config.lua", settings)
    return settings


def workflow(settings, profile=None):
    task = {
        "goal": {
            "objective": "Summarize {{topic}} in {{count}} bullets",
            "acceptance": "Compare the summary to the notes",
            "total_tokens": 16384,
        },
    }
    if profile:
        task["profile"] = profile
    settings["workflows"] = {"digest": {
        "inputs": {"topic": {"type": "string"}, "count": {"type": "integer", "default": 3}},
        "limits": {"total_tokens": 16384},
        "tasks": {"brief": task},
    }}


class ScheduledProvider(Fixture):
    requests = []

    def send_chat_reply(self, request):
        reply(self, "verify", "The scheduled brief is ready for review.")


def saved_workflow_and_workers(root):
    at = iso_time(-90)

    def configure(settings):
        settings["providers"]["reader"] = connection(
            port, model="scheduled-reader", tool_mode="compatible",
        )
        settings["profiles"]["reader"] = {
            "agent": "reader",
            "provider": "reader",
        }
        settings["agents"]["reader"] = {"instructions": "Use the verified notes."}
        workflow(settings, "reader")
        settings["schedules"] = {"weekly-digest": {
            "workflow": "digest",
            "inputs": {"topic": "Workshop", "count": 4},
            "trigger": {"kind": "once", "at": at},
        }}

    with provider(ScheduledProvider) as server:
        port = server.server_port
        ScheduledProvider.requests.clear()
        journey = Journey(root, "schedule-binding", port, configure)
        journey.cli("config", "check")
        assert "weekly-digest · digest · once at" in journey.cli("schedules", "templates").stdout
        with ThreadPoolExecutor(max_workers=2) as attempts:
            first, duplicate = attempts.map(
                lambda _: install(journey, "weekly-digest", "--paused"), range(2),
            )
        assert first == duplicate and first["state"] == "paused", (first, duplicate)
        id = first["id"]
        assert len(history(journey, id)) == 1 and not workflows(journey)
        with journey.tty("queue", "serve") as supervisor:
            wait_for(supervisor, "Queue supervisor ready")
            assert schedule(journey, id)["state"] == "paused"
            journey.cli("schedules", "resume", id)
            blocked = wait_for_state(journey, id, "blocked")
            assert 'with worker "reader"' in blocked["detail"], blocked
            assert not ScheduledProvider.requests and not workflows(journey)
            kill_owner(supervisor)

        def change_worker(settings):
            configure(settings)
            settings["agents"]["reader"]["instructions"] = "Use a different instruction."

        write_settings(journey, change_worker, port)
        with journey.tty("queue", "serve", "--worker", "reader") as supervisor:
            wait_for(supervisor, "Queue worker · reader")
            journey.cli("schedules", "resume", id)
            blocked = wait_for_state(journey, id, "blocked")
            assert "settings changed" in blocked["detail"], blocked
            assert not ScheduledProvider.requests and not workflows(journey)
            stop_supervisor(supervisor)

        def change_template(settings):
            configure(settings)
            settings["workflows"]["digest"]["tasks"]["brief"]["goal"]["objective"] = "New draft for {{topic}}"

        write_settings(journey, change_template, port)
        refused = journey.cli("schedules", "install", "weekly-digest", check=False)
        assert refused.returncode == 2 and "--replace" in refused.stderr, refused.stderr
        with journey.tty("queue", "serve", "--worker", "reader") as supervisor:
            wait_for(supervisor, "Queue worker · reader")
            journey.cli("schedules", "resume", id)
            done = wait_for_state(journey, id, "finished")
            assert (done["launches"], done["next_due_ms"]) == (1, None), done
            launched, = events(journey, id, "launched")
            run = launched["workflow_run_id"]
            view = workflow_view(journey, run)
            goal = node(view, "brief")["goal"]
            assert goal["spec"]["objective"] == "Summarize Workshop in 4 bullets", goal
            wait_for_goal(journey, goal["id"], "awaiting_verification")
            assert len(ScheduledProvider.requests) == 1
            assert ScheduledProvider.requests[0]["model"] == "scheduled-reader"
            assert "Summarize Workshop in 4 bullets" in json.dumps(ScheduledProvider.requests)
            journey.cli("goals", "complete", goal["id"], "--evidence", "Compared the summary")
            assert workflow_view(journey, run)["status"] == "completed"
            kill_owner(supervisor)
        with journey.tty("queue", "serve", "--worker", "reader") as supervisor:
            wait_for(supervisor, "Queue worker · reader")
            assert [item["id"] for item in workflows(journey)] == [run]
            assert [item["workflow_run_id"] for item in events(journey, id, "launched")] == [run]
            assert len(ScheduledProvider.requests) == 1
            stop_supervisor(supervisor)

        replacement = install(journey, "weekly-digest", "--replace", "--paused")
        assert replacement["id"] != id and replacement["state"] == "paused", replacement
        assert install(journey, "weekly-digest", "--replace")["id"] == replacement["id"]
        assert schedule(journey, id)["state"] == "finished"
        journey.cli("schedules", "cancel", replacement["id"])
        assert schedule(journey, replacement["id"])["state"] == "cancelled"
        assert len(workflows(journey)) == 1
        for problem, error in [
            ({"inputs": {"topic": "Workshop", "count": "4"}}, "expected a Integer input"),
            ({"trigger": {"kind": "cron", "expression": "0 * * * *", "timezone": "Wrong/City"}}, "unknown IANA time zone"),
            ({"trigger": {"kind": "cron", "expression": "0 90 * * *"}}, "invalid cron expression"),
            ({"trigger": {"kind": "interval", "seconds": 0}}, "at least one second"),
        ]:
            baseline = local_settings(port, tool_mode="compatible")
            configure(baseline)
            baseline["schedules"]["weekly-digest"].update(problem)
            write_config(journey.workspace.parent / "config.lua", baseline)
            failed = journey.cli("config", "check", check=False)
            assert failed.returncode == 2 and error in failed.stderr, failed.stderr
    print("Scheduled workflow held on missing or altered worker settings, kept its original Lua plan, and launched once through restart")


def timing_and_overlap(root):
    at = iso_time(-120)

    def configure(settings):
        workflow(settings)
        settings["schedules"] = {
            "stale": {
                "workflow": "digest", "inputs": {"topic": "Discarded reminder"},
                "trigger": {"kind": "once", "at": at},
                "missed": "skip", "grace_seconds": 3,
            },
            "interval": {
                "workflow": "digest", "inputs": {"topic": "Interval digest"},
                "trigger": {"kind": "interval", "seconds": 1, "start_at": at},
                "max_runs": 2,
            },
            "cron": {
                "workflow": "digest", "inputs": {"topic": "Singapore cron digest"},
                "trigger": {"kind": "cron", "expression": "* * * * * *", "timezone": "Asia/Singapore"},
                "max_runs": 1,
            },
            "parallel": {
                "workflow": "digest", "inputs": {"topic": "Independent interval digest"},
                "trigger": {"kind": "interval", "seconds": 1},
                "overlap": "allow", "max_runs": 2,
            },
        }

    with provider(ScheduledProvider) as server:
        ScheduledProvider.requests.clear()
        journey = Journey(root, "schedule-timing", server.server_port, configure)
        stale = install(journey, "stale")["id"]
        interval = install(journey, "interval")["id"]
        cron = install(journey, "cron")["id"]
        journey.cli("schedules", "pause", interval)
        with journey.tty("queue", "serve") as supervisor:
            wait_for(supervisor, "Queue supervisor ready")
            assert wait_for_state(journey, stale, "finished")["launches"] == 0
            assert len(events(journey, stale, "skipped_missed")) == 1
            assert wait_for_state(journey, cron, "finished")["launches"] == 1
            assert schedule(journey, interval)["state"] == "paused"
            assert not events(journey, interval, "launched")
            journey.cli("schedules", "resume", interval)
            first, = wait_for_value(lambda: events(journey, interval, "launched"))
            assert first["coalesced_since_ms"] < first["due_ms"], first
            assert first["due_ms"] % 1000 == 0
            goal = node(workflow_view(journey, first["workflow_run_id"]), "brief")["goal"]["id"]
            wait_for_goal(journey, goal, "awaiting_verification")
            wait_for_value(lambda: events(journey, interval, "skipped_overlap"))
            assert schedule(journey, interval)["launches"] == 1
            journey.cli("goals", "complete", goal, "--evidence", "Read the interval result")
            assert wait_for_state(journey, interval, "finished")["launches"] == 2
            assert len(events(journey, interval, "launched")) == 2
            assert len(workflows(journey)) == 3
            parallel = install(journey, "parallel")["id"]
            assert wait_for_state(journey, parallel, "finished")["launches"] == 2
            parallel_runs = events(journey, parallel, "launched")
            assert len({item["workflow_run_id"] for item in parallel_runs}) == 2
            for item in parallel_runs:
                goal = node(workflow_view(journey, item["workflow_run_id"]), "brief")["goal"]["id"]
                wait_for_goal(journey, goal, "awaiting_verification")
            assert len(workflows(journey)) == 5
            stop_supervisor(supervisor)
        assert "Discarded reminder" not in json.dumps(ScheduledProvider.requests)
    print("Timed workflows evaluated IANA cron, skipped stale work, coalesced downtime, and exercised both overlap policies and launch counts")


def atomic_occurrence(root):
    def configure(settings):
        workflow(settings)
        settings["schedules"] = {"once": {
            "workflow": "digest", "inputs": {"topic": "Atomic digest"},
            "trigger": {"kind": "once", "at": iso_time(-5)},
        }}

    with provider(ScheduledProvider) as server:
        ScheduledProvider.requests.clear()
        journey = Journey(root, "schedule-transaction", server.server_port, configure)
        id = install(journey, "once")["id"]
        path = journey.workspace.parent / "data" / "sessions.sqlite3"
        with sqlite3.connect(path) as db:
            db.executescript("""
                CREATE TRIGGER reject_schedule_receipt
                BEFORE INSERT ON schedule_history WHEN NEW.kind = 'launched'
                BEGIN SELECT RAISE(ABORT, 'injected schedule receipt failure'); END;
            """)
        with journey.tty("queue", "serve") as failed:
            wait_for(failed, "Queue supervisor ready")
            failed.expect(pexpect.EOF)
            assert "injected schedule receipt failure" in failed.logfile_read.text()
        active = schedule(journey, id)
        assert active["state"] == "active" and active["launches"] == 0 and active["next_due_ms"] is not None
        assert not workflows(journey) and not ScheduledProvider.requests
        assert not events(journey, id, "launched")
        with sqlite3.connect(path) as db:
            db.execute("DROP TRIGGER reject_schedule_receipt")
        with journey.tty("queue", "serve") as supervisor:
            wait_for(supervisor, "Queue supervisor ready")
            done = wait_for_state(journey, id, "finished")
            receipt, = events(journey, id, "launched")
            assert receipt["due_ms"] == active["next_due_ms"] and done["launches"] == 1
            goal = node(workflow_view(journey, receipt["workflow_run_id"]), "brief")["goal"]["id"]
            wait_for_goal(journey, goal, "awaiting_verification")
            assert len(ScheduledProvider.requests) == 1
            assert len(workflows(journey)) == 1
            stop_supervisor(supervisor)
    print("A failed occurrence commit rolled back the workflow and schedule cursor, and supervisor restart launched it once")


def capacity_and_admission(root):
    started, release = Event(), Event()

    class BusyProvider(ScheduledProvider):
        def send_chat_reply(self, request):
            if request["messages"][-1]["content"] == "Keep the only worker busy.":
                started.set()
                assert release.wait(timeout=12)
            super().send_chat_reply(request)

    def configure(settings):
        workflow(settings)
        settings["execution"] = {"concurrent_turns": 1}
        settings["schedules"] = {"one": {
            "workflow": "digest", "inputs": {"topic": "Due while busy"},
            "trigger": {"kind": "once", "at": iso_time(-5)},
        }}

    with provider(BusyProvider) as server:
        journey = Journey(root, "schedule-capacity", server.server_port, configure)
        try:
            with journey.tty("queue", "serve") as supervisor:
                wait_for(supervisor, "Queue supervisor ready")
                journey.cli("run", "--background", "Keep the only worker busy.")
                assert started.wait(timeout=8), supervisor.logfile_read.text()
                id = install(journey, "one")["id"]
                assert wait_for_state(journey, id, "finished")["launches"] == 1
                launched, = events(journey, id, "launched")
                goal = node(workflow_view(journey, launched["workflow_run_id"]), "brief")["goal"]
                assert goal["turns"] == 0, goal
                release.set()
                wait_for_goal(journey, goal["id"], "awaiting_verification")
                stop_supervisor(supervisor)
        finally:
            release.set()
    print("A due workflow was admitted while all workers were busy and started within the shared concurrency limit")
