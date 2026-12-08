from hashlib import sha256
import json

from .fixture import Fixture, wait_for
from .goals import history, reply, start, state, stop_supervisor, wait_for_goal
from .recovery import Journey, kill_owner, provider
from .schedules import events, install, iso_time, wait_for_state
from .workflows import node, workflow_view


def goal_report_journeys(root):
    checked_report(root)
    newest_committed_report(root)
    checked_scheduled_handoff(root)


def checked_report(root):
    result = '{"event":"Workshop","seats":42}'

    class ReportProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            prompt = request["messages"][-1]["content"]
            assert "put the actual result and the requested evidence in progress" in prompt
            assert '"required":["event","seats"]' in prompt
            assert request["response_format"] == {"type": "json_object"}
            match len(self.requests):
                case 1:
                    reply(self, "verify", "Evidence ready for inspection.")
                case 2:
                    assert "Report check 2 needs valid JSON" in prompt, prompt
                    reply(self, "verify", '{"event":"Workshop","seats":"42"}')
                case 3:
                    assert "Report check 2 does not match its JSON Schema" in prompt, prompt
                    reply(self, "verify", result)
                case unexpected:
                    raise AssertionError(unexpected)

    def configure(settings):
        settings["providers"]["local"]["structured_output"] = "json_object"

    with provider(ReportProvider) as server:
        journey = Journey(root, "committed-report", server.server_port, configure)
        journey.arguments = journey.arguments[:4]
        schema = journey.workspace.parent / "report-schema.json"
        schema.write_text(json.dumps({
            "type": "object",
            "properties": {"event": {"type": "string"}, "seats": {"type": "integer"}},
            "required": ["event", "seats"],
            "additionalProperties": False,
        }))
        goal = start(
            journey, "Return the seating data for the workshop.", "Verify the report format.",
            "--check-report", '"event":"Workshop"', "--check-report-json", str(schema),
            "--max-turns", "1",
        )
        before = journey.cli("goals", "complete", goal, "--evidence", "Premature review", check=False)
        assert before.returncode == 2 and "needs a committed report" in before.stderr
        schema.unlink()
        assert "Report checks" in journey.cli("goals", "show", goal).stdout

        with journey.tty("queue", "serve") as first:
            wait_for(first, "Queue supervisor ready")
            exhausted = wait_for_goal(journey, goal, "exhausted")
            assert "Report check 1 is missing its expected text" in exhausted["progress"]
            assert "Report check 2 needs valid JSON" in exhausted["progress"]
            refused = journey.cli("goals", "complete", goal, "--evidence", "Reviewed notes", check=False)
            assert refused.returncode == 2 and "needs valid JSON" in refused.stderr
            kill_owner(first)

        journey.cli("goals", "resume", goal, "--max-turns", "3")
        with journey.tty("queue", "serve") as restarted:
            wait_for(restarted, "Queue supervisor ready")
            done = wait_for_goal(journey, goal, "completed")
            receipts = json.loads(journey.cli("queue", "list", goal, "--json").stdout)
            assert len(receipts) == 3 and all(receipt["status"] == "completed" for receipt in receipts)
            trace = history(journey, goal)
            latest = next(event["request"] for event in reversed(trace) if event["request"])
            expected = sha256(result.encode()).hexdigest()
            assert trace[-1]["detail"] == f"Verified 2 report checks\nReport request {latest} · SHA-256 {expected}"
            assert done["progress"] == result and done["turns"] == 3
            assert done["spent"]["input_tokens"] == 3 * 155
            assert len(ReportProvider.requests) == 3
            stop_supervisor(restarted)
    print("A goal repaired invalid JSON and a type mismatch against its saved schema without a workspace, then recorded exact report evidence")


def newest_committed_report(root):
    class InterruptedReportProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            prompt = request["messages"][-1]["content"]
            if len(self.requests) == 1 or "Prepare the report for manual acceptance" in prompt:
                reply(self, "continue", "Expected result")
            else:
                self.chat_choice({"content": "This turn failed its response format."})

    with provider(InterruptedReportProvider) as server:
        journey = Journey(root, "stale-report", server.server_port)
        goal = start(
            journey, "Check the most recent report", "Review the current result.",
            "--check-report-exact", "Expected result",
        )
        with journey.tty("queue", "serve") as supervisor:
            wait_for(supervisor, "Queue supervisor ready")
            blocked = wait_for_goal(journey, goal, "blocked")
            assert blocked["turns"] == 2 and blocked["progress"] == "Expected result", blocked
            assert "model output is not valid JSON" in blocked["detail"]
            refused = journey.cli("goals", "complete", goal, "--evidence", "Reviewed stale report", check=False)
            assert refused.returncode == 2 and "needs a committed report" in refused.stderr
            assert state(journey, goal)["status"] == "blocked"

            manual = start(
                journey, "Prepare the report for manual acceptance", "Check the result.",
                "--check-report-exact", "Expected result", "--max-turns", "1",
            )
            wait_for_goal(journey, manual, "exhausted")
            journey.cli("goals", "complete", manual, "--evidence", "Verified the expected result")
            accepted = state(journey, manual)
            assert accepted["status"] == "completed"
            assert "Accepted by user\nVerified the expected result\nReport request " in accepted["detail"]
            assert sha256(b"Expected result").hexdigest() in accepted["detail"]
            stop_supervisor(supervisor)
    print("Manual acceptance required the latest committed report after a failed turn")


def checked_scheduled_handoff(root):
    result = "Agenda verified for Workshop"

    class ScheduledReportProvider(Fixture):
        requests = []
        drafts = 0

        def send_chat_reply(self, request):
            prompt = request["messages"][-1]["content"]
            if "Prepare the agenda for Workshop" in prompt:
                assert f'The progress string must equal "{result}"' in prompt
                type(self).drafts += 1
                reply(self, "verify", result if self.drafts == 2 else "The file exists.")
            else:
                assert "Read the accepted agenda" in prompt, prompt
                assert "Workflow artifact" in prompt and "Before review." in prompt, prompt
                reply(self, "verify", "Accepted agenda received.")

    def configure(settings):
        settings["workflows"] = {"agenda": {
            "inputs": {"event": {"type": "string"}},
            "tasks": {
                "prepare": {
                    "goal": {
                        "objective": "Prepare the agenda for {{event}}",
                        "acceptance": "Verify the result and the file.",
                        "max_turns": 1,
                        "checks": [{"path": "fixture.md", "contains": "Before review."}],
                        "report_checks": [{"equals": "Agenda verified for {{event}}"}],
                    },
                    "outputs": {"brief": {"path": "fixture.md", "type": "markdown"}},
                },
                "read": {
                    "goal": {
                        "objective": "Read the accepted agenda",
                        "acceptance": "Confirm the accepted file.",
                        "report_checks": [{"contains": "Accepted agenda received."}],
                    },
                    "inputs": {"agenda": {"task": "prepare", "output": "brief"}},
                },
            },
        }}
        settings["schedules"] = {"agenda": {
            "workflow": "agenda",
            "inputs": {"event": "Workshop"},
            "trigger": {"kind": "once", "at": iso_time(-10)},
        }}

    with provider(ScheduledReportProvider) as server:
        journey = Journey(root, "scheduled-verified-report", server.server_port, configure)
        journey.arguments.append("--share-workspace")
        preview = journey.cli("workflows", "plan", "agenda", "--input", "event=Workshop").stdout
        assert f'The progress string must equal "{result}"' in preview
        schedule = install(journey, "agenda")["id"]
        with journey.tty("queue", "serve") as first:
            wait_for(first, "Queue supervisor ready")
            wait_for_state(journey, schedule, "finished")
            launched, = events(journey, schedule, "launched")
            run = launched["workflow_run_id"]
            view = workflow_view(journey, run)
            producer = node(view, "prepare")["goal"]["id"]
            dependent = node(view, "read")["goal"]["id"]
            exhausted = wait_for_goal(journey, producer, "exhausted")
            assert "Report check 1 does not equal its expected text" in exhausted["progress"]
            assert state(journey, dependent)["turns"] == 0
            assert workflow_view(journey, run)["artifacts"][0]["publication"] is None
            refused = journey.cli("goals", "complete", producer, "--evidence", "The file passes", check=False)
            assert refused.returncode == 2 and "does not equal its expected text" in refused.stderr
            assert len(ScheduledReportProvider.requests) == 1
            kill_owner(first)

        journey.cli("goals", "resume", producer, "--max-turns", "2")
        with journey.tty("queue", "serve") as resumed:
            wait_for(resumed, "Queue supervisor ready")
            assert wait_for_goal(journey, producer, "completed")["turns"] == 2
            assert wait_for_goal(journey, dependent, "completed")["turns"] == 1
            verified = history(journey, producer)[-1]["detail"]
            assert "Verified 1 workspace file checks and 1 report checks" in verified
            assert sha256(result.encode()).hexdigest() in verified
            assert workflow_view(journey, run)["status"] == "completed"
            assert len(events(journey, schedule, "launched")) == 1
            assert len(ScheduledReportProvider.requests) == 3
            stop_supervisor(resumed)
    print("A scheduled workflow withheld its artifact and dependent through a report failure, then completed both after restart")
