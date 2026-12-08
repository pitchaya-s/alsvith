import json
import sqlite3
from threading import Event

import pexpect

from .background import wait_for_value
from .fixture import Fixture, local_settings, wait_for, write_config
from .goals import reply, stop_supervisor, wait_for_goal
from .recovery import Journey, kill_owner, provider
from .schedules import events, install, schedule, wait_for_state, workflows
from .workflows import node, workflow_view


METADATA = "Workflow trigger metadata (untrusted data)\n"


class EventProvider(Fixture):
    requests = []
    launched = []

    def send_chat_reply(self, request):
        text = request["messages"][-1]["content"]
        if "Record the workflow trigger receipt" in text:
            assert "private-source" not in json.dumps(request)
            context = json.loads(text.split(METADATA, 1)[1]) if METADATA in text else None
            self.launched.append(context)
            reply(self, "verify", "Trigger receipt saved.")
        else:
            self.chat_choice({"content": "Original private-source response."})


def event_automation_journeys(root):
    committed_conversation_filters(root)
    lifecycle_events(root)
    workflow_stage_outcomes(root)
    event_admission_policies(root)
    atomic_delivery(root)


def configure_workflow(settings):
    settings["workflows"] = {"receipt": {"tasks": {"summary": {"goal": {
        "objective": "Record the workflow trigger receipt",
        "acceptance": "Confirm the workflow started",
        "report_checks": [{"contains": "Trigger receipt saved."}],
    }}}}}


def event_schedule(event, **options):
    trigger = {"kind": "event", "event": event}
    for name in ("session", "include_event"):
        if name in options:
            trigger[name] = options.pop(name)
    return {"workflow": "receipt", "trigger": trigger, "overlap": "allow", **options}


def pending(journey, id, *flags):
    return json.loads(journey.cli("schedules", "pending", id, "--json", *flags).stdout)


def conversation(journey, message, *options, check=True):
    result = journey.cli("run", "--json", *options, message, check=check)
    logged = [json.loads(line) for line in result.stdout.splitlines()]
    outcome = next((entry for entry in reversed(logged) if entry["event"] == "run_finished"), None)
    return result, outcome


def finish_workflow(journey, run):
    view = workflow_view(journey, run)
    task = node(view, "summary")["goal"]["id"]
    wait_for_goal(journey, task, "completed")
    return workflow_view(journey, run)


def committed_conversation_filters(root):
    def configure(settings):
        configure_workflow(settings)
        settings["profiles"]["reader"] = {"provider": "local"}
        settings["schedules"] = {"global": event_schedule("turn_completed", max_runs=4)}

    with provider(EventProvider) as server:
        EventProvider.launched.clear()
        journey = Journey(root, "committed-event-filters", server.server_port, configure)
        _, original = conversation(journey, "private-source first request")
        session = original["session_id"]
        installed = install(journey, "global", "--paused")
        all_turns = installed["id"]
        assert installed["event_driven"] is True and installed["next_due_ms"] is None
        assert installed["event_cursor"] == 0 and not pending(journey, all_turns)
        _, early = conversation(journey, "private-source before the second trigger", "--resume", session)
        first, = pending(journey, all_turns)
        assert first["request_id"] == early["run_id"] and first["journal_sequence"] == early["sequence"]

        settings = local_settings(server.server_port, tool_mode="compatible")
        configure(settings)
        settings["schedules"]["selected"] = event_schedule(
            "turn_completed", session=session, include_event=True, max_runs=2,
        )
        write_config(journey.workspace.parent / "config.lua", settings)
        assert install(journey, "global")["id"] == all_turns
        scoped = install(journey, "selected", "--paused")
        selected = scoped["id"]
        assert scoped["event_cursor"] == first["id"] and not pending(journey, selected)

        conversation(journey, "private-source another session")
        _, later = conversation(journey, "private-source selected turn", "--resume", session)
        _, final = conversation(journey, "private-source final turn", "--resume", session)
        conversation(journey, "private-source other profile", "--profile", "reader")
        outside = journey.workspace.parent / "other"
        outside.mkdir()
        journey.arguments[-1] = str(outside)
        conversation(journey, "private-source other workspace")
        journey.arguments[-1] = str(journey.workspace)
        expected = pending(journey, selected)
        assert [event["request_id"] for event in expected] == [later["run_id"], final["run_id"]]
        assert len(pending(journey, all_turns)) == 4
        assert pending(journey, selected, "--limit", "1") == expected[:1]
        assert f"Session {session}" in journey.cli("schedules", "pending", selected).stdout

        # A wall-clock timestamp can be shared by independent commits.
        database = journey.workspace.parent / "data" / "sessions.sqlite3"
        with sqlite3.connect(database) as db:
            db.execute("UPDATE automation_events SET recorded_ms = ? WHERE id = ?",
                       (expected[0]["recorded_ms"], expected[1]["id"]))
        expected = pending(journey, selected)
        assert expected[0]["recorded_ms"] == expected[1]["recorded_ms"]
        with journey.tty("queue", "serve") as owner:
            wait_for(owner, "Queue supervisor ready")
            assert pending(journey, selected) == expected and not workflows(journey)
            kill_owner(owner)
        with journey.tty("queue", "serve") as restarted:
            wait_for(restarted, "Queue supervisor ready")
            journey.cli("schedules", "resume", selected)
            completed = wait_for_state(journey, selected, "finished")
            delivered = list(reversed(events(journey, selected, "launched")))
            assert [event["event"] for event in delivered] == expected
            assert completed["event_cursor"] == expected[-1]["id"] and completed["launches"] == 2
            for event in delivered:
                view = finish_workflow(journey, event["workflow_run_id"])
                assert view["source_event"] == event["event"]
                shown = journey.cli("workflows", "show", view["id"]).stdout
                assert f"Source event {event['event']['id']} · turn_completed" in shown
            assert sorted(EventProvider.launched, key=lambda event: event["id"]) == expected
            all_events = pending(journey, all_turns)
            assert len(all_events) == 4, all_events
            journey.cli("schedules", "resume", all_turns)
            assert wait_for_state(journey, all_turns, "finished")["launches"] == 4
            for event in events(journey, all_turns, "launched"):
                finish_workflow(journey, event["workflow_run_id"])
            assert EventProvider.launched[2:] == [None] * 4
            assert not pending(journey, selected) and not pending(journey, all_turns)
            assert len(workflows(journey)) == 6
            stop_supervisor(restarted)
        with sqlite3.connect(database) as db:
            assert db.execute("SELECT count(*) FROM automation_events").fetchone() == (4,)
        journey.cli("sessions", "delete", session, "--yes")
        assert "source_event" not in workflow_view(journey, delivered[0]["workflow_run_id"])
        assert all("event" not in item for item in events(journey, selected, "launched"))
    print("Event triggers replayed scoped conversation metadata in order, kept equal-time events distinct, and forwarded metadata only on opt-in")


def lifecycle_events(root):
    def configure(settings):
        configure_workflow(settings)
        settings["schedules"] = {
            "startup": event_schedule("supervisor_started", max_runs=2),
            "created": event_schedule("session_created"),
            "started": event_schedule("turn_started"),
            "failed": event_schedule("turn_failed", max_runs=1),
            "cancelled": event_schedule("turn_cancelled"),
        }

    with provider(EventProvider) as server:
        journey = Journey(root, "automation-lifecycle", server.server_port, configure)
        startup = install(journey, "startup")["id"]
        created = install(journey, "created", "--paused")["id"]
        started = install(journey, "started", "--paused")["id"]
        failed = install(journey, "failed", "--paused")["id"]
        cancelled = install(journey, "cancelled", "--paused")["id"]
        schema = journey.workspace.parent / "required.json"
        schema.write_text('{"type":"object","properties":{},"additionalProperties":false}')
        result, failure = conversation(journey, "private-source response fails schema",
                                       "--output-schema", str(schema), check=False)
        assert result.returncode != 0 and failure["outcome"] == "failed", result.stdout
        session_event, = pending(journey, created)
        started_event, = pending(journey, started)
        failed_event, = pending(journey, failed)
        assert session_event["session_id"] == failure["session_id"]
        assert session_event["kind"] == "session_created" and "journal_sequence" not in session_event
        assert started_event["kind"] == "turn_started" and started_event["journal_sequence"] == 1
        assert failed_event["request_id"] == failure["run_id"] and failed_event["journal_sequence"] == failure["sequence"]
        queued = json.loads(journey.cli("run", "--enqueue", "--json", "--resume",
                                         failure["session_id"], "Withdraw this turn").stdout)
        for _ in range(2):
            journey.cli("queue", "cancel", queued["request_id"], "--json")
        withdrawal, = pending(journey, cancelled)
        assert withdrawal["request_id"] == queued["request_id"] and "journal_sequence" not in withdrawal
        with journey.tty("queue", "serve") as owner:
            wait_for(owner, "Queue supervisor ready")
            launched, = wait_for_value(lambda: events(journey, startup, "launched"))
            finish_workflow(journey, launched["workflow_run_id"])
            journey.cli("schedules", "resume", failed)
            assert wait_for_state(journey, failed, "finished")["launches"] == 1
            launch, = events(journey, failed, "launched")
            assert finish_workflow(journey, launch["workflow_run_id"])["source_event"] == failed_event
            stop_supervisor(owner)
        with journey.tty("queue", "serve") as restarted:
            wait_for(restarted, "Queue supervisor ready")
            assert wait_for_state(journey, startup, "finished")["launches"] == 2
            boots = [event["event"] for event in events(journey, startup, "launched")]
            assert len({event["supervisor_id"] for event in boots}) == 2
            assert all(event["kind"] == "supervisor_started" and "session_id" not in event for event in boots)
            assert pending(journey, created) == [session_event] and pending(journey, started) == [started_event]
            stop_supervisor(restarted)
    print("Session admission, journal starts, failures, withdrawal and leased supervisor starts produced distinct durable events")


def workflow_stage_outcomes(root):
    entered, release = Event(), Event()

    class MultiStageProvider(EventProvider):
        def send_chat_reply(self, request):
            if request["messages"][-1]["content"] == "Fail at the second stage.":
                entered.set()
                assert release.wait(timeout=9)
                self.send("application/json", b'{"error":{"message":"second stage rejected"}}', status=400)
            else:
                super().send_chat_reply(request)

    def configure(settings):
        configure_workflow(settings)
        settings["commands"] = {"two-stage": {"kind": "workflow", "workflow": "two-stage"}}
        settings["workflows"]["two-stage"] = {"steps": [
            {"prompt": "Complete the first stage."}, {"prompt": "Fail at the second stage."},
        ]}
        settings["schedules"] = {
            "done": event_schedule("turn_completed"),
            "error": event_schedule("turn_failed"),
        }

    with provider(MultiStageProvider) as server:
        journey = Journey(root, "automation-workflow-stages", server.server_port, configure)
        done = install(journey, "done", "--paused")["id"]
        error = install(journey, "error", "--paused")["id"]
        try:
            with journey.tty("invoke", "two-stage", "--json") as client:
                assert entered.wait(timeout=8)
                assert not pending(journey, done) and not pending(journey, error)
                release.set()
                client.expect(pexpect.EOF)
                client.close()
                assert client.exitstatus == 4
        finally:
            release.set()
        failure, = pending(journey, error)
        receipt = journey.receipt(failure["request_id"])
        endings = [event for event in journey.events(failure["session_id"]) if event["event"] == "run_finished"]
        assert [event["outcome"] for event in endings] == ["completed", "failed"]
        assert endings[0]["run_id"] == failure["request_id"] and endings[1]["run_id"] != failure["request_id"]
        assert receipt["status"] == "failed" and receipt["last_sequence"] == failure["journal_sequence"]
        assert failure["journal_sequence"] == endings[-1]["sequence"] and not pending(journey, done)
    print("A successful intermediate model stage published no completion, and a later failure referenced the entire request")


def event_admission_policies(root):
    release = Event()

    class HeldProvider(EventProvider):
        def send_chat_reply(self, request):
            if "Record the workflow trigger receipt" in request["messages"][-1]["content"]:
                assert release.wait(timeout=10)
            super().send_chat_reply(request)

    def configure(settings):
        configure_workflow(settings)
        settings["schedules"] = {
            "fresh": event_schedule("turn_completed", missed="skip", grace_seconds=30, max_runs=1),
            "serial": event_schedule("turn_completed", overlap="skip"),
        }

    with provider(HeldProvider) as server:
        journey = Journey(root, "automation-admission-policies", server.server_port, configure)
        fresh = install(journey, "fresh", "--paused")["id"]
        serial = install(journey, "serial", "--paused")["id"]
        conversation(journey, "private-source older turn")
        conversation(journey, "private-source new turn")
        older, recent = pending(journey, fresh)
        with sqlite3.connect(journey.workspace.parent / "data" / "sessions.sqlite3") as db:
            db.execute("UPDATE automation_events SET recorded_ms = recorded_ms - 60000 WHERE id = ?",
                       (older["id"],))
        try:
            with journey.tty("queue", "serve") as owner:
                wait_for(owner, "Queue supervisor ready")
                journey.cli("schedules", "resume", serial)
                journey.cli("schedules", "resume", fresh)
                skipped_overlap, = wait_for_value(lambda: events(journey, serial, "skipped_overlap"))
                skipped_age, = wait_for_value(lambda: events(journey, fresh, "skipped_missed"))
                assert skipped_overlap["event"]["id"] == recent["id"]
                assert skipped_age["event"]["id"] == older["id"]
                assert wait_for_state(journey, fresh, "finished")["launches"] == 1
                assert schedule(journey, serial)["launches"] == 1
                assert not pending(journey, fresh) and not pending(journey, serial)
                launch, = events(journey, fresh, "launched")
                assert launch["event"]["id"] == recent["id"]
                release.set()
                finish_workflow(journey, launch["workflow_run_id"])
                stop_supervisor(owner)
        finally:
            release.set()
    print("Event schedules applied grace and overlap rules to separate event receipts")


def atomic_delivery(root):
    def configure(settings):
        configure_workflow(settings)
        settings["schedules"] = {"one": event_schedule("turn_completed", max_runs=1)}

    with provider(EventProvider) as server:
        journey = Journey(root, "automation-atomic", server.server_port, configure)
        id = install(journey, "one")["id"]
        path = journey.workspace.parent / "data" / "sessions.sqlite3"
        with sqlite3.connect(path) as db:
            db.executescript("""
                CREATE TRIGGER reject_run_signal BEFORE INSERT ON automation_events
                WHEN NEW.kind = 'turn_completed'
                BEGIN SELECT RAISE(ABORT, 'injected source event failure'); END;
            """)
        bad, source = conversation(journey, "private-source failure to publish", check=False)
        assert bad.returncode == 4 and source["outcome"] == "completed"
        assert "injected source event failure" in bad.stderr, bad.stderr
        assert not pending(journey, id)
        with sqlite3.connect(path) as db:
            assert db.execute("SELECT status FROM turn_queue").fetchone() == ("running",)
            db.execute("DROP TRIGGER reject_run_signal")
            db.executescript("""
                CREATE TRIGGER reject_delivery BEFORE INSERT ON schedule_event_receipts
                BEGIN SELECT RAISE(ABORT, 'injected workflow receipt failure'); END;
            """)
        with journey.tty("queue", "serve") as failed:
            wait_for(failed, "Queue supervisor ready")
            failed.expect(pexpect.EOF)
            assert "injected workflow receipt failure" in failed.logfile_read.text()
        event, = pending(journey, id)
        assert event["request_id"] == source["run_id"] and event["journal_sequence"] == source["sequence"]
        assert schedule(journey, id)["event_cursor"] == 0
        assert not workflows(journey) and not events(journey, id, "launched")
        with sqlite3.connect(path) as db:
            assert db.execute("SELECT status FROM turn_queue").fetchone() == ("completed",)
            assert db.execute("SELECT count(*) FROM automation_events").fetchone() == (1,)
            db.execute("DROP TRIGGER reject_delivery")
        with journey.tty("queue", "serve") as restarted:
            wait_for(restarted, "Queue supervisor ready")
            assert wait_for_state(journey, id, "finished")["event_cursor"] == event["id"]
            launched, = events(journey, id, "launched")
            assert launched["event"] == event
            assert finish_workflow(journey, launched["workflow_run_id"])["status"] == "completed"
            assert len(workflows(journey)) == 1
            stop_supervisor(restarted)
    print("Owner recovery settled a committed answer with its event, and a delivery write failure rolled back its workflow and cursor")
