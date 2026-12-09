from copy import deepcopy
import json
from threading import Event
from uuid import uuid4

import pexpect

from .fixture import Fixture, local_settings, tool_call, turn, wait_for, write_config
from .recovery import Journey, kill_owner, provider


INPUT = {
    "type": "object",
    "properties": {
        "groups": {"type": "array", "items": {"type": "integer"}},
        "memo": {"type": "null"},
    },
    "required": ["groups", "memo"],
    "additionalProperties": False,
}
OUTPUT = {
    "type": "object",
    "properties": {
        "total": {"type": "integer"},
        "memo": {"type": "null"},
        "warnings": {"type": "array"},
    },
    "required": ["total", "memo", "warnings"],
    "additionalProperties": False,
}
CALCULATE = """
assert(io == nil and os == nil and package == nil and debug == nil)
assert(load == nil and pcall == nil and setmetatable == nil and string.match == nil)
local total = 0
for _, count in ipairs(args.groups) do
  total = total + count
end
return { total = total, memo = args.memo, warnings = alsvith.array({}) }
"""
ARGS = {"groups": [12, 9, 7], "memo": None}
RESULT = {"total": 28, "memo": None, "warnings": []}


def lua_tool_journeys(root):
    validation_and_review(root)
    changed_script_recovery(root)


def tool_settings(port):
    settings = local_settings(port, tool_mode="compatible")
    settings["custom_tools"] = {
        "workshop_total": {
            "description": "Total the supplied workshop seat counts.",
            "input_schema": INPUT,
            "output_schema": OUTPUT,
            "script": CALCULATE,
        },
        "bad_result": {
            "description": "Exercise the output contract.",
            "input_schema": INPUT,
            "output_schema": OUTPUT,
            "script": 'return { total = "wrong" }',
        },
        "long_calculation": {
            "description": "Exercise the execution limit.",
            "input_schema": INPUT,
            "script": "while true do end",
            "timeout_ms": 10,
        },
    }
    settings["profiles"]["general"]["tools"] = {
        "default": "off",
        "include": ["lua.workshop_total", "lua_bad_result", "lua_long_calculation"],
    }
    settings["policies"] = {
        "review": {"local_compute": "ask"},
        "automatic": {},
        "deny_compute": {"local_compute": "deny"},
    }
    settings["defaults"] = {"policy": "review"}
    return settings


def validation_and_review(root):
    model_results = []

    class ToolProvider(Fixture):
        def send_chat_reply(self, request):
            latest = request["messages"][-1]
            if latest["role"] == "tool":
                model_results.append(latest["content"])
                self.chat_choice({"content": "The calculation returned a receipt."})
                return
            prompt = latest["content"]
            catalog = {tool["function"]["name"]: tool["function"]["parameters"] for tool in request["tools"]}
            assert catalog["lua_workshop_total"] == INPUT
            tool = "lua_workshop_total"
            arguments = ARGS
            if prompt == "Try the invalid arguments.":
                arguments = {"groups": "twelve", "memo": None}
            elif prompt == "Try the invalid output.":
                tool = "lua_bad_result"
            elif prompt == "Try the execution limit.":
                tool = "lua_long_calculation"
            self.chat_choice(tool_call("lua-calc", tool, arguments), "tool_calls")

    with provider(ToolProvider) as server:
        journey = Journey(root, "lua-tool-contracts", server.server_port)
        config = journey.workspace.parent / "config.lua"
        settings = tool_settings(server.server_port)
        write_config(config, settings)
        journey.arguments = journey.arguments[:4]
        tool = json.loads(journey.cli("tools", "show", "lua_workshop_total", "--json").stdout)
        assert tool["effect"] == "local_compute" and tool["review_required"]
        assert tool["schema"] == INPUT and tool["output_schema"] == OUTPUT
        denied = json.loads(journey.cli("--policy", "deny_compute", "tools", "show",
                                        "lua_workshop_total", "--json").stdout)
        assert denied["blocked"] == "policy"
        for fields, reason in [
            ({"script": "end"}, "compile Lua tool script"),
            ({"input_schema": {"type": "array"}}, "input_schema must declare an object"),
            ({"timeout_ms": 9000}, "timeout_ms"),
        ]:
            invalid = deepcopy(settings)
            invalid["custom_tools"]["workshop_total"].update(fields)
            write_config(config, invalid)
            error = journey.cli("config", "check", check=False)
            assert error.returncode == 2 and reason in error.stderr, error.stderr
        write_config(config, settings)

        with journey.tty() as terminal:
            wait_for(terminal, "Ask a question")
            turn(terminal, "Calculate the reviewed workshop total.")
            wait_for(terminal, "Review pending | lua_workshop_total")
            wait_for(terminal, "Local tool")
            assert not model_results
            terminal.sendcontrol("y")
            wait_for(terminal, "The calculation returned a receipt.")
            wait_for(terminal, "Ready")
            receipt = json.loads(model_results[0])
            assert receipt["status"] == "completed" and json.loads(receipt["output"]) == RESULT, receipt
            terminal.sendcontrol("d")
            terminal.expect(pexpect.EOF)
        for prompt, policy, details in [
            ("Try the invalid arguments.", "review", ("do not match input_schema",)),
            ("Try the invalid output.", "automatic", ("does not match output_schema",)),
            ("Try the execution limit.", "automatic", ("time limit", "instruction limit")),
        ]:
            run = journey.cli("--policy", policy, "run", "--json", prompt)
            records = [json.loads(line) for line in run.stdout.splitlines()]
            assert not any(entry["event"] == "approval_requested" for entry in records)
            result, = [entry["result"] for entry in records if entry["event"] == "tool_finished"]
            assert result["status"] in ("invalid", "failed"), result
            assert any(detail in result["content"] for detail in details), result
    print("Lua tools used real terminal approval, validated both schemas, preserved empty lists and nulls, and bounded a runaway script")


def changed_script_recovery(root):
    entered, release = Event(), Event()
    replies = []

    class RecoveryProvider(Fixture):
        def send_chat_reply(self, request):
            latest = request["messages"][-1]
            if latest["role"] == "tool":
                receipt = json.loads(latest["content"])
                assert receipt["status"] == "completed", receipt
                replies.append(json.loads(receipt["output"]))
                if len(replies) == 1:
                    entered.set()
                    release.wait(timeout=15)
                else:
                    self.chat_choice({"content": "Recovered the original 28 seats."})
                return
            self.chat_choice(tool_call("lua-resume", "lua_workshop_total", ARGS), "tool_calls")

    with provider(RecoveryProvider) as server:
        journey = Journey(root, "lua-tool-recovery", server.server_port)
        path = journey.workspace.parent / "config.lua"
        settings = tool_settings(server.server_port)
        settings["defaults"]["policy"] = "automatic"
        write_config(path, settings)
        request = str(uuid4())
        try:
            with journey.tty("run", "--json", "--request-id", request, "Count workshop seats.") as owner:
                assert entered.wait(timeout=8)
                kill_owner(owner)
            release.set()
            replacement = deepcopy(settings)
            replacement["custom_tools"]["workshop_total"]["script"] = CALCULATE.replace(
                "total = total + count", "total = total + count + 99",
            )
            write_config(path, replacement)
            refused = journey.cli("queue", "recover", request, "--json", check=False)
            assert refused.returncode != 0 and "execution settings changed" in refused.stderr, refused.stderr
            assert len(replies) == 1
            write_config(path, settings)
            journey.cli("queue", "recover", request, "--json")
            assert journey.receipt(request)["status"] == "completed"
            assert replies == [RESULT, RESULT]
            assert sum(event["event"] == "tool_started" for event in journey.events(request)) == 1
        finally:
            release.set()
    print("Recovery detected edited Lua code with the same schema and replayed the committed result under the original definition")
