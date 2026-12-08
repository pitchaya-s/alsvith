from concurrent.futures import ThreadPoolExecutor
import json
import threading
import uuid

from .background import wait_for_value
from .fixture import Fixture, connection, local_settings, tool_call, wait_for, write_config
from .goals import approve_next, reply, state, stop_supervisor, wait_for_goal
from .recovery import Journey, kill_owner, provider


def workflow_journeys(root):
    workflow_planning(root)
    workflow_handoff(root)
    workflow_cancellation(root)


def workflow_view(journey, run):
    return json.loads(journey.cli("workflows", "show", run, "--json").stdout)


def node(view, key):
    return next(task for task in view["tasks"] if task["key"] == key)


def workflow_planning(root):
    journey = Journey(root, "lua-workflow-plan", 9)
    config = journey.workspace.parent / "config.lua"
    config.write_text("local settings = (function()\n" + config.read_text() + "end)()\n" + """
local tasks = {}
for _, key in ipairs({ "notes", "sources" }) do
  tasks[key] = {
    goal = {
      objective = key .. " for {{topic}} with {{count}} entries and literal {{{{tag}}",
      acceptance = "Operator checks this evidence",
      total_tokens = 4096,
    },
  }
end
tasks.review = {
  after = { "notes", "sources" },
  when = { input = "include_review", equals = true },
  goal = { objective = "Review {{topic}}", acceptance = "Operator checks the review", total_tokens = 4096 },
}
tasks.publish = {
  after = { "review" },
  goal = { objective = "Prepare the handoff", acceptance = "Operator checks the handoff", total_tokens = 4096 },
}
settings.workflows = {
  briefing = {
    description = "Prepare an evidence brief",
    inputs = {
      topic = { type = "string" },
      count = { type = "integer", default = 3 },
      include_review = { type = "boolean", default = false },
    },
    limits = { total_tokens = 8192, max_seconds = 90 },
    tasks = tasks,
  },
  invalid_attachment = {
    inputs = { path = { type = "string" } },
    tasks = {
      first = { goal = { objective = "Prepare", acceptance = "Check the preparation" } },
      last = { goal = {
        objective = "Use an attachment",
        acceptance = "Inspect it",
        attachments = { "{{path}}" },
      } },
    },
  },
}
return settings
""")
    journey.cli("config", "check")
    assert "briefing · 4 tasks" in journey.cli("workflows", "templates").stdout
    selected = ("briefing", "--input", "topic=literal {{count}}", "--input", "count=5")
    plan = json.loads(journey.cli("workflows", "plan", *selected, "--json").stdout)
    assert plan["inputs"] == {"topic": "literal {{count}}", "count": 5, "include_review": False}
    assert [task["key"] for task in plan["tasks"]] == ["notes", "sources", "review", "publish"]
    assert node(plan, "notes")["goal"]["objective"] == "notes for literal {{count}} with 5 entries and literal {{tag}}"
    assert node(plan, "review")["skip"] == 'Input condition on "include_review" is false'
    assert node(plan, "publish")["skip"] == 'Prerequisite "review" was skipped'
    diagram = journey.cli("workflows", "plan", *selected, "--mermaid").stdout
    assert 'task2["review (skipped)"]' in diagram and "task0 --> task2" in diagram

    for args, error in [
        (("workflows", "plan", "briefing"), 'missing workflow input "topic"'),
        (("workflows", "plan", *selected, "--input", "count=6"), "supplied twice"),
        (("workflows", "plan", *selected, "--input", "unknown=1"), "unknown workflow input"),
        (("workflows", "plan", *selected, "--input", "include_review=yes"), "needs true or false"),
        (("workflows", "plan", *selected, "--input", "include_review=true"), "exceed the workflow token limit"),
        (("workflows", "start", "invalid_attachment", "--input", "path=.env"), "file policy"),
    ]:
        refused = journey.cli(*args, check=False)
        assert refused.returncode == 2 and error in refused.stderr, refused.stderr
    assert journey.cli("sessions", "list", "--all").stdout == ""
    assert json.loads(journey.cli("workflows", "list", "--json").stdout) == []

    run = str(uuid.uuid4())
    launch = ("workflows", "start", *selected, "--id", run, "--paused", "--json")
    with ThreadPoolExecutor(max_workers=2) as attempts:
        saved = list(attempts.map(lambda _: json.loads(journey.cli(*launch).stdout), range(2)))
    assert saved[0] == saved[1]
    view = saved[0]
    assert view["status"] == "paused" and view["task_count"] == 4 and view["skipped"] == 2
    goals = {task["goal"]["id"] for task in view["tasks"] if task["goal"]}
    assert len(goals) == 2
    assert all(
        task["goal"]["workflow_paused"] and task["goal"]["deadline_ms"] == view["deadline_ms"]
        for task in view["tasks"] if task["goal"]
    )
    conflicting = journey.cli("workflows", "start", "briefing", "--input", "topic=different",
                             "--id", run, "--paused", check=False)
    assert conflicting.returncode == 2 and "different inputs, tasks or workers" in conflicting.stderr
    assert len(json.loads(journey.cli("workflows", "list", "--json").stdout)) == 1
    refused = journey.cli("workflows", "forget", run, "--yes", check=False)
    assert refused.returncode == 2 and "before forgetting" in refused.stderr
    journey.cli("workflows", "cancel", run)
    journey.cli("workflows", "cancel", run)
    journal = json.loads(journey.cli("workflows", "history", run, "--json").stdout)
    assert [event["action"] for event in journal] == ["Started paused", "Cancelled by user"]
    kept = journey.cli("sessions", "delete", next(iter(goals)), "--yes", check=False)
    assert kept.returncode == 2 and "belongs to workflow" in kept.stderr
    journey.cli("workflows", "forget", run, "--yes")
    assert all(state(journey, goal)["status"] == "cancelled" for goal in goals)

    original = config.read_text()
    for patch, error in [
        ('tasks.notes.after = { "publish" }', "dependency cycle"),
        ('tasks.notes.after = { "missing" }', "unknown task"),
        ('tasks.notes.goal.objective = "{{undeclared}}"', "unknown workflow input"),
        ('tasks.notes.profile = "missing"', "unknown profile"),
        ('tasks.review.when.equals = "true"', "expected a Boolean input"),
    ]:
        config.write_text(original.replace("return settings\n", patch + "\nreturn settings\n"))
        refused = journey.cli("config", "check", check=False)
        assert refused.returncode == 2 and error in refused.stderr, refused.stderr
    print("Lua workflow planning resolved typed inputs and skipped branches, rejected invalid graphs, and admitted one run across retries")


def workflow_handoff(root):
    first_result = threading.Event()
    release_old_request = threading.Event()

    class WorkflowProvider(Fixture):
        requests = []
        followups = []

        def send_chat_reply(self, request):
            messages = request["messages"]
            last = messages[-1]
            if last.get("tool_call_id") == "artifact-edit":
                self.followups.append(request)
                if len(self.followups) == 1:
                    first_result.set()
                    release_old_request.wait(timeout=15)
                    return
                assert messages == self.followups[0]["messages"]
                reply(self, "verify", "The file is ready to check.")
            elif "Prepare report for Workshop" in last["content"]:
                assert request["model"] == "test-model"
                self.chat_choice(tool_call("artifact-edit", "files_replace", {
                    "path": "fixture.md", "old": "Before review.", "new": "Confirmed Tuesday, 42 seats.",
                }), "tool_calls", usage={"prompt_tokens": 100, "completion_tokens": 30})
            elif "Compare the sources" in last["content"]:
                assert request["model"] == "reader-model"
                reply(self, "verify", "Internal source notes (581f).")
            elif "Summarize report for Workshop" in last["content"]:
                assert request["model"] == "reader-model"
                assert "Confirmed Tuesday, 42 seats." in last["content"]
                assert "Internal source notes (581f)." not in json.dumps(messages)
                assert "changed after launch" not in last["content"]
                reply(self, "verify", "Workshop opens Tuesday. There are 42 seats.")
            else:
                raise AssertionError(request)

    def configure(settings):
        settings["execution"] = {"concurrent_turns": 2}
        settings["profiles"]["general"]["tools"] = {"default": "off", "include": ["files_replace"]}
        settings["agents"]["general"]["budgets"] = {"output_tokens": 256}
        settings["providers"]["reader"] = connection(server.server_port, model="reader-model", tool_mode="compatible")
        settings["profiles"]["reader"] = {
            "agent": "reader", "provider": "reader",
            "tools": {"default": "off"},
        }
        settings["agents"]["reader"] = {"instructions": "Read the stated evidence."}
        settings["workflows"] = {"handoff": {
            "inputs": {"topic": {"type": "string"}, "report": {"type": "string", "default": "fixture.md"}},
            "limits": {"max_seconds": 90, "total_tokens": 24_000},
            "tasks": {
                "prepare": {"goal": {
                    "objective": "Prepare report for {{topic}}",
                    "acceptance": "The report contains the confirmed day and seat count.",
                    "total_tokens": 8000,
                    "checks": [{"path": "{{report}}", "contains": "Confirmed Tuesday, 42 seats."}],
                }},
                "sources": {"profile": "reader", "goal": {
                    "objective": "Compare the sources", "acceptance": "Human reviews the source notes.",
                    "total_tokens": 8000,
                }},
                "summary": {"profile": "reader", "after": ["prepare", "sources"], "goal": {
                    "objective": "Summarize report for {{topic}}",
                    "acceptance": "The summary uses the accepted report.",
                    "attachments": ["{{report}}"],
                    "checks": [{"path": "{{report}}", "contains": "Confirmed Tuesday, 42 seats."}],
                    "total_tokens": 8000,
                }},
            },
        }}

    with provider(WorkflowProvider) as server:
        journey = Journey(root, "workflow-handoff", server.server_port, configure)
        view = json.loads(journey.cli("workflows", "start", "handoff", "--input", "topic=Workshop",
                                      "--paused", "--json").stdout)
        run = view["id"]
        prep = node(view, "prepare")["goal"]["id"]
        sources = node(view, "sources")["goal"]["id"]
        final = node(view, "summary")["goal"]["id"]
        try:
            with journey.tty("queue", "serve", "--worker", "reader") as supervisor:
                wait_for(supervisor, "Queue worker · reader")
                assert json.loads(journey.cli("goals", "list", "--ready", "--json").stdout) == []
                assert state(journey, prep)["turns"] == 0
                journey.cli("workflows", "resume", run)
                assert wait_for_goal(journey, sources, "awaiting_verification")["turns"] == 1
                review = approve_next(journey, prep)
                request = review["request_id"]
                assert first_result.wait(timeout=10), supervisor.logfile_read.text()
                assert journey.file.read_text() == "Confirmed Tuesday, 42 seats.\n"
                journey.cli("workflows", "pause", run)
                assert journey.receipt(request)["pause_requested"]
                assert workflow_view(journey, run)["status"] == "paused"
                assert state(journey, final)["turns"] == 0
                kill_owner(supervisor)
            release_old_request.set()
            assert journey.receipt(request)["status"] == "interrupted"

            # Change the configured template while the previous owner is stopped.
            settings = local_settings(server.server_port, tool_mode="compatible")
            configure(settings)
            settings["workflows"]["handoff"]["tasks"]["summary"]["goal"]["objective"] = "changed after launch"
            write_config(journey.workspace.parent / "config.lua", settings)
            assert "changed after launch" in journey.cli("workflows", "plan", "handoff", "--input", "topic=New").stdout

            with journey.tty("queue", "serve", "--worker", "reader") as restarted:
                wait_for(restarted, "Queue worker · reader")
                assert workflow_view(journey, run)["status"] == "paused"
                assert journey.receipt(request)["status"] == "interrupted"
                assert len(WorkflowProvider.followups) == 1
                journey.cli("workflows", "resume", run)
                try:
                    assert wait_for_goal(journey, prep, "completed")["turns"] == 1
                except AssertionError as error:
                    raise AssertionError((state(journey, prep), journey.receipt(request),
                                          restarted.logfile_read.text())) from error
                assert journey.receipt(request)["status"] == "completed"
                assert len(WorkflowProvider.followups) == 2
                assert sum(e["event"] == "tool_started" for e in journey.events(prep)) == 1
                assert state(journey, final)["turns"] == 0
                assert workflow_view(journey, run)["status"] == "needs_attention"
                journey.cli("goals", "complete", sources, "--evidence", "Checked the source notes")
                assert wait_for_goal(journey, final, "completed")["turns"] == 1
                done = workflow_view(journey, run)
                assert done["status"] == "completed" and done["completed"] == 3
                assert done["spent"]["input_tokens"] > 565
                assert node(done, "summary")["goal"]["spec"]["objective"] == "Summarize report for Workshop"
                assert "Workshop opens Tuesday." in journey.cli("workflows", "show", run).stdout
                journal = json.loads(journey.cli("workflows", "history", run, "--json").stdout)
                assert [event["action"] for event in journal] == [
                    "Started paused", "Resumed by user", "Paused by user", "Resumed by user",
                ]
                stop_supervisor(restarted)
            assert restarted.exitstatus == 0, restarted.logfile_read.text()
        finally:
            release_old_request.set()
            server.shutdown()
    print("A saved workflow resumed a committed edit once after a crash and delivered its verified attachment to a separate worker")


def workflow_cancellation(root):
    class CancelProvider(Fixture):
        requests = []

        def send_chat_reply(self, _request):
            self.chat_choice(tool_call("held-effect", "files_replace", {
                "path": "fixture.md", "old": "Before review.", "new": "Must never write.",
            }), "tool_calls")

    def configure(settings):
        settings["workflows"] = {"cancel": {"tasks": {
            "effect": {"goal": {"objective": "Prepare a reviewed edit", "acceptance": "Review the edit"}},
            "later": {"after": ["effect"], "goal": {"objective": "Follow up", "acceptance": "Review the follow-up"}},
        }}}

    with provider(CancelProvider) as server:
        journey = Journey(root, "cancel-workflow", server.server_port, configure)
        try:
            run = json.loads(journey.cli("workflows", "start", "cancel", "--json").stdout)
            first = node(run, "effect")["goal"]["id"]
            later = node(run, "later")["goal"]["id"]
            with journey.tty("queue", "serve") as supervisor:
                review, = wait_for_value(lambda: journey.reviews(first))
                request = review["request_id"]
                journey.cli("workflows", "cancel", run["id"])
                assert workflow_view(journey, run["id"])["status"] == "cancelled"
                assert state(journey, later)["status"] == "cancelled"
                assert state(journey, later)["turns"] == 0
                wait_for_value(lambda: journey.receipt(request)["status"] == "cancelled")
                assert journey.file.read_text() == "Before review.\n"
                assert len(CancelProvider.requests) == 1
                stop_supervisor(supervisor)
            assert supervisor.exitstatus == 0, supervisor.logfile_read.text()
        finally:
            server.shutdown()
    print("Workflow cancellation withdrew a waiting tool review and cancelled tasks gated behind it")
