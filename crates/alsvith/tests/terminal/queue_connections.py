from copy import deepcopy
import json
from threading import Event
from uuid import uuid4

import pexpect

from .fixture import Fixture, write_config
from .queued_tools import advertised, enqueue
from .recovery import Journey, kill_owner, provider


def queue_connections(root):
    initial = {}
    held, release = Event(), Event()
    discovering, release_discovery = Event(), Event()
    recovery_prompt = "Resume the pending workshop lookup."
    notes = "mcp__notes__lookup"

    class ConnectorProbe(Fixture):
        requests = []
        mcp_methods = []
        mcp_requests = []
        approved_calls = []
        notes_offline = False
        pause_discovery = False

        def send_chat_reply(self, request):
            if request["messages"][-1]["content"] == recovery_prompt and not held.is_set():
                held.set()
                release.wait(timeout=12)
                return
            self.chat_choice({"content": "Workshop note recorded."})

        def mcp(self, request):
            if self.path == "/mcp-notes" and request["method"] == "tools/list":
                if self.notes_offline:
                    self.send("application/json", b"{}", status=503)
                    return
                if self.pause_discovery:
                    discovering.set()
                    release_discovery.wait(timeout=12)
                    return
            super().mcp(request)

    def expect_only_notes_discovery():
        assert [(path, method) for path, method, _ in ConnectorProbe.mcp_requests] == [
            ("/mcp-notes", "server/discover"), ("/mcp-notes", "tools/list"),
        ]
        assert {name for name in advertised(ConnectorProbe.requests[-1]) if name.startswith("mcp__")} == {notes}

    with provider(ConnectorProbe) as server:
        endpoint = f"http://127.0.0.1:{server.server_port}"

        def configure(settings):
            settings["agents"]["reviewer"] = {"instructions": "Review workshop notes."}
            settings["mcp"] = {
                "notes": {"url": endpoint + "/mcp-notes"},
                "calendar": {"url": endpoint + "/mcp-original"},
            }
            initial.update(deepcopy(settings))

        journey = Journey(root, "claimed-queue-connectors", server.server_port, configure)
        config = journey.workspace.parent / "config.lua"
        request = str(uuid4())
        enqueue(journey, request, "Record a note with the original connectors.")

        edited = deepcopy(initial)
        edited["mcp"]["calendar"]["url"] = endpoint + "/mcp-replacement"
        edited["mcp"]["later"] = {"url": endpoint + "/mcp-later"}
        write_config(config, edited)
        ConnectorProbe.mcp_requests.clear()
        refused = journey.cli("--agent", "reviewer", "queue", "run", request, check=False)
        assert refused.returncode != 0 and 'uses agent "general"' in refused.stderr, refused.stderr
        assert ConnectorProbe.mcp_requests == []

        journey.cli("queue", "run", request)
        expect_only_notes_discovery()
        ConnectorProbe.mcp_requests.clear()
        idle = journey.cli("queue", "run", request)
        assert "No on-demand request ran" in idle.stderr and ConnectorProbe.mcp_requests == []

        stable = deepcopy(initial)
        stable["mcp"].pop("calendar")
        write_config(config, stable)
        request = str(uuid4())
        enqueue(journey, request, recovery_prompt)
        try:
            with journey.tty("queue", "run", request, "--json") as worker:
                assert held.wait(timeout=8), worker.logfile_read.text()
                kill_owner(worker)
            release.set()
            assert journey.receipt(request)["status"] == "interrupted"

            write_config(config, edited)
            ConnectorProbe.mcp_requests.clear()
            journey.cli("queue", "recover", request)
            expect_only_notes_discovery()
            assert journey.receipt(request)["status"] == "completed"

            write_config(config, stable)
            request = str(uuid4())
            enqueue(journey, request, "Continue while the admitted notes connector is unavailable.")
            ConnectorProbe.notes_offline = True
            output = journey.cli("queue", "run", request, "--json").stdout
            warning, = [line for line in map(json.loads, output.splitlines())
                        if line["event"] == "mcp_unavailable"]
            assert warning["server"] == "notes" and warning["run_id"] == request
            assert warning["sequence"] is None and "HTTP 503" in warning["summary"]
            assert journey.receipt(request)["status"] == "completed"

            ConnectorProbe.notes_offline = False
            request = str(uuid4())
            enqueue(journey, request, "Cancel the note before its tools load.")
            model_requests = len(ConnectorProbe.requests)
            ConnectorProbe.pause_discovery = True
            with journey.tty("queue", "run", request, "--json") as worker:
                assert discovering.wait(timeout=8), worker.logfile_read.text()
                assert journey.receipt(request)["status"] == "running"
                journey.cli("queue", "cancel", request)
                worker.expect(pexpect.EOF)
            assert journey.receipt(request)["status"] == "cancelled"
            assert len(ConnectorProbe.requests) == model_requests
        finally:
            release.set()
            release_discovery.set()
            server.shutdown()
    print("Local queue claim and recovery contacted only admitted MCP definitions, reported discovery failure, and honored cancellation")
