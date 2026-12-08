from copy import deepcopy
from pathlib import Path
import json
import subprocess
import threading

import pexpect

from .background import wait_for_value
from .fixture import BINARY, Fixture, tool_call, wait_for, write_config
from .goals import stop_supervisor
from .recovery import Journey, kill_owner, provider


FOREGROUND = "Apply the workshop heading after review."
BACKGROUND = "Keep the original schedule with the narrow worker."
RECOVERY = "Recover the workshop response."
MCP = "Find the workshop entry in the fixture directory."
GATEWAY_HOLD = "Hold a worker slot for the queued gateway request."
GATEWAY_PENDING = "Summarize the gateway notes."
GATEWAY_RESUME = "Continue the saved workshop notes through the socket."


def configured_policies(settings):
    settings["execution"] = {"concurrent_turns": 1}
    settings["defaults"] = {"policy": "wide"}
    settings["policies"] = {
        "wide": {"workspace_edit": "allow", "integration": "allow"},
        "admitted": {"workspace_read": "deny", "workspace_edit": "ask", "integration": "deny"},
        "tight": {"workspace_edit": "deny", "integration": "deny"},
        "mcp-admission": {
            "integration": "ask",
            "mcp": {"fixture": {"default": "deny", "tools": {"lookup": "allow"}}},
        },
        "mcp-worker": {
            "integration": "allow",
            "mcp": {"fixture": {"tools": {"lookup": "ask", "ignored": "allow"}}},
        },
    }


def admitted(journey, policy, prompt, mode="--enqueue"):
    receipt = journey.cli("--policy", policy, "run", mode, "--json", prompt)
    return json.loads(receipt.stdout)


def waiting_review(journey, session):
    reviews = wait_for_value(lambda: journey.reviews(session))
    assert len(reviews) == 1
    return reviews[0]["review"]


def switch_policy_definition(journey, config):
    changed = deepcopy(config)
    changed["policies"]["admitted"] = deepcopy(config["policies"]["wide"])
    write_config(Path(journey.arguments[1]), changed)


def queued_approvals(root):
    requests = []
    held = {prompt: threading.Event() for prompt in (RECOVERY, GATEWAY_HOLD)}
    release = {prompt: threading.Event() for prompt in held}

    class ApprovalFixture(Fixture):
        requests = []
        mcp_methods = []
        mcp_requests = []
        approved_calls = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            shown = {entry["function"]["name"] for entry in request.get("tools") or []}
            requests.append((last["content"], shown))
            if last["role"] == "tool":
                self.chat_choice({"content": "The approved workshop task is complete."})
                return
            prompt = last["content"]
            if prompt in held and not held[prompt].is_set():
                held[prompt].set()
                release[prompt].wait(timeout=12)
                return
            if prompt in (FOREGROUND, BACKGROUND):
                edit = tool_call("approval_edit", "files_replace", {
                    "path": "fixture.md", "old": "Before review.", "new": "Reviewed workshop heading.",
                })
                if prompt == FOREGROUND:
                    read = tool_call("withheld_read", "files_read", {"path": "fixture.md"})
                    edit["tool_calls"][0]["index"] = 1
                    edit["tool_calls"] = read["tool_calls"] + edit["tool_calls"]
                self.chat_choice(edit, finish="tool_calls")
            elif prompt == MCP:
                lookup = tool_call("reviewed_lookup", "mcp__fixture__lookup", {"query": "workshop"})
                ignored = tool_call("withheld_lookup", "mcp__fixture__ignored", {})
                lookup["tool_calls"][0]["index"] = 1
                lookup["tool_calls"] = ignored["tool_calls"] + lookup["tool_calls"]
                self.chat_choice(lookup, finish="tool_calls")
            else:
                self.chat_choice({"content": "Workshop notes recorded."})

    with provider(ApprovalFixture) as server:
        initial = {}

        def save_settings(settings):
            configured_policies(settings)
            initial.update(deepcopy(settings))

        foreground = Journey(root, "queued-approved-foreground", server.server_port, save_settings)
        saved = admitted(foreground, "admitted", FOREGROUND)
        session, request = saved["session_id"], saved["request_id"]
        switch_policy_definition(foreground, initial)
        policy = json.loads(foreground.cli("queue", "policy", request, "--json").stdout)
        assert policy["workspace_read"] == "deny" and policy["workspace_edit"] == "ask"
        with foreground.tty("--policy", "admitted", "queue", "run", session, "--wait-for-review", "--json") as worker:
            review = waiting_review(foreground, session)
            assert review["plan"]["effect"] == "workspace_edit"
            assert requests[-1][1] >= {"files_replace"} and "files_read" not in requests[-1][1]
            assert foreground.file.read_text() == "Before review.\n"
            foreground.cli("review", "approve", review["id"])
            worker.expect(pexpect.EOF)
        assert foreground.file.read_text() == "Reviewed workshop heading.\n"
        assert foreground.receipt(request)["status"] == "completed"
        assert any(event["event"] == "tool_finished" and event["result"]["name"] == "files_read"
                   and event["result"]["status"] == "denied" for event in foreground.events(session))

        background = Journey(root, "queued-approved-background", server.server_port, configured_policies)
        saved = admitted(background, "wide", BACKGROUND, "--background")
        with background.tty("--policy", "tight", "queue", "serve") as worker:
            wait_for(worker, "Queue supervisor ready")
            wait_for_value(lambda: background.receipt(saved["request_id"])["status"] == "completed")
            stop_supervisor(worker)
        assert background.file.read_text() == "Before review.\n"
        assert all("files_replace" not in shown for prompt, shown in requests if prompt == BACKGROUND)
        print("Admitted deny and review rules survived a Lua policy edit, and a worker could narrow an admitted allow")

        recovered = Journey(root, "queued-approved-recovery", server.server_port, configured_policies)
        saved = admitted(recovered, "admitted", RECOVERY)
        session, request = saved["session_id"], saved["request_id"]
        try:
            with recovered.tty("--policy", "admitted", "queue", "run", session, "--json") as worker:
                assert held[RECOVERY].wait(timeout=8)
                kill_owner(worker)
            assert recovered.receipt(request)["status"] == "interrupted"
            recovered.cli("queue", "recover", request)
            assert recovered.receipt(request)["status"] == "completed"
            catalogs = [shown for prompt, shown in requests if prompt == RECOVERY]
            assert len(catalogs) == 2 and catalogs[0] == catalogs[1] and "files_read" not in catalogs[0]
        finally:
            release[RECOVERY].set()

        def with_mcp(settings):
            configured_policies(settings)
            settings["mcp"] = {"fixture": {"url": f"http://127.0.0.1:{server.server_port}/mcp-profile"}}

        mcp = Journey(root, "queued-approved-mcp", server.server_port, with_mcp)
        saved = admitted(mcp, "mcp-admission", MCP)
        session = saved["session_id"]
        with mcp.tty("--policy", "mcp-worker", "queue", "run", session, "--wait-for-review", "--json") as worker:
            review = waiting_review(mcp, session)
            assert review["tool"] == "mcp__fixture__lookup"
            assert "mcp__fixture__lookup" in requests[-1][1] and "mcp__fixture__ignored" not in requests[-1][1]
            assert ApprovalFixture.approved_calls == []
            mcp.cli("review", "approve", review["id"])
            worker.expect(pexpect.EOF)
        assert [call["name"] for call in ApprovalFixture.approved_calls] == ["lookup"]
        assert mcp.receipt(saved["request_id"])["status"] == "completed"
        print("Recovery restored the original catalog, and MCP rules combined their effective server and tool decisions")

        socket_approval(root, server.server_port, requests, held[GATEWAY_HOLD], release[GATEWAY_HOLD])


def socket_approval(root, port, requests, holding, release):
    gateway = Journey(root, "queued-approved-socket", port, configured_policies)
    endpoint = gateway.workspace.parent / "data" / "control.sock"

    def submit(prompt, session=None):
        arguments = [BINARY, "--socket", str(endpoint), "run", "--background", "--json"]
        if session is not None:
            arguments.extend(["--resume", session])
        output = subprocess.check_output([*arguments, prompt],
                                         env=gateway.env, text=True, timeout=10)
        return json.loads(output)

    try:
        with gateway.tty("--policy", "admitted", "queue", "serve", "--listen") as worker:
            wait_for(worker, "Control socket")
            submit(GATEWAY_HOLD)
            assert holding.wait(timeout=8)
            saved = submit(GATEWAY_PENDING)
            request = saved["request_id"]
            assert gateway.receipt(request)["status"] == "queued"
            kill_owner(worker)
        with gateway.tty("queue", "serve", "--listen") as worker:
            wait_for(worker, "Control socket")
            wait_for_value(lambda: gateway.receipt(request)["status"] == "completed")

            seed = admitted(gateway, "admitted", "Save a local conversation with restrictive approvals.")
            gateway.cli("queue", "cancel", seed["request_id"])
            resumed = submit(GATEWAY_RESUME, seed["session_id"])
            policy = json.loads(gateway.cli("queue", "policy", resumed["request_id"], "--json").stdout)
            assert policy["workspace_read"] == "deny"
            wait_for_value(lambda: gateway.receipt(resumed["request_id"])["status"] == "completed")
            stop_supervisor(worker)
        catalogs = [shown for prompt, shown in requests if prompt in (GATEWAY_PENDING, GATEWAY_RESUME)]
        assert len(catalogs) == 2 and all("files_read" not in shown for shown in catalogs)
    finally:
        release.set()
    print("Private-socket requests kept admission policies after restart and inherited a resumed session's restrictions")
