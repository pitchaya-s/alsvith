from copy import deepcopy
import json

from .fixture import Fixture, wait_for, write_config
from .goals import reply, start, stop_supervisor, wait_for_goal
from .queued_tools import admission, advertised, batch
from .recovery import Journey, provider
from .schedules import events, install, iso_time, wait_for_state, workflow, workflows
from .workflows import node, workflow_view


LOOKUP = "mcp__calendar__lookup"
LATER = "mcp__calendar__later"


def goal_mcp(root):
    original = {}
    due = iso_time(-60)

    class GoalConnector(Fixture):
        requests = []
        mcp_methods = []
        mcp_requests = []
        approved_calls = []
        added_tool = False

        def send_chat_reply(self, request):
            if request["messages"][-1]["role"] == "tool":
                reply(self, "verify", "The admitted calendar confirmed the workshop.")
            else:
                self.chat_choice(batch({LOOKUP: {"query": "workshop"}, LATER: {}}), "tool_calls")

        def mcp(self, request):
            if request["method"] != "tools/list":
                return super().mcp(request)
            self.mcp_methods.append(request["method"])
            self.mcp_requests.append((self.path, request["method"], {}))
            tools = [{"name": "lookup", "inputSchema": {"type": "object"}}]
            if self.added_tool:
                tools.append({"name": "later", "inputSchema": {"type": "object"}})
            body = json.dumps({"jsonrpc": "2.0", "id": request["id"],
                               "result": {"resultType": "complete", "tools": tools}}).encode()
            self.send("application/json", body)

    with provider(GoalConnector) as server:
        endpoint = f"http://127.0.0.1:{server.server_port}"

        def configure(settings):
            settings["mcp"] = {"calendar": {"url": endpoint + "/mcp-original"}}
            settings["profiles"]["general"]["tools"] = {"default": "off", "include": ["files_read"]}
            settings["profiles"]["reader"] = {
                "agent": "general", "provider": "local",
                "tools": {"default": "off", "include": [LOOKUP, LATER]},
            }
            settings["policies"] = {"automatic": {"integration": "allow"}}
            settings["defaults"] = {"policy": "automatic"}
            workflow(settings, "reader")
            settings["schedules"] = {"workshop": {
                "workflow": "digest", "inputs": {"topic": "workshop"},
                "trigger": {"kind": "once", "at": due},
            }}
            original.update(deepcopy(settings))

        journey = Journey(root, "goal-and-schedule-connectors", server.server_port, configure)
        config = journey.workspace.parent / "config.lua"
        goal = start(journey, "Check the workshop calendar.", "Review the published entry.",
                     "--profile", "reader", "--paused")
        schedule = install(journey, "workshop", "--paused")["id"]
        assert GoalConnector.mcp_methods.count("tools/list") == 2
        GoalConnector.mcp_methods.clear()
        GoalConnector.mcp_requests.clear()

        edited = deepcopy(original)
        edited["profiles"]["reader"]["mcp"] = {"calendar": {"url": endpoint + "/mcp-replacement"}}
        write_config(config, edited)
        with journey.tty("queue", "serve", "--worker", "reader") as supervisor:
            wait_for(supervisor, "Queue worker · reader")
            journey.cli("goals", "resume", goal)
            journey.cli("schedules", "resume", schedule)
            blocked_goal = wait_for_goal(journey, goal, "blocked")
            blocked_schedule = wait_for_state(journey, schedule, "blocked")
            assert "original goal execution settings" in blocked_goal["detail"]
            assert 'Worker "reader" settings changed' in blocked_schedule["detail"]
            assert not GoalConnector.mcp_requests and not GoalConnector.requests and not workflows(journey)
            stop_supervisor(supervisor)

        write_config(config, original)
        GoalConnector.added_tool = True
        with journey.tty("queue", "serve", "--worker", "reader") as supervisor:
            wait_for(supervisor, "Queue worker · reader")
            assert not GoalConnector.mcp_requests
            journey.cli("goals", "resume", goal)
            journey.cli("schedules", "resume", schedule)
            wait_for_goal(journey, goal, "awaiting_verification")
            wait_for_state(journey, schedule, "finished")
            launched, = events(journey, schedule, "launched")
            run = workflow_view(journey, launched["workflow_run_id"])
            scheduled_goal = node(run, "brief")["goal"]["id"]
            wait_for_goal(journey, scheduled_goal, "awaiting_verification")

            for session in (goal, scheduled_goal):
                request, = json.loads(journey.cli("queue", "list", session, "--json").stdout)
                tools = admission(journey, request["request_id"])["mcp"]["calendar"]
                assert tools["state"] == "discovered" and set(tools["tools"]) == {LOOKUP}
                statuses = {event["result"]["name"]: event["result"]["status"]
                            for event in journey.events(session) if event["event"] == "tool_finished"}
                assert statuses == {LOOKUP: "completed", LATER: "denied"}
            catalogs = [advertised(request) for request in GoalConnector.requests
                        if request["messages"][-1]["role"] == "user"]
            assert catalogs == [{LOOKUP}, {LOOKUP}]
            assert GoalConnector.mcp_methods.count("server/discover") == 1
            assert GoalConnector.mcp_methods.count("tools/list") == 1
            assert [call["name"] for call in GoalConnector.approved_calls] == ["lookup", "lookup"]
            assert {path for path, _, _ in GoalConnector.mcp_requests} == {"/mcp-original"}
            stop_supervisor(supervisor)
        server.shutdown()
    print("A goal and a scheduled worker rejected a replacement URL before discovery and used their saved tool contracts after restore")
