from .fixture import Fixture, wait_for
from .goals import reply, start, stop_supervisor, wait_for_goal
from .queued_tools import advertised, batch, results
from .recovery import Journey, provider
from .schedules import events, install, iso_time, wait_for_state, workflow, write_settings
from .workflows import node, workflow_view


READ = "files_read"
LOOKUP = "code_lookup"


def goal_catalog_upgrade(root):
    due = iso_time(-60)

    class CatalogProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            if request["messages"][-1]["role"] == "tool":
                reply(self, "verify", "The admitted file read is ready for review.")
                return
            self.chat_choice(batch({
                READ: {"path": "fixture.md"},
                LOOKUP: {"path": "fixture.rs", "operation": "symbols"},
            }), "tool_calls")

    def configure(settings):
        settings["profiles"]["general"]["tools"] = {"default": "off", "include": [READ, LOOKUP]}
        workflow(settings)
        settings["schedules"] = {"workshop": {
            "workflow": "digest", "inputs": {"topic": "workshop"},
            "trigger": {"kind": "once", "at": due},
        }}

    with provider(CatalogProvider) as server:
        journey = Journey(root, "goal-catalog-upgrade", server.server_port, configure)
        (journey.workspace / "fixture.rs").write_text("fn fixture() {}\n")
        goal = start(journey, "Review the saved notes.", "Check the result.", "--paused")
        schedule = install(journey, "workshop", "--paused")["id"]

        def expanded(settings):
            configure(settings)
            settings["language_servers"] = {"fixture": {
                "command": ["/usr/bin/false"], "extensions": ["rs"],
            }}

        write_settings(journey, expanded, server.server_port)
        assert LOOKUP in journey.cli("tools", "list", "--json").stdout

        with journey.tty("--policy", "read-only", "queue", "serve") as supervisor:
            wait_for(supervisor, "Queue supervisor ready")
            journey.cli("goals", "resume", goal)
            journey.cli("schedules", "resume", schedule)
            wait_for_goal(journey, goal, "blocked")
            wait_for_state(journey, schedule, "blocked")
            assert not CatalogProvider.requests
            stop_supervisor(supervisor)

        with journey.tty("queue", "serve") as supervisor:
            wait_for(supervisor, "Queue supervisor ready")
            journey.cli("goals", "resume", goal)
            journey.cli("schedules", "resume", schedule)
            wait_for_goal(journey, goal, "awaiting_verification")
            wait_for_state(journey, schedule, "finished")
            launched, = events(journey, schedule, "launched")
            run = workflow_view(journey, launched["workflow_run_id"])
            scheduled = node(run, "brief")["goal"]["id"]
            wait_for_goal(journey, scheduled, "awaiting_verification")
            for session in (goal, scheduled):
                assert results(journey, session) == {READ: "completed", LOOKUP: "denied"}
            catalogs = [advertised(request) for request in CatalogProvider.requests
                        if request["messages"][-1]["role"] == "user"]
            assert catalogs == [{READ}, {READ}]
            stop_supervisor(supervisor)
        server.shutdown()
    print("Saved goals and schedules kept their tool grants after a built-in became available")
