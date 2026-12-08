import json

from .background import wait_for_value
from .fixture import Fixture, tool_call, wait_for
from .goals import stop_supervisor
from .queued_tools import admission, advertised
from .recovery import Journey, provider
from .supervisor_mcp import submit


LOOKUP = "mcp__calendar__lookup"


def http_session_expiration(root):
    class ExpiringCalendar(Fixture):
        requests = []
        sessions = []
        calls = []
        expired = False

        def send_chat_reply(self, request):
            if request["messages"][-1]["role"] == "tool":
                self.chat_choice({"content": "The calendar lookup returned a receipt."})
            else:
                call = tool_call("lookup", LOOKUP, {"query": "workshop"})
                self.chat_choice(call, "tool_calls")

        def mcp(self, request):
            method = request["method"]
            if method == "server/discover":
                self.send("application/json", b"{}", status=405)
                return
            if method == "initialize":
                label = f"fixture-session-{len(self.sessions) + 1}"
                assert self.headers.get("MCP-Session-Id") is None
                self.sessions.append(label)
                result = {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}}}
                response = self.rpc_result(request, result)
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(response)))
                self.send_header("MCP-Session-Id", label)
                self.end_headers()
                self.wfile.write(response)
                return

            session = self.headers.get("MCP-Session-Id")
            assert session in self.sessions
            if method == "tools/call":
                self.calls.append(session)
            if self.expired and session == self.sessions[0]:
                self.send("application/json", b"{}", status=404)
                return
            if method == "notifications/initialized":
                self.send("application/json", b"", status=202)
                return
            if method == "tools/list":
                names = ["lookup"] if len(self.sessions) == 1 else ["lookup", "later"]
                result = {"tools": [{"name": name, "inputSchema": {"type": "object"}} for name in names]}
            else:
                assert method == "tools/call" and request["params"]["name"] == "lookup"
                result = {"content": [{"type": "text", "text": "The workshop appears in the calendar."}]}
            self.send("application/json", self.rpc_result(request, result))

        def rpc_result(self, request, result):
            return json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}).encode()

    def review(journey, session):
        item, = wait_for_value(lambda: journey.reviews(session))
        assert item["review"]["tool"] == LOOKUP
        return item["review"]["id"]

    def pending(journey, session):
        return json.loads(journey.cli("sessions", "pending", session, "--json").stdout)

    with provider(ExpiringCalendar) as server:
        def configure(settings):
            settings["mcp"] = {"calendar": {"url": f"http://127.0.0.1:{server.server_port}/mcp-calendar"}}

        journey = Journey(root, "expired-http-mcp-session", server.server_port, configure)
        with journey.tty("queue", "serve", "--listen") as supervisor:
            wait_for(supervisor, "Control socket")
            first = submit(journey, "Read the workshop calendar.")
            journey.cli("review", "approve", review(journey, first))
            wait_for_value(lambda: journey.receipt(first)["status"] == "completed")

            stale = submit(journey, "Look up the next workshop.")
            approved_later = submit(journey, "Look up another workshop.")
            failing_review = review(journey, stale)
            later_review = review(journey, approved_later)
            ExpiringCalendar.expired = True
            journey.cli("review", "approve", failing_review)
            wait_for_value(lambda: journey.receipt(stale)["status"] == "needs_reconciliation")
            assert "MCP HTTP session expired" in journey.receipt(stale)["detail"]
            retained = pending(journey, stale)
            assert len(retained) == 1

            journey.cli("review", "approve", later_review)
            wait_for_value(lambda: journey.receipt(approved_later)["status"] == "completed")
            stopped, = [event["result"] for event in journey.events(approved_later)
                        if event["event"] == "tool_finished"]
            assert stopped["status"] == "failed" and "closed before dispatch" in stopped["content"]
            old, = ExpiringCalendar.sessions
            assert ExpiringCalendar.calls == [old, old]
            assert not pending(journey, approved_later)

            renewed = submit(journey, "Read the workshop calendar in a new turn.")
            snapshot = admission(journey, renewed)["mcp"]["calendar"]
            assert set(snapshot["tools"]) == {LOOKUP}
            journey.cli("review", "approve", review(journey, renewed))
            wait_for_value(lambda: journey.receipt(renewed)["status"] == "completed")
            original, replacement = ExpiringCalendar.sessions
            assert original != replacement and ExpiringCalendar.calls == [original, original, replacement]
            assert pending(journey, stale) == retained
            assert all("mcp__calendar__later" not in advertised(request)
                       for request in ExpiringCalendar.requests)
            stop_supervisor(supervisor)
        server.shutdown()
    print("Expired HTTP MCP kept its uncertain receipt, stopped a prepared action, and negotiated a fresh session for later work")
