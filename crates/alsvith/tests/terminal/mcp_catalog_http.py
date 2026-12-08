import json
from queue import Empty, Queue
from threading import Event
from time import sleep

from .background import wait_for_value
from .fixture import Fixture, tool_call, wait_for
from .goals import stop_supervisor
from .mcp_catalog import PREFIX, catalog, with_prefix
from .recovery import Journey, provider
from .supervisor_mcp import submit


SESSION = "catalog-watch-fixture"
SUBSCRIPTION_ID = "io.modelcontextprotocol/subscriptionId"
CHANGED = "notifications/tools/list_changed"
ANNOUNCE = "Publish a new workshop record."


def sse(message):
    return f"data: {json.dumps({'jsonrpc': '2.0', **message})}\r\n\r\n".encode()


class ToolFeed:
    def __init__(self, request):
        self.subscription = request["id"] if request else None
        self.messages = Queue()
        self.closed = Event()

    def params(self, subscription=None):
        return {"_meta": {SUBSCRIPTION_ID: subscription or self.subscription}} if self.subscription else {}

    def send(self, message):
        flushed = Event()
        self.messages.put((message, flushed))
        assert flushed.wait(timeout=5)


def http_catalog_refresh(root):
    for mode in ("subscription", "legacy-listener", "inline-only", "profile-opt-out"):
        run_listener_journey(root, mode)
    print("HTTP catalogs refreshed over correlated subscriptions, legacy GET and inline SSE. Profile opt-out prevented a feed")


def run_listener_journey(root, mode):
    legacy = mode in ("legacy-listener", "inline-only")
    stopped = Event()

    class Calendar(Fixture):
        requests = []
        names = ["lookup"]
        feeds = []
        methods = []
        catalogs = {}

        def send_chat_reply(self, request):
            latest = request["messages"][-1]
            if latest["role"] == "user":
                self.catalogs[latest["content"]] = catalog(request)
                if latest["content"] == ANNOUNCE:
                    self.chat_choice(tool_call("announce", PREFIX + "lookup", {}), "tool_calls")
                    return
            self.chat_choice({"content": "The calendar is ready."})

        def do_GET(self):
            if not self.path.startswith("/mcp"):
                return super().do_GET()
            self.methods.append("GET")
            assert legacy and self.headers["Accept"] == "text/event-stream"
            assert self.headers["MCP-Session-Id"] == SESSION
            assert self.headers["MCP-Protocol-Version"] == "2025-11-25"
            if mode == "inline-only":
                return self.send("text/plain", b"", status=405)
            self.listen()

        def rpc(self, request, **result):
            if not legacy:
                result["resultType"] = "complete"
            return {"jsonrpc": "2.0", "id": request["id"], "result": result}

        def mcp(self, request):
            method = request["method"]
            self.methods.append(method)
            tools = {"tools": {"listChanged": True}}
            if method == "server/discover":
                if legacy:
                    return self.send("application/json", b"{}", status=405)
                reply = self.rpc(request, supportedVersions=["2026-07-28"], capabilities=tools)
            elif method == "initialize":
                assert legacy
                body = json.dumps(self.rpc(request, protocolVersion="2025-11-25", capabilities=tools)).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.send_header("MCP-Session-Id", SESSION)
                self.end_headers()
                self.wfile.write(body)
                return
            elif method == "notifications/initialized":
                return self.send("application/json", b"", status=202)
            elif method == "subscriptions/listen":
                assert mode == "subscription" and self.headers["MCP-Method"] == method
                assert self.headers["MCP-Protocol-Version"] == "2026-07-28"
                assert request["params"]["notifications"] == {"toolsListChanged": True}
                return self.listen(request)
            elif method == "tools/list":
                reply = self.rpc(request, tools=[
                    {"name": name, "inputSchema": {"type": "object"}} for name in self.names
                ])
            else:
                assert method == "tools/call" and request["params"]["name"] == "lookup"
                # In 2025 this notification is valid on a request stream, even with no GET.
                if legacy:
                    self.names.append("inline_record")
                reply = self.rpc(request, content=[{"type": "text", "text": "Calendar published."}])
                return self.send("text/event-stream", sse({"method": CHANGED}) + sse(reply))
            self.send("application/json", json.dumps(reply).encode())

        def listen(self, request=None):
            feed = ToolFeed(request)
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            try:
                self.wfile.write(b"retry: 1700\r\n\r\n")
                if request:
                    self.wfile.write(sse({
                        "method": "notifications/subscriptions/acknowledged",
                        "params": {**feed.params(), "notifications": {"toolsListChanged": True}},
                    }))
                self.wfile.flush()
                self.feeds.append(feed)
                while not stopped.is_set():
                    try:
                        message, flushed = feed.messages.get(timeout=0.08)
                    except Empty:
                        self.wfile.write(b": heartbeat\r\n\r\n")
                        self.wfile.flush()
                        continue
                    self.wfile.write(sse(message))
                    self.wfile.flush()
                    flushed.set()
            except (BrokenPipeError, ConnectionResetError):
                pass
            finally:
                feed.closed.set()

    with provider(Calendar) as server:
        def configure(settings):
            settings["mcp"] = {"calendar": {"url": f"http://127.0.0.1:{server.server_port}/mcp-calendar"}}
            settings["policies"] = {"automatic": {"integration": "allow"}}
            settings["defaults"] = {"policy": "automatic"}
            if mode == "profile-opt-out":
                settings["profiles"]["general"]["mcp"] = {"calendar": {"watch_tool_list": False}}

        journey = Journey(root, "http-catalog-" + mode, server.server_port, configure)
        if mode == "profile-opt-out":
            info = json.loads(journey.cli("mcp", "show", "calendar", "--json").stdout)
            assert info["watch_tool_list"] is False

        def ask(prompt):
            request = submit(journey, prompt)
            wait_for_value(lambda: journey.receipt(request)["status"] == "completed")
            return Calendar.catalogs[prompt]

        try:
            with journey.tty("queue", "serve", "--listen") as worker:
                wait_for(worker, "Control socket")
                assert ask("Browse the workshop calendar.") == with_prefix(["lookup"])
                if mode in ("subscription", "legacy-listener"):
                    feed = wait_for_value(lambda: Calendar.feeds)[0]
                    Calendar.names.append("live_record")
                    feed.send({"method": CHANGED, "params": feed.params()})
                    sleep(0.12)
                    assert ask("Use the calendar feed.") == with_prefix(Calendar.names)
                if mode == "subscription":
                    prior = with_prefix(Calendar.names)
                    list_count = Calendar.methods.count("tools/list")
                    Calendar.names.append("gap_record")
                    feed.send({"method": CHANGED, "params": feed.params("unrelated-subscription")})
                    sleep(0.12)
                    assert ask("Ignore a different subscription.") == prior
                    assert ask(ANNOUNCE) == prior
                    assert ask("Ignore an unsolicited current HTTP notification.") == prior
                    assert Calendar.methods.count("tools/list") == list_count
                    feed.send({"id": feed.subscription, "result": {"resultType": "complete", **feed.params()}})
                    assert feed.closed.wait(timeout=5)
                    assert ask("Check records during disconnect.") == with_prefix(Calendar.names)
                    assert Calendar.methods.count("subscriptions/listen") == 1
                    sleep(1.75)
                    assert ask("Open a fresh calendar feed.") == with_prefix(Calendar.names)
                    replacement = wait_for_value(lambda: Calendar.feeds[1:] or None)[0]
                    assert replacement.subscription != feed.subscription
                    Calendar.names.append("renewed_record")
                    replacement.send({"method": CHANGED, "params": replacement.params()})
                    sleep(0.12)
                    assert ask("Read changes after reconnecting.") == with_prefix(Calendar.names)
                    assert "GET" not in Calendar.methods
                if legacy:
                    ask(ANNOUNCE)
                    assert ask("Read the result of inline publication.") == with_prefix(Calendar.names)
                    assert Calendar.methods.count("GET") == 1 and "subscriptions/listen" not in Calendar.methods
                if mode == "profile-opt-out":
                    Calendar.names.append("withheld_change")
                    ask(ANNOUNCE)
                    assert ask("Use the static tool catalog.") == with_prefix(["lookup"])
                    assert Calendar.methods.count("tools/list") == 2  # CLI inspection and worker discovery.
                    assert "subscriptions/listen" not in Calendar.methods and "GET" not in Calendar.methods
                stop_supervisor(worker)
                assert all(feed.closed.wait(timeout=5) for feed in Calendar.feeds)
        finally:
            stopped.set()
            server.shutdown()
