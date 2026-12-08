from pathlib import Path
import sys

import pexpect

from .background import wait_for_value
from .fixture import Fixture, tool_call, turn, wait_for
from .goals import stop_supervisor
from .queued_tools import admission, advertised
from .recovery import Journey, provider
from .supervisor_mcp import submit


PREFIX = "mcp__calendar__"
PUBLISH = "Publish today's workshop calendar."
LOOKUP = "Look up the old workshop record."
STABLE = "Read the stable workshop note."
REPLY = "The calendar inquiry is settled."


def with_prefix(names):
    return {PREFIX + name for name in names}


def catalog(request):
    return {name for name in advertised(request) if name.startswith(PREFIX)}


def stdio_catalog_refresh(root):
    source = Path(__file__).with_name("changing_mcp_stdio.py").resolve()
    log = root / "catalog-stdio.log"
    release = root / "catalog-listed"
    initial = with_prefix(["lookup", "stable", "publish"])
    expanded = initial | with_prefix(["new_record"])
    proposals = {PUBLISH: "publish", LOOKUP: "lookup", STABLE: "stable"}

    class CalendarProvider(Fixture):
        requests = []
        catalogs = {}

        def send_chat_reply(self, request):
            latest = request["messages"][-1]
            if latest["role"] == "user":
                self.catalogs[latest["content"]] = catalog(request)
                if name := proposals.get(latest["content"]):
                    self.chat_choice(tool_call(name, PREFIX + name, {}), "tool_calls")
                    return
            self.chat_choice({"content": REPLY})

    def configure(settings):
        settings["execution"] = {"concurrent_turns": 3}
        settings["mcp"] = {"calendar": {
            "command": [sys.executable, str(source), str(log), str(release)],
            "tools": {"exclude": ["private_record"]},
        }}

    def approve(journey, request, tool):
        item, = wait_for_value(lambda: journey.reviews(request))
        assert item["review"]["tool"] == PREFIX + tool
        journey.cli("review", "approve", item["review"]["id"])

    def finished(journey, request):
        wait_for_value(lambda: journey.receipt(request)["status"] == "completed")
        return [row["result"] for row in journey.events(request) if row["event"] == "tool_finished"]

    with provider(CalendarProvider) as server:
        journey = Journey(root, "live-stdio-catalog", server.server_port, configure)
        try:
            with journey.tty("queue", "serve", "--listen") as worker:
                wait_for(worker, "Control socket")
                finished(journey, submit(journey, "Open the workshop calendar."))
                stale = submit(journey, LOOKUP)
                stable = submit(journey, STABLE)
                publisher = submit(journey, PUBLISH)
                for request in [stale, stable, publisher]:
                    wait_for_value(lambda: journey.reviews(request))

                old_prompt = "Read the calendar under the original tool grant."
                old = submit(journey, old_prompt)
                snapshot = admission(journey, old)["mcp"]["calendar"]
                assert set(snapshot["tools"]) == initial
                assert journey.receipt(old)["status"] == "queued"
                approve(journey, publisher, "publish")
                finished(journey, publisher)
                wait_for_value(lambda: "refresh started" in log.read_text())

                new_prompt = "Read the calendar after publication."
                updated = submit(journey, new_prompt)
                assert admission(journey, updated)["mcp"]["calendar"] == {"state": "deferred"}
                approve(journey, stale, "lookup")
                rejected, = finished(journey, stale)
                assert rejected["status"] == "failed" and "catalog changed before dispatch" in rejected["content"]
                wait_for_value(lambda: journey.receipt(updated)["status"] == "running")
                release.touch()

                finished(journey, old)
                finished(journey, updated)
                assert CalendarProvider.catalogs[old_prompt] == initial - with_prefix(["lookup"])
                assert CalendarProvider.catalogs[new_prompt] == expanded
                assert admission(journey, old)["mcp"]["calendar"] == snapshot
                approve(journey, stable, "stable")
                unchanged, = finished(journey, stable)
                assert unchanged["status"] == "completed", unchanged

                later = submit(journey, "Open the refreshed workshop directory.")
                known = admission(journey, later)["mcp"]["calendar"]
                assert set(known["tools"]) == expanded
                assert known["tools"][PREFIX + "lookup"] != snapshot["tools"][PREFIX + "lookup"]
                finished(journey, later)
                lines = log.read_text().splitlines()
                assert lines.count("initialize") == 1 and lines.count("tools/list") == 2, lines
                assert [line for line in lines if line.startswith("call ")] == ["call publish", "call stable"]
                stop_supervisor(worker)
        finally:
            release.touch()

        log = root / "catalog-terminal.log"

        def with_automatic_policy(settings):
            configure(settings)
            settings["policies"] = {"automatic": {"integration": "allow"}}
            settings["defaults"] = {"policy": "automatic"}

        interactive = Journey(root, "terminal-catalog-refresh", server.server_port, with_automatic_policy)
        with interactive.tty() as terminal:
            wait_for(terminal, "Ask a question")
            turn(terminal, PUBLISH)
            wait_for(terminal, REPLY)
            wait_for(terminal, "Ready")
            turn(terminal, "/mcps")
            wait_for(terminal, "Tool list changed")
            terminal.send("\x1b")
            wait_for(terminal, "MCP servers", present=False)
            prompt = "Show me the new workshop records."
            turn(terminal, prompt)
            wait_for_value(lambda: CalendarProvider.catalogs.get(prompt))
            wait_for(terminal, "Ready")
            assert CalendarProvider.catalogs[prompt] == expanded
            turn(terminal, "/mcps")
            wait_for(terminal, "Connected · 4 tools")
            terminal.send("\r")
            wait_for(terminal, PREFIX + "new_record")
            terminal.send("\x1b")
            wait_for(terminal, "Selected MCP tools", present=False)
            terminal.sendcontrol("d")
            terminal.expect(pexpect.EOF)
        server.shutdown()
    print("Stdio refreshed in place, preserved an unchanged review, withheld replaced contracts, and updated the terminal catalog")
