import json
from pathlib import Path
import threading
import uuid

import pexpect

from .fixture import Fixture, local_settings, turn, wait_for, write_config
from .recovery import Journey, kill_owner, provider
from .workspace_paths import file_group, receipts


WORKSHOP = "Check the workshop agenda using the permitted tools."
CHECK_NOTES = "Inspect the three workshop notes."
HANDOFF = "Delegate a workshop review."
DONE = "Workshop check finished."
LOOKUP = "mcp__fixture__lookup"
ALLOWED_ARGV = ["printf", "Workshop %s", "Tuesday"]
DENIED_ARGV = ["printf", "Workshop %s", "Thursday"]
REVIEW_ARGV = ["printf", "Manual approval required"]
EXACT_ARGV = ["printf", "Exact command"]
LABEL = {"payload": {"team/path": "weekday", "active": True, "tags": ["review"], "note": None}}


class InputProvider(Fixture):
    requests = []
    approved_calls = []
    mcp_methods = []
    mcp_requests = []

    def send_chat_reply(self, request):
        last = request["messages"][-1]
        if last["role"] == "tool":
            self.chat_choice({"content": DONE})
            return
        prompt = last["content"]
        if prompt == WORKSHOP:
            self.chat_choice(file_group(
                ("automatic", "process_run", {"argv": ALLOWED_ARGV}),
                ("overlap", "process_run", {"argv": DENIED_ARGV}),
                ("confirm", "process_run", {"argv": REVIEW_ARGV}),
                ("withheld-edit", "files_edit", {"path": "fixture.md", "text": "Unapproved."}),
                ("withheld-read", "files_read", {"path": "./fixture.md"}),
                ("public-lookup", LOOKUP, {"query": "shared agenda"}),
                ("private-lookup", LOOKUP, {"query": "private agenda"}),
                ("typed", "lua_label", LABEL),
                ("wrong-type", "lua_label", {"payload": {**LABEL["payload"], "active": "true"}}),
                ("allowed-url", "web_fetch", {"url": "https://EXAMPLE.COM./agenda"}),
                ("withheld-url", "web_fetch", {"url": "https://other.example.org/agenda"}),
            ), "tool_calls")
        elif prompt == HANDOFF:
            self.chat_choice(file_group(
                ("approved-child", "agents_delegate", {"profile": "checker", "task": CHECK_NOTES}),
                ("blocked-child", "agents_delegate", {"profile": "second", "task": CHECK_NOTES}),
            ), "tool_calls")
        else:
            self.chat_choice(file_group(
                *((name, "files_read", {"path": f"{name}.md"}) for name in ("first", "second", "safe"))
            ), "tool_calls")


def rule(decision, **conditions):
    return {"decision": decision, **conditions}


def check(journey, name, arguments, *options):
    return json.loads(journey.cli(*options, "tools", "check", name, json.dumps(arguments), "--json").stdout)


def terminal_permissions(root):
    with provider(InputProvider) as server:
        def settings(config):
            config["profiles"]["general"]["policy"] = "workshop"
            config["mcp"] = {"fixture": {
                "url": f"http://127.0.0.1:{server.server_port}/mcp",
                "tools": {"default": "off", "include": ["lookup"]},
            }}
            config["custom_tools"] = {"label": {
                "description": "Identify the team label on a workshop form.",
                "input_schema": {"type": "object", "properties": {"payload": {"type": "object"}}},
                "script": 'return args.payload["team/path"]',
            }}
            tool_rules = {
                "files_edit": "deny",
                "files_read": "allow",
                "process_run": {"default": "ask", "rules": [
                    rule("deny", argv_prefix=ALLOWED_ARGV[:2], arguments={"/argv/2": "Thursday"}),
                    rule("allow", argv_prefix=ALLOWED_ARGV[:2]),
                    rule("allow", arguments={"/argv": EXACT_ARGV}),
                ]},
                LOOKUP: {"default": "deny", "rules": [rule("allow", arguments={"/query": "shared agenda"})]},
                "lua_label": {"default": "deny", "rules": [rule("allow", arguments={
                    "/payload/team~1path": "weekday", "/payload/active": True,
                    "/payload/tags": ["review"], "/payload/note": None,
                })]},
                "web_fetch": {"default": "deny", "rules": [rule("ask", url_host="example.com")]},
            }
            policy = {
                "workspace_edit": "allow", "process": "allow", "integration": "allow", "public_fetch": "allow",
                "workspace_paths": [{"pattern": "fixture.md", "read": "deny"}],
                "tool_rules": tool_rules,
            }
            config["policies"] = {
                "workshop": policy,
                "ceiling": {**policy, "process": "ask"},
                "withhold-lookup": {**policy, "tool_rules": {**tool_rules, LOOKUP: "deny"}},
            }

        journey = Journey(root, "terminal-call-policy", server.server_port, settings)
        InputProvider.requests.clear()
        InputProvider.approved_calls.clear()
        try:
            tools = {item["name"]: item for item in json.loads(journey.cli("tools", "list", "--json").stdout)}
            process = "process_run" in tools
            assert "files_edit" not in tools and tools[LOOKUP]["argument_policy"]
            if process:
                assert tools["process_run"]["argument_policy"]
                allow = check(journey, "process_run", {"argv": ALLOWED_ARGV})
                deny = check(journey, "process_run", {"argv": DENIED_ARGV})
                fallback = check(journey, "process_run", {"argv": REVIEW_ARGV})
                assert (allow["permission"], allow["rules"][0]["matched_rule"]) == ("allow", 2)
                assert (deny["permission"], deny["rules"][0]["matched_rule"]) == ("deny", 1)
                assert (fallback["permission"], fallback["rules"][0]["matched_rule"]) == ("ask", None)
                assert check(journey, "process_run", {"argv": EXACT_ARGV})["permission"] == "allow"
                assert check(journey, "process_run", {"argv": [*EXACT_ARGV, "extra"]})["permission"] == "ask"
                assert check(journey, "process_run", {"argv": ALLOWED_ARGV}, "--policy", "ceiling")["permission"] == "ask"
            assert check(journey, "files_read", {"path": "./fixture.md"})["path_permission"] == "deny"
            assert check(journey, "files_edit", {"path": "fixture.md", "text": "edit"})["blocked"] == "policy"
            assert check(journey, "web_fetch", {"url": "https://EXAMPLE.COM./schedule"})["permission"] == "ask"
            assert check(journey, "web_fetch", {"url": "https://sub.example.com/schedule"})["permission"] == "deny"
            assert check(journey, "web_fetch", {"url": "https://name@example.com/schedule"})["permission"] == "deny"
            assert not InputProvider.requests and not InputProvider.approved_calls
            before = len(InputProvider.mcp_methods)
            restricted = json.loads(journey.cli("--policy", "withhold-lookup", "tools", "list", "--json").stdout)
            assert LOOKUP not in {item["name"] for item in restricted}
            assert len(InputProvider.mcp_methods) == before

            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, "/tools")
                wait_for(terminal, "argument rules apply")
                terminal.send("web_fetch\r")
                wait_for(terminal, "alsvth tools check web_fetch JSON")
                terminal.send("\x1b")
                wait_for(terminal, "alsvth tools check web_fetch JSON", present=False)
                turn(terminal, WORKSHOP)
                if process:
                    wait_for(terminal, "Review pending | process_run")
                    wait_for(terminal, REVIEW_ARGV[1])
                    terminal.sendcontrol("y")
                wait_for(terminal, "Review pending | web_fetch")
                wait_for(terminal, "https://example.com./agenda")
                terminal.sendcontrol("n")
                wait_for(terminal, DONE)
                wait_for(terminal, "Ready")
                session = journey.cli("sessions", "list").stdout.split()[0]
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0
            observed = receipts(journey, session)
            if process:
                assert observed["automatic"]["status"] == observed["confirm"]["status"] == "completed"
                assert "Workshop Tuesday" in observed["automatic"]["content"]
                assert REVIEW_ARGV[1] in observed["confirm"]["content"]
            for identifier in ("overlap", "withheld-edit", "withheld-read", "private-lookup", "wrong-type", "withheld-url"):
                assert observed[identifier]["status"] == "denied", observed[identifier]
            assert observed["typed"]["status"] == observed["public-lookup"]["status"] == "completed"
            assert "weekday" in observed["typed"]["content"]
            calls = [(item["name"], item["arguments"]) for item in InputProvider.approved_calls]
            assert calls == [("lookup", {"query": "shared agenda"})], calls
            assert observed["allowed-url"]["status"] == "denied"
            assert journey.file.read_text() == "Before review.\n"
            proposals = [event["review"]["tool"] for event in journey.events(session) if event["event"] == "approval_required"]
            assert proposals == (["process_run"] if process else []) + ["web_fetch"]

            accepted = check(journey, "lua_label", LABEL)
            cfg = Path(journey.arguments[1])
            cfg.write_text(journey.cli("config", "show").stdout)
            assert check(journey, "lua_label", LABEL) == accepted
            missing = {"payload": {key: value for key, value in LABEL["payload"].items() if key != "note"}}
            assert check(journey, "lua_label", missing)["permission"] == "deny"
        finally:
            server.shutdown()
    print("Tool policy inspection matched runtime decisions for argv, typed Lua inputs, MCP, paths and fetch hosts")


def note_policy(name):
    return {"tool_rules": {"files_read": {"rules": [rule("deny", arguments={"/path": f"{name}.md"})]}}}


def settings_for_notes(port, name="first"):
    settings = local_settings(port, tool_mode="compatible")
    settings["profiles"]["general"]["policy"] = "workshop"
    settings["policies"] = {"workshop": note_policy(name)}
    return settings


def add_notes(journey):
    for kind in ("first", "second", "safe"):
        (journey.workspace / f"{kind}.md").write_text(f"{kind.upper()}_WORKSHOP_NOTE\n")


def queued_permissions(root):
    with provider(InputProvider) as server:
        settings = settings_for_notes(server.server_port)
        journey = Journey(root, "queued-call-policy", server.server_port, lambda config: config.update(settings))
        add_notes(journey)
        request = str(uuid.uuid4())
        try:
            journey.cli("run", "--request-id", request, "--enqueue", CHECK_NOTES)
            admitted = json.loads(journey.cli("queue", "policy", request, "--json").stdout)
            assert admitted["tool_rules"]["files_read"]["rules"][0]["arguments"] == {"/path": "first.md"}
            cfg = Path(journey.arguments[1])
            write_config(cfg, settings_for_notes(server.server_port, "second"))
            assert check(journey, "files_read", {"path": "first.md"})["permission"] == "allow"
            assert check(journey, "files_read", {"path": "second.md"})["permission"] == "deny"
            journey.cli("queue", "run", request, "--json")
            observed = receipts(journey, request)
            assert observed["first"]["status"] == observed["second"]["status"] == "denied"
            assert "SAFE_WORKSHOP_NOTE" in observed["safe"]["content"]
        finally:
            server.shutdown()
    print("The worker intersected admitted and active argument policies after a Lua edit")


def recovered_permissions(root):
    entered = threading.Event()
    release = threading.Event()

    class Interrupted(InputProvider):
        requests = []

        def send_chat_reply(self, request):
            if request["messages"][-1]["role"] == "tool" and not entered.is_set():
                entered.set()
                release.wait(timeout=15)
                return
            super().send_chat_reply(request)

    with provider(Interrupted) as server:
        settings = settings_for_notes(server.server_port)
        journey = Journey(root, "recovered-call-policy", server.server_port, lambda config: config.update(settings))
        add_notes(journey)
        request = str(uuid.uuid4())
        try:
            with journey.tty("run", "--request-id", request, "--json", CHECK_NOTES) as owner:
                assert entered.wait(timeout=8)
                kill_owner(owner)
            cfg = Path(journey.arguments[1])
            write_config(cfg, settings_for_notes(server.server_port, "second"))
            before = len(Interrupted.requests)
            rejected = journey.cli("queue", "recover", request, "--json", check=False)
            assert rejected.returncode != 0 and "execution settings changed" in rejected.stdout + rejected.stderr
            assert len(Interrupted.requests) == before
            write_config(cfg, settings)
            journey.cli("queue", "recover", request, "--json")
            assert journey.receipt(request)["status"] == "completed"
            results = [event["result"]["call_id"] for event in journey.events(request) if event["event"] == "tool_finished"]
            assert results == ["first", "second", "safe"]
        finally:
            release.set()
            server.shutdown()
    print("Recovery detected input policy changes with the same tool catalog and kept the committed receipts")


def child_permissions(root):
    def settings(config):
        config["profiles"]["general"]["policy"] = "parent"
        config["agents"]["general"]["delegation"] = {
            "profiles": ["checker", "second"], "max_children": 2,
            "child_budget": {"steps": 3, "tool_calls": 4, "wall_seconds": 30, "output_tokens": 256},
        }
        for name in ("checker", "second"):
            config["agents"][name] = {"instructions": "Inspect the available notes independently."}
            config["profiles"][name] = {"agent": name, "provider": "local", "policy": "child"}
        parent = note_policy("first")
        parent["tool_rules"]["agents_delegate"] = {
            "default": "deny", "rules": [rule("allow", arguments={"/profile": "checker"})],
        }
        config["policies"] = {"parent": parent, "child": note_policy("second")}

    with provider(InputProvider) as server:
        journey = Journey(root, "child-call-policy", server.server_port, settings)
        add_notes(journey)
        try:
            assert check(journey, "agents_delegate", {"profile": "checker", "task": CHECK_NOTES})["permission"] == "ask"
            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, HANDOFF)
                wait_for(terminal, "Review pending | agents_delegate")
                wait_for(terminal, "Child profile checker")
                parent = journey.cli("sessions", "list").stdout.split()[0]
                terminal.sendcontrol("y")
                wait_for(terminal, DONE)
                wait_for(terminal, "Ready")
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0
            child, = json.loads(journey.cli("agents", "list", parent, "--json").stdout)
            assert child["profile"] == "checker"
            assert receipts(journey, parent)["blocked-child"]["status"] == "denied"
            observed = receipts(journey, child["session_id"])
            assert observed["first"]["status"] == observed["second"]["status"] == "denied"
            assert "SAFE_WORKSHOP_NOTE" in observed["safe"]["content"]
        finally:
            server.shutdown()
    print("Delegation enforced a profile selector and the child intersected both input policies")


def input_policy_journeys(root):
    terminal_permissions(root)
    queued_permissions(root)
    recovered_permissions(root)
    child_permissions(root)


def invalid_input_policies(root):
    settings = local_settings(1)
    journey = Journey(root, "invalid-call-policies", 1)
    config = Path(journey.arguments[1])
    for tool, condition, expected in [
        ("files_read", {}, "requires a match condition"),
        ("files_read", {"arguments": {"/path~2name": "note.md"}}, "invalid JSON pointer"),
        ("files_read", {"argv_prefix": ["printf"]}, "argv_prefix is available for process_run"),
        ("process_run", {"argv_prefix": ["../printf"]}, "needs a valid executable"),
        ("web_fetch", {"url_host": "example.com:443"}, "needs a canonical public host"),
        ("web_fetch", {"url_host": "*.example.com"}, "needs a canonical public host"),
        ("web_fetch", {"url_host": "127.0.0.1"}, "needs a canonical public host"),
    ]:
        settings["policies"] = {"invalid": {"tool_rules": {tool: {"rules": [rule("deny", **condition)]}}}}
        write_config(config, settings)
        result = journey.cli("config", "check", check=False)
        assert result.returncode != 0 and expected in result.stderr, result.stdout + result.stderr
    print("Configuration validation caught malformed predicates and host names before running a model")
