from copy import deepcopy
import json
from threading import Event
from uuid import uuid4

from .fixture import Fixture, tool_call, write_config
from .recovery import Journey, kill_owner, provider


READ = "files_read"
EDIT = "files_replace"
SCRIPT = "lua_workshop_total"
DELEGATE = "agents_delegate"
LOOKUP = "mcp__calendar__lookup"
CHANGED = "mcp__calendar__changed"
LATE = "mcp__calendar__late"
EMPTY_LATE = "mcp__empty__late"
REPLY = "The workshop request has a receipt."


def batch(calls):
    proposals = []
    for name, arguments in calls.items():
        proposal, = tool_call(name, name, arguments)["tool_calls"]
        proposal["index"] = len(proposals)
        proposals.append(proposal)
    return {"tool_calls": proposals}


def advertised(request):
    return {item["function"]["name"] for item in request.get("tools") or []}


def admission(journey, request):
    return json.loads(journey.cli("queue", "tools", request, "--json").stdout)


def enqueue(journey, request, prompt):
    result = journey.cli("run", "--request-id", request, "--enqueue", "--json", prompt)
    return json.loads(result.stdout)


def results(journey, session):
    return {event["result"]["name"]: event["result"]["status"] for event in journey.events(session)
            if event["event"] == "tool_finished"}


def queued_local_tools(root):
    calls = {
        EDIT: {"path": "fixture.md", "old": "Before review.", "new": "Edited heading."},
        SCRIPT: {},
        DELEGATE: {"profile": "reviewer", "task": "Review the workshop agenda."},
        READ: {"path": "fixture.md"},
    }
    catalogs = []
    initial = {}
    prompt = "Review, count and read the workshop notes."

    class LocalCatalog(Fixture):
        requests = []

        def send_chat_reply(self, request):
            latest = request["messages"][-1]
            if latest["role"] == "tool":
                self.chat_choice({"content": REPLY})
                return
            catalogs.append(advertised(request))
            if latest["content"] == prompt:
                self.chat_choice(batch(calls), "tool_calls")
            else:
                self.chat_choice({"content": REPLY})

    def configure(settings):
        settings["agents"]["general"]["delegation"] = {"profiles": ["reviewer"]}
        settings["agents"]["reviewer"] = {"instructions": "Check the agenda wording."}
        settings["profiles"]["reviewer"] = {"agent": "reviewer"}
        settings["profiles"]["general"]["tools"] = {
            "default": "off", "include": [READ, SCRIPT, DELEGATE],
        }
        settings["custom_tools"] = {"workshop_total": {
            "description": "Count the seats in the workshop fixture.",
            "input_schema": {"type": "object"},
            "script": "return { total = 28 }",
        }}
        settings["defaults"] = {"policy": "automatic"}
        settings["policies"] = {"automatic": {"workspace_edit": "allow"}}
        initial.update(deepcopy(settings))

    with provider(LocalCatalog) as server:
        journey = Journey(root, "admitted-local-tools", server.server_port, configure)
        config = journey.workspace.parent / "config.lua"
        request, narrow = str(uuid4()), str(uuid4())
        receipt = enqueue(journey, request, prompt)
        enqueue(journey, narrow, "Continue after narrowing the tool selection.")
        snapshot = admission(journey, request)
        assert snapshot["builtins"] == [READ]
        assert set(snapshot["lua"]) == {SCRIPT} and len(snapshot["lua"][SCRIPT]) == 64
        assert len(snapshot["delegation"]) == 64
        assert "return" not in json.dumps(snapshot)

        updated = deepcopy(initial)
        updated["profiles"]["general"]["tools"]["include"].append(EDIT)
        updated["custom_tools"]["workshop_total"]["script"] = "return { total = 29 }"
        updated["agents"]["reviewer"]["instructions"] = "Check a different workshop agenda."
        write_config(config, updated)
        assert enqueue(journey, request, prompt) == receipt
        assert admission(journey, request) == snapshot
        journey.cli("queue", "run", request)
        assert catalogs == [{READ}]
        assert results(journey, request) == {
            EDIT: "denied", SCRIPT: "denied", DELEGATE: "denied", READ: "completed",
        }
        assert journey.file.read_text() == "Before review.\n"
        assert json.loads(journey.cli("agents", "list", request, "--json").stdout) == []

        updated["profiles"]["general"]["tools"]["include"].remove(READ)
        write_config(config, updated)
        journey.cli("queue", "run", narrow)
        assert catalogs[-1] == set()
        server.shutdown()
    print("Queued tool identity survived a stable ID retry, and a worker could further narrow it")


def queued_mcp_tools(root):
    initial = {}
    catalogs = []
    first_inference, release = Event(), Event()
    discovered_prompt = "Find the workshop using the discovered calendar contract."
    deferred_prompt = "Find the workshop after its calendar returns."

    class McpCatalog(Fixture):
        requests = []
        mcp_methods = []
        mcp_requests = []
        approved_calls = []
        offline = False
        expanded = False
        lookup_type = "boolean"
        legacy_protocol = None

        def send_chat_reply(self, request):
            latest = request["messages"][-1]
            if latest["role"] == "tool":
                self.chat_choice({"content": REPLY})
                return
            catalogs.append(advertised(request))
            calls = {LOOKUP: {"query": "workshop"}, LATE: {}}
            if latest["content"] == discovered_prompt:
                calls.update({CHANGED: {}, EMPTY_LATE: {}})
            elif latest["content"] == deferred_prompt and not first_inference.is_set():
                first_inference.set()
                release.wait(timeout=12)
                return
            self.chat_choice(batch(calls), "tool_calls")

        def mcp(self, request):
            method = request["method"]
            if self.legacy_protocol:
                if method == "server/discover":
                    self.send("application/json", b"{}", status=405)
                    return
                if method == "initialize":
                    self.reply_mcp(request, {"protocolVersion": self.legacy_protocol,
                                             "capabilities": {"tools": {}}})
                    return
                if method == "notifications/initialized":
                    self.send("application/json", b"", status=202)
                    return
            if method != "tools/list":
                return super().mcp(request)
            if self.offline:
                self.send("application/json", b"{}", status=503)
                return

            tools = []
            if self.path != "/mcp-empty":
                for name, value_type in [("lookup", self.lookup_type),
                                         ("changed", "string" if self.expanded else "boolean")]:
                    tools.append({
                        "name": name,
                        "inputSchema": {"type": "object"},
                        "outputSchema": {"type": "object", "properties": {"exists": {"type": value_type}},
                                         "required": ["exists"]},
                    })
            if self.expanded:
                tools.append({"name": "late", "inputSchema": {"type": "object"}})
            self.reply_mcp(request, {"resultType": "complete", "tools": tools})

        def reply_mcp(self, request, result):
            body = json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}).encode()
            self.send("application/json", body)

    with provider(McpCatalog) as server:
        def configure(settings):
            endpoint = f"http://127.0.0.1:{server.server_port}"
            settings["mcp"] = {"calendar": {"url": endpoint + "/mcp-calendar"},
                               "empty": {"url": endpoint + "/mcp-empty"}}
            settings["profiles"]["general"]["tools"] = {
                "default": "off", "include": [LOOKUP, CHANGED, LATE, EMPTY_LATE],
            }
            settings["defaults"] = {"policy": "automatic"}
            settings["policies"] = {"automatic": {"integration": "allow"}}
            initial.update(deepcopy(settings))

        journey = Journey(root, "admitted-mcp-tools", server.server_port, configure)
        config = journey.workspace.parent / "config.lua"
        request = str(uuid4())
        enqueue(journey, request, discovered_prompt)
        snapshot = admission(journey, request)["mcp"]
        assert snapshot["empty"] == {"state": "discovered", "tools": {}}
        assert snapshot["calendar"]["state"] == "discovered"
        assert set(snapshot["calendar"]["tools"]) == {LOOKUP, CHANGED}

        McpCatalog.expanded = True
        journey.cli("queue", "run", request)
        assert catalogs == [{LOOKUP}]
        assert results(journey, request) == {
            LOOKUP: "completed", CHANGED: "denied", LATE: "denied", EMPTY_LATE: "denied",
        }
        assert [call["name"] for call in McpCatalog.approved_calls] == ["lookup"]

        McpCatalog.offline = True
        narrowed = deepcopy(initial)
        narrowed["mcp"].pop("empty")
        narrowed["profiles"]["general"]["tools"]["include"] = [LOOKUP]
        write_config(config, narrowed)
        request = str(uuid4())
        enqueue(journey, request, deferred_prompt)
        snapshot = admission(journey, request)
        assert snapshot["mcp"] == {"calendar": {"state": "deferred"}}
        assert snapshot["mcp_profile"]["include"] == [LOOKUP]
        McpCatalog.offline = False
        write_config(config, initial)
        try:
            with journey.tty("queue", "run", request, "--json") as worker:
                assert first_inference.wait(timeout=8), worker.logfile_read.text()
                kill_owner(worker)
            release.set()
            assert journey.receipt(request)["status"] == "interrupted"

            McpCatalog.lookup_type = "string"
            refused = journey.cli("queue", "recover", request, check=False)
            assert refused.returncode != 0 and "execution settings changed" in refused.stderr, refused.stderr
            assert catalogs == [{LOOKUP}, {LOOKUP}]

            McpCatalog.lookup_type = "boolean"
            journey.cli("queue", "recover", request)
            assert journey.receipt(request)["status"] == "completed"
            assert catalogs == [{LOOKUP}, {LOOKUP}, {LOOKUP}]
            assert results(journey, request) == {LOOKUP: "completed", LATE: "denied"}
            assert [call["name"] for call in McpCatalog.approved_calls] == ["lookup", "lookup"]

            McpCatalog.legacy_protocol = "2025-06-18"
            request = str(uuid4())
            enqueue(journey, request, "Use the previously discovered calendar protocol.")
            assert LOOKUP in admission(journey, request)["mcp"]["calendar"]["tools"]
            McpCatalog.legacy_protocol = "2025-11-25"
            journey.cli("queue", "run", request)
            assert catalogs[-1] == set()
            assert results(journey, request) == {LOOKUP: "denied", LATE: "denied"}
            assert len(McpCatalog.approved_calls) == 2
        finally:
            release.set()
            server.shutdown()
    print("Known MCP contracts excluded additions, schema changes, and protocol changes. Deferred discovery and recovery retained their bounds")
