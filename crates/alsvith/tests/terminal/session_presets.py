from copy import deepcopy
import json
from pathlib import Path
import subprocess

import pexpect

from .fixture import BINARY, Fixture, tool_call, turn, wait_for, write_config
from .recovery import Journey, kill_owner, provider


def reopen(terminal, session):
    wait_for(terminal, "Ask a question")
    turn(terminal, f"/resume {session}")
    wait_for(terminal, "Workshop notes recorded.")


def quit_terminal(terminal):
    terminal.sendcontrol("d")
    terminal.expect(pexpect.EOF)


def stale_admission(root):
    edit = "Update the workspace note."
    settled = "Note revision inspected."
    requests = []

    class PolicyProvider(Fixture):
        def send_chat_reply(self, request):
            requests.append(request)
            last = request["messages"][-1]
            if last["role"] == "tool":
                self.chat_choice({"content": settled})
            elif last["content"] == edit:
                self.chat_choice(tool_call("edit", "files_replace", {
                    "path": "fixture.md", "old": "Before review.", "new": "Revised note.",
                }), "tool_calls")
            else:
                self.chat_choice({"content": "Workshop notes recorded."})

    def configure(settings):
        settings["defaults"] = {"policy": "approve-for-me"}

    with provider(PolicyProvider) as server:
        try:
            journey = Journey(root, "stale-admission", server.server_port, configure)
            with journey.tty() as first:
                wait_for(first, "Ask a question")
                turn(first, "Save the workshop notes.")
                wait_for(first, "Workshop notes recorded.")
                wait_for(first, "Ready")
                session = journey.cli("sessions", "list").stdout.split()[0]
                with journey.tty() as second:
                    reopen(second, session)
                    turn(second, "/policy read-only")
                    wait_for(second, "Read only")
                counted = len(requests)
                turn(first, edit)
                wait_for(first, "Saved settings changed")
                assert len(requests) == counted
                assert len(json.loads(journey.cli("queue", "list", session, "--json").stdout)) == 1
                assert journey.file.read_text() == "Before review.\n"

                turn(first, f"/resume {session}")
                wait_for(first, "Read only")
                turn(first, "/queue")
                wait_for(first, "Retry saving request")
                first.send("\r")
                wait_for(first, "1 queued")
                turn(first, "/queue")
                wait_for(first, "Run queued requests")
                first.send("\r")
                wait_for(first, settled)
                wait_for(first, "Ready")
                quit_terminal(first)
            assert len(requests) == counted + 2
            tools = requests[counted].get("tools", [])
            assert "files_replace" not in {tool["function"]["name"] for tool in tools}
            events = journey.events(session)
            assert sum(event["event"] == "user_message" and event["text"] == edit for event in events) == 1
            [result] = [event["result"] for event in events if event["event"] == "tool_finished"]
            assert result["status"] == "denied"
            assert journey.file.read_text() == "Before review.\n"
        finally:
            server.shutdown()
    print("A stale terminal kept the unsaved request, then reopened and ran it once under the saved read-only policy.")


def session_presets(root):
    requests = []
    configured = {}

    class WorkshopProvider(Fixture):
        def send_chat_reply(self, request):
            requests.append(request)
            self.chat_choice({"content": "Workshop notes recorded."})

    def configure(settings):
        settings["providers"]["local"]["reasoning_efforts"] = ["low", "high"]
        settings["agents"].update({
            "reviewer": {"instructions": "Read the general reviewer checklist."},
            "observer": {"instructions": "Use the observer checklist."},
        })
        settings["policies"] = {
            "ordinary": {},
            "workshop-limited": {"label": "Workshop limited", "workspace_read": "deny"},
        }
        settings["defaults"] = {"policy": "ordinary"}
        settings["profiles"]["studio"] = {
            "extends": "general",
            "agents": ["reviewer"],
            "agent_overrides": {"reviewer": {"instructions": "Use the studio reviewer checklist."}},
            "tools": {"default": "off", "include": ["files_read"]},
        }
        settings["ui"] = {
            "status": {"left": ["profile", "agent", "policy"]},
            "actions": {"reviewer": {"action": "agents.select", "label": "Select reviewer",
                                    "args": {"text": "reviewer"}}},
        }
        configured.update(deepcopy(settings))

    with provider(WorkshopProvider) as server:
        journey = Journey(root, "restore-session-preset", server.server_port, configure)
        with journey.tty() as terminal:
            wait_for(terminal, "Ask a question")
            turn(terminal, "Draft workshop notes.")
            wait_for(terminal, "Workshop notes recorded.")
            wait_for(terminal, "Ready")
            session = journey.cli("sessions", "list").stdout.split()[0]
            turn(terminal, "/profile studio")
            wait_for(terminal, "Profiles")
            terminal.send("\r")
            wait_for(terminal, "Profile studio loaded")
            turn(terminal, "/reviewer")
            wait_for(terminal, "Agent reviewer")
            turn(terminal, "/policy workshop-limited")
            wait_for(terminal, "studio | reviewer | Workshop limited")
            turn(terminal, "/effort high")
            wait_for(terminal, "Reasoning effort set to high")
            kill_owner(terminal)
        assert len(requests) == 1

        def saved(id=session):
            return json.loads(journey.cli("sessions", "preset", id, "--json").stdout)

        preset = {
            "profile": "studio", "agent": "reviewer", "policy": "workshop-limited", "effort": "high",
            "target": {"connection": "local", "model": "test-model",
                       "workspace": str(journey.workspace), "share_workspace": False},
        }
        assert saved() == preset
        with journey.tty() as terminal:
            reopen(terminal, session)
            wait_for(terminal, "studio | reviewer | Workshop limited")
            turn(terminal, "Review the saved notes.")
            wait_for(terminal, "Review the saved notes.")
            wait_for(terminal, "Ready")
            quit_terminal(terminal)
        assert "Use the studio reviewer checklist." in requests[-1]["messages"][0]["content"]
        assert requests[-1]["reasoning_effort"] == "high" and not requests[-1].get("tools")

        journey.cli("--agent", "observer", "run", "--resume", session, "Observe the workshop notes.")
        assert "Use the observer checklist." in requests[-1]["messages"][0]["content"]
        assert requests[-1]["reasoning_effort"] == "high" and not requests[-1].get("tools")
        assert saved() == preset

        branch = journey.cli("sessions", "branch", session).stdout.strip()
        assert saved(branch) == preset
        journey.cli("run", "--resume", branch, "Review notes in the branch.")
        assert "Use the studio reviewer checklist." in requests[-1]["messages"][0]["content"]
        assert requests[-1]["reasoning_effort"] == "high" and not requests[-1].get("tools")
        print("A restarted terminal and a CLI branch restored their saved profile, agent, policy and effort")

        with journey.tty() as first, journey.tty() as second:
            reopen(first, session)
            reopen(second, session)
            turn(first, "/effort low")
            wait_for(first, "Reasoning effort set to low")
            turn(second, "/policy ordinary")
            wait_for(second, "saved preset changed")
            assert saved() == {**preset, "effort": "low"}
            turn(second, f"/resume {session}")
            wait_for(second, "Resumed conversation")
            turn(second, "/policy ordinary")
            wait_for(second, "studio | reviewer | ordinary")
            assert saved() == {**preset, "effort": "low", "policy": "ordinary"}
            quit_terminal(first)
            quit_terminal(second)
        assert saved(branch) == preset
        print("A stale client could not replace a newer preset, and a branch kept its own settings")

        with journey.tty("--policy", "workshop-limited", "--agent", "observer", "--effort", "high") as terminal:
            reopen(terminal, session)
            wait_for(terminal, "studio | observer | Workshop limited")
            turn(terminal, "/reload")
            wait_for(terminal, "Configuration reloaded")
            turn(terminal, "Check the launch overrides.")
            wait_for(terminal, "Check the launch overrides.")
            wait_for(terminal, "Ready")
            quit_terminal(terminal)
        latest = requests[-1]
        assert "Use the observer checklist." in latest["messages"][0]["content"]
        assert latest["reasoning_effort"] == "high" and not latest.get("tools")
        assert saved() == {**preset, "effort": "low", "policy": "ordinary"}
        print("Explicit terminal launch options survived reopen and reload with the saved preset intact")

        config = Path(journey.arguments[1])
        original = config.read_text()
        removed = deepcopy(configured)
        removed["agents"].pop("reviewer")
        removed["profiles"]["studio"].pop("agents")
        removed["profiles"]["studio"].pop("agent_overrides")
        write_config(config, removed)
        before = len(requests)
        failed = journey.cli("run", "--resume", session, "Confirm the saved checklist.", check=False)
        assert failed.returncode != 0 and 'unknown agent "reviewer"' in failed.stderr
        with journey.tty() as terminal:
            reopen(terminal, session)
            wait_for(terminal, "Saved preset unavailable")
            blocked_prompt = "Hold this turn until the reviewer is restored."
            turn(terminal, blocked_prompt)
            wait_for(terminal, blocked_prompt)
            terminal.send("\x7f" * len(blocked_prompt))
            wait_for(terminal, blocked_prompt, present=False)
            turn(terminal, "/context")
            wait_for(terminal, 'unknown agent "reviewer"')
            assert len(requests) == before
            terminal.send("\x1b")
            wait_for(terminal, 'unknown agent "reviewer"', present=False)
            config.write_text(original)
            turn(terminal, "/reload")
            wait_for(terminal, "Configuration reloaded")
            turn(terminal, "Repeat the review with the restored agent.")
            wait_for(terminal, "Repeat the review with the restored agent.")
            wait_for(terminal, "Ready")
            quit_terminal(terminal)
        assert len(requests) == before + 1
        assert "Use the studio reviewer checklist." in requests[-1]["messages"][0]["content"]
        assert requests[-1]["reasoning_effort"] == "low"

        alternate = root / "different-workspace"
        alternate.mkdir()
        mismatch = subprocess.run(
            [BINARY, *journey.arguments[:4], "--workspace", str(alternate),
             "run", "--resume", session, "Continue the review somewhere else."],
            env=journey.env, capture_output=True, text=True, timeout=8,
        )
        assert mismatch.returncode != 0 and "session destination or workspace differs" in mismatch.stderr
        assert len(requests) == before + 1
    print("Removed definitions left history available, reload repaired the preset, and a changed workspace was refused")
