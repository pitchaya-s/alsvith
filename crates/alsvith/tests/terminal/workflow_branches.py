from copy import deepcopy
from hashlib import sha256
import json
import sqlite3
from threading import Event

import pexpect

from .background import wait_for_value
from .fixture import Fixture, connection, local_settings, wait_for, write_config
from .goals import reply, state, stop_supervisor, wait_for_goal
from .recovery import Journey, kill_owner, provider
from .schedules import events, install, wait_for_state
from .workflows import node, workflow_view


def workflow_branch_journeys(root):
    branch_validation(root)
    durable_branch_choice(root)
    invalid_branch_output(root)
    scheduled_branches_release_overlap(root)


def condition(pointer, equals):
    return {"artifact": {"task": "inspect", "output": "routing"}, "pointer": pointer, "equals": equals}


def goal(objective, report=None):
    spec = {"objective": objective, "acceptance": "Check the recorded result."}
    if report:
        spec["report_checks"] = [{"contains": report}]
    return {"goal": spec}


def branch_settings(port):
    settings = local_settings(port)
    settings["providers"]["editor"] = connection(port, model="editor-model")
    settings["profiles"]["editor"] = {"provider": "editor", "tools": {"default": "off"}}
    inspect = goal("Inspect the publication routing.")
    inspect["outputs"] = {"routing": {"type": "json", "path": "routing.json"}}
    audit = goal("Review the editorial brief.", "Editorial review finished.")
    audit.update(profile="editor", when=condition("/metadata/needs~1review", True))
    archive = goal("Archive the brief.")
    archive.update(
        when=condition("/metadata/needs~1review", False),
        outputs={"archive": {"type": "text", "path": "archive.txt"}},
    )
    follow = goal("After the review, send the briefing.", "Briefing delivered.")
    follow["after"] = ["audit"]
    index = goal("Index the archive.")
    index["after"] = ["archive"]
    settings["workflows"] = {"routing": {"tasks": {
        "inspect": inspect, "audit": audit, "archive": archive, "follow": follow, "index": index,
    }}}
    return settings


def branch_validation(root):
    journey = Journey(root, "workflow-branch-validation", 9)
    path = journey.workspace.parent / "config.lua"
    original = branch_settings(9)
    write_config(path, original)
    plan = json.loads(journey.cli("workflows", "plan", "routing", "--json").stdout)
    assert node(plan, "audit")["after"] == ["inspect"]
    assert node(plan, "audit")["when"] == condition("/metadata/needs~1review", True)
    assert 'audit (conditional)' in journey.cli("workflows", "plan", "routing", "--mermaid").stdout
    assert 'JSON pointer "/metadata/needs~1review" equals true' in journey.cli("workflows", "plan", "routing").stdout

    for edit, error in [
        (lambda tasks: tasks["audit"]["when"]["artifact"].update(output="unknown"), "refers to unknown output"),
        (lambda tasks: tasks["inspect"]["outputs"]["routing"].update(type="text"), "needs a JSON output"),
        (lambda tasks: tasks["audit"]["when"].update(pointer="/wrong~2key"), "needs a JSON pointer"),
        (lambda tasks: tasks["inspect"].update(after=["audit"]), "dependency cycle"),
    ]:
        config = deepcopy(original)
        edit(config["workflows"]["routing"]["tasks"])
        write_config(path, config)
        rejected = journey.cli("config", "check", check=False)
        assert rejected.returncode == 2 and error in rejected.stderr, rejected.stderr
    assert journey.cli("sessions", "list", "--all").stdout == ""
    print("Workflow plans previewed output conditions, inferred their dependency and rejected bad pointers and cycles")


def durable_branch_choice(root):
    entered, release = Event(), Event()
    prompts = []

    class BranchProvider(Fixture):
        def send_chat_reply(self, request):
            message = request["messages"][-1]["content"]
            assert "private-routing-marker" not in json.dumps(request)
            if "Review the editorial brief." in message:
                assert request["model"] == "editor-model"
                prompts.append("audit")
                if prompts.count("audit") == 1:
                    entered.set()
                    release.wait(timeout=18)
                    return
                reply(self, "verify", "Editorial review finished.")
            else:
                assert "After the review, send the briefing." in message, message
                prompts.append("follow")
                reply(self, "verify", "Briefing delivered.")

    with provider(BranchProvider) as server:
        journey = Journey(root, "workflow-branch-choice", server.server_port)
        config = journey.workspace.parent / "config.lua"
        original = branch_settings(server.server_port)
        write_config(config, original)
        artifact = journey.workspace / "routing.json"
        accepted = b'{"metadata":{"needs/review":true},"note":"private-routing-marker"}\n'
        artifact.write_bytes(accepted)
        run = json.loads(journey.cli("workflows", "start", "routing", "--paused", "--json").stdout)
        workflow = run["id"]
        inspect = node(run, "inspect")["goal"]["id"]
        audit = node(run, "audit")["goal"]["id"]
        archive = node(run, "archive")["goal"]["id"]
        index = node(run, "index")["goal"]["id"]
        follow = node(run, "follow")["goal"]["id"]
        assert node(run, "audit")["when"]["verdict"] is None
        assert "Condition pending" in journey.cli("workflows", "show", workflow).stdout
        revised = journey.cli("goals", "revise", audit, "--clear-prerequisites", check=False)
        assert revised.returncode == 2 and "retain the prerequisite" in revised.stderr, revised.stderr
        premature = journey.cli("--profile", "editor", "goals", "complete", audit,
                               "--evidence", "Attempt to bypass", check=False)
        assert premature.returncode == 2 and "unfinished prerequisites" in premature.stderr, premature.stderr

        db = journey.workspace.parent / "data" / "sessions.sqlite3"
        with sqlite3.connect(db) as fixture:
            fixture.executescript("""
                CREATE TRIGGER reject_branch BEFORE UPDATE OF verdict ON workflow_branches
                WHEN NEW.task_key = 'audit'
                BEGIN SELECT RAISE(ABORT, 'injected branch receipt failure'); END;
            """)
        failed = journey.cli("goals", "complete", inspect, "--evidence", "Compared with editorial log", check=False)
        assert failed.returncode == 2 and "injected branch receipt failure" in failed.stderr
        unchanged = workflow_view(journey, workflow)
        assert unchanged["skipped"] == 0 and unchanged["completed"] == 0
        assert all(item["publication"] is None for item in unchanged["artifacts"])
        assert node(unchanged, "archive")["when"]["verdict"] is None
        assert state(journey, index)["status"] == "active"
        with sqlite3.connect(db) as fixture:
            fixture.execute("DROP TRIGGER reject_branch")

        journey.cli("goals", "complete", inspect, "--evidence", "Compared with editorial log")
        routed = workflow_view(journey, workflow)
        assert routed["status"] == "paused" and routed["skipped"] == 2
        digest = sha256(accepted).hexdigest()
        assert node(routed, "audit")["when"]["verdict"] == "matched"
        assert node(routed, "audit")["when"]["source_sha256"] == digest
        assert node(routed, "archive")["when"]["verdict"] == "different"
        assert "Prerequisite" in node(routed, "index")["skipped"]
        assert state(journey, archive)["status"] == "cancelled" and state(journey, index)["status"] == "cancelled"
        skipped_export = journey.cli("workflows", "artifact", workflow, "archive", "archive", check=False)
        assert skipped_export.returncode == 2 and "was skipped" in skipped_export.stderr
        artifact.write_text('{"metadata":{"needs/review":false}}\n')
        updated = deepcopy(original)
        updated["workflows"]["routing"]["tasks"]["audit"]["when"]["equals"] = False
        write_config(config, updated)

        try:
            with journey.tty("queue", "serve", "--worker", "editor") as first:
                wait_for(first, "Queue supervisor ready")
                journey.cli("workflows", "resume", workflow)
                assert entered.wait(timeout=7)
                kill_owner(first)
            release.set()
            with journey.tty("queue", "serve", "--worker", "editor") as restarted:
                wait_for(restarted, "Queue supervisor ready")
                wait_for_goal(journey, follow, "completed")
                finished = workflow_view(journey, workflow)
                assert finished["status"] == "completed" and finished["completed"] == 3 and finished["skipped"] == 2
                assert node(finished, "audit")["when"] == node(routed, "audit")["when"]
                assert node(finished, "archive")["when"] == node(routed, "archive")["when"]
                assert prompts == ["audit", "audit", "follow"]
                history = journey.cli("workflows", "history", workflow).stdout
                assert history.count("Artifact condition matched") == 1 and history.count("Skipped") == 2
                stop_supervisor(restarted)
        finally:
            release.set()
    print("An acceptance failure rolled back artifact and route, then one route survived a file edit, Lua edit and worker restart")


def invalid_branch_output(root):
    seen = []

    class AutomaticProvider(Fixture):
        def send_chat_reply(self, request):
            message = request["messages"][-1]["content"]
            if "Inspect the publication routing." in message:
                seen.append("inspect")
                reply(self, "verify", "Routing file verified.")
            else:
                assert "Keep the independent numeric route." in message, message
                seen.append("keep")
                reply(self, "verify", "Independent route completed.")

    with provider(AutomaticProvider) as server:
        journey = Journey(root, "workflow-branch-output", server.server_port)
        config = branch_settings(server.server_port)
        tasks = config["workflows"]["routing"]["tasks"]
        tasks["inspect"]["goal"]["report_checks"] = [{"contains": "Routing file verified."}]
        tasks["audit"]["when"] = condition("/missing", True)
        tasks["archive"]["when"] = condition("/flag", False)
        kept = goal("Keep the independent numeric route.", "Independent route completed.")
        kept["when"] = condition("/metadata/~0count", 7)
        tasks["keep"] = kept
        write_config(journey.workspace.parent / "config.lua", config)
        (journey.workspace / "routing.json").write_text('{"flag":"false","metadata":{"~count":7}}\n')
        run = json.loads(journey.cli("workflows", "start", "routing", "--json").stdout)
        workflow = run["id"]
        inspect = node(run, "inspect")["goal"]["id"]
        audit = node(run, "audit")["goal"]["id"]
        keep = node(run, "keep")["goal"]["id"]

        db = journey.workspace.parent / "data" / "sessions.sqlite3"
        with sqlite3.connect(db) as fixture:
            fixture.executescript("""
                CREATE TRIGGER reject_output BEFORE UPDATE OF sha256 ON workflow_outputs
                BEGIN SELECT RAISE(ABORT, 'injected automatic publication failure'); END;
            """)
        with journey.tty("queue", "serve", "--worker", "editor") as failed:
            wait_for(failed, "Queue supervisor ready")
            failed.expect(pexpect.EOF)
            assert "injected automatic publication failure" in failed.logfile_read.text()
        waiting = workflow_view(journey, workflow)
        assert waiting["status"] == "active"
        assert node(waiting, "inspect")["goal"]["status"] == "awaiting_verification"
        assert node(waiting, "keep")["when"]["verdict"] is None
        with sqlite3.connect(db) as fixture:
            fixture.execute("DROP TRIGGER reject_output")

        with journey.tty("queue", "serve", "--worker", "editor") as owner:
            wait_for(owner, "Queue supervisor ready")
            wait_for_goal(journey, keep, "completed")
            checked = workflow_view(journey, workflow)
            assert state(journey, inspect)["status"] == "completed" and checked["status"] == "needs_attention"
            assert node(checked, "audit")["when"]["verdict"] == "invalid"
            assert node(checked, "audit")["goal"]["status"] == "blocked"
            assert node(checked, "archive")["when"]["verdict"] == "different"
            assert node(checked, "index")["skipped"] and not node(checked, "follow")["skipped"]
            assert node(checked, "keep")["when"]["verdict"] == "matched"
            for action in [("resume", audit), ("complete", audit, "--evidence", "Manual bypass")]:
                bypass = journey.cli("--profile", "editor", "goals", *action, check=False)
                assert bypass.returncode == 2 and 'JSON pointer "/missing" is absent' in bypass.stderr, bypass.stderr
            assert seen == ["inspect", "keep"]
            stop_supervisor(owner)
    print("An automatically accepted JSON result selected a typed match, skipped a string mismatch and reported a missing field")


def scheduled_branches_release_overlap(root):
    class ScheduleProvider(Fixture):
        def send_chat_reply(self, request):
            assert "Inspect the publication routing." in request["messages"][-1]["content"]
            reply(self, "verify", "Routing file verified.")

    with provider(ScheduleProvider) as server:
        journey = Journey(root, "workflow-branch-overlap", server.server_port)
        settings = branch_settings(server.server_port)
        tasks = settings["workflows"]["routing"]["tasks"]
        tasks["inspect"]["goal"]["report_checks"] = [{"contains": "Routing file verified."}]
        for name in ("audit", "follow", "index"):
            del tasks[name]
        settings["schedules"] = {"repeat": {
            "workflow": "routing", "trigger": {"kind": "interval", "seconds": 3}, "max_runs": 2,
        }}
        write_config(journey.workspace.parent / "config.lua", settings)
        (journey.workspace / "routing.json").write_text('{"metadata":{"needs/review":true}}\n')
        schedule = install(journey, "repeat")["id"]
        with journey.tty("queue", "serve") as owner:
            wait_for(owner, "Queue supervisor ready")
            completed = wait_for_state(journey, schedule, "finished")
            assert completed["launches"] == 2
            launched = events(journey, schedule, "launched")
            assert len(launched) == 2 and not events(journey, schedule, "skipped_overlap")
            for event in launched:
                run = event["workflow_run_id"]
                settled = wait_for_value(lambda: complete_workflow(journey, run))
                assert settled["completed"] == 1 and settled["skipped"] == 1
            stop_supervisor(owner)
    print("Two scheduled workflow runs settled their skipped branches and released the default overlap gate")


def complete_workflow(journey, run):
    view = workflow_view(journey, run)
    return view if view["status"] == "completed" else None
