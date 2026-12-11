import json
from threading import Event
from uuid import uuid4

from .fixture import Fixture, wait_for
from .goals import reply, start, stop_supervisor, wait_for_goal
from .queued_tools import advertised, batch
from .recovery import Journey, kill_owner, provider


SEARCH = "tool_search"
LOOKUP = "mcp__directory__search_accounts"
DENIED = "mcp__directory__search_internal_accounts"
REPLY = "The tool catalog search found the account."


def deferred_mcp_tools(root):
    followup_started = Event()
    release_followup = Event()

    def contract(name, description, schema_description="Search text"):
        return {
            "name": name,
            "description": description,
            "inputSchema": {"type": "object", "required": ["query"],
                            "properties": {"query": {"type": "string", "description": schema_description}}},
        }

    entries = [
        contract("search_accounts", "Search account names in the public directory."),
        contract("search_internal_accounts", "Search private account details."),
        *[contract(f"list_reports_{number}", "Browse archived reports.",
                   "Specify a date range for an archived report. " * 50) for number in range(12)],
    ]

    class Directory(Fixture):
        requests = []
        mcp_methods = []
        mcp_requests = []
        approved_calls = []
        calls = []
        before_search = []
        after_search = []
        expected_small = []
        expected_eager = []
        seen_from_worker = []

        def mcp(self, request):
            if request["method"] == "tools/list":
                tools = entries[:1] if self.path == "/mcp-small" else entries
                result = {"resultType": "complete", "tools": tools}
                self.send("application/json", json.dumps({
                    "jsonrpc": "2.0", "id": request["id"], "result": result,
                }).encode())
                return
            if request["method"] == "tools/call":
                self.calls.append(request["params"])
            super().mcp(request)

        def send_chat_reply(self, request):
            tools = advertised(request)
            latest = request["messages"][-1]
            if latest["role"] == "user":
                message = latest["content"]
                if message == "Find an account in the directory.":
                    self.before_search.append(tools)
                    self.chat_choice(batch({
                        SEARCH: {"query": "search accounts", "limit": 1},
                        LOOKUP: {"query": "premature access"},
                        DENIED: {"query": "restricted access"},
                    }), "tool_calls")
                    return
                if "small catalog" in message:
                    self.expected_small.append(tools)
                if "eager catalog" in message:
                    self.expected_eager.append(tools)
                if "Check the directory catalog from a goal" in message:
                    self.seen_from_worker.append(tools)
                    reply(self, "verify", REPLY)
                    return
                self.chat_choice({"content": REPLY})
                return
            if latest["tool_call_id"] == DENIED:
                self.after_search.append(tools)
                if len(self.after_search) == 1:
                    followup_started.set()
                    release_followup.wait(timeout=15)
                    return
                self.chat_choice(batch({LOOKUP: {"query": "fixture account"}}), "tool_calls")
                return
            self.chat_choice({"content": REPLY})

    with provider(Directory) as server:
        def configure(settings, route="large"):
            settings["mcp"] = {"directory": {"url": f"http://127.0.0.1:{server.server_port}/mcp-{route}"}}
            settings["profiles"]["general"]["tools"] = {"exclude": [DENIED]}
            settings["defaults"] = {"policy": "full-access"}

        journey = Journey(root, "mcp-tool-search", server.server_port, configure)
        request = str(uuid4())
        try:
            with journey.tty("run", "--request-id", request, "--json",
                             "Find an account in the directory.") as owner:
                assert followup_started.wait(timeout=10), owner.logfile_read.text()
                assert not Directory.calls
                assert len(Directory.before_search) == 1
                first, = Directory.before_search
                assert SEARCH in first and "files_read" in first
                assert not any(name.startswith("mcp__") for name in first)
                assert {name for name in Directory.after_search[0] if name.startswith("mcp__")} == {LOOKUP}

                receipts = [event["result"] for event in journey.events(request)
                            if event["event"] == "tool_finished"]
                search, early, forbidden = receipts
                assert search["name"] == SEARCH and search["status"] == "completed"
                assert [item["name"] for item in json.loads(search["content"])] == [LOOKUP]
                assert (early["name"], early["status"]) == (LOOKUP, "denied")
                assert (forbidden["name"], forbidden["status"]) == (DENIED, "denied")
                kill_owner(owner)
            release_followup.set()

            recovered = journey.cli("queue", "recover", request, "--json")
            assert REPLY in recovered.stdout
            assert Directory.after_search == [Directory.after_search[0]] * 2
            assert len(Directory.calls) == 1, Directory.calls
            call, = Directory.calls
            assert call["name"] == "search_accounts" and call["arguments"] == {"query": "fixture account"}, call
            assert journey.receipt(request)["status"] == "completed"
            events = journey.events(request)
            assert sum(event["event"] == "tool_finished" and event["result"]["name"] == SEARCH
                       for event in events) == 1

            small = Journey(root, "mcp-tool-search-small", server.server_port,
                            lambda settings: configure(settings, "small"))
            small.cli("run", "Use the small catalog.")
            assert len(Directory.expected_small) == 1
            assert LOOKUP in Directory.expected_small[0] and SEARCH not in Directory.expected_small[0]

            def eager_catalog(settings):
                configure(settings)
                settings["profiles"]["general"]["tools"]["exclude"].append(SEARCH)

            eager = Journey(root, "mcp-tool-search-eager", server.server_port, eager_catalog)
            eager.cli("run", "Load the eager catalog.")
            assert len(Directory.expected_eager) == 1
            exposed = Directory.expected_eager[0]
            assert LOOKUP in exposed and SEARCH not in exposed and DENIED not in exposed
            assert sum(name.startswith("mcp__") for name in exposed) == len(entries) - 1

            goal = start(journey, "Check the directory catalog from a goal.", "Review the tool catalog.")
            with journey.tty("queue", "serve") as supervisor:
                wait_for(supervisor, "Queue supervisor ready")
                wait_for_goal(journey, goal, "awaiting_verification")
                assert len(Directory.seen_from_worker) == 1
                assert SEARCH in Directory.seen_from_worker[0] and LOOKUP not in Directory.seen_from_worker[0]
                stop_supervisor(supervisor)
        finally:
            release_followup.set()
            server.shutdown()
    print("Large MCP catalogs disclosed matching tools after search, survived recovery, and preserved worker authority and eager loading")
