import json
import time

import pexpect

from .background import wait_for_value
from .fixture import Fixture, turn, wait_for
from .goals import stop_supervisor
from .recovery import Journey, provider


def profile_agent_selection(root):
    requests = []

    class SelectionProvider(Fixture):
        def send_chat_reply(self, request):
            instructions = request["messages"][0]["content"]
            tools = [item["function"]["name"] for item in request.get("tools") or []]
            prompt = request["messages"][-1]["content"]
            requests.append((instructions, tools))
            self.chat_choice({"content": f"Completed {prompt}"})

    def configure(settings):
        settings["agents"].update({
            "team_alpha": {"instructions": "Global alpha instructions."},
            "team_beta": {
                "instructions": "Global beta instructions.",
                "budgets": {"output_tokens": 384},
            },
            "team_gamma": {"instructions": "Global gamma instructions."},
            "aaa_outside": {"instructions": "Outside instructions."},
        })
        settings["policies"] = {
            "normal": {"label": "Zeta review", "order": 1},
            "no_reads": {"label": "Alpha read policy", "order": 2, "workspace_read": "deny"},
        }
        settings["defaults"] = {"policy": "normal"}
        settings["profiles"]["general"].update({
            "agent": "team_alpha",
            "agents": ["team_beta", "team_gamma", "team_alpha"],
            "agent_overrides": {"team_beta": {
                "instructions": "Profile beta instructions.", "policy": "no_reads",
                "budgets": {"output_tokens": 256},
            }},
            "tools": {"default": "off", "include": ["files_read"]},
        })
        settings["profiles"]["shared"] = {
            "agent": "team_beta", "provider": "local",
            "tools": {"default": "off", "include": ["files_read"]},
        }
        settings["ui"] = {
            "picker": {"sort_by": "source_order"},
            "actions": {
                "team": {"action": "agents.open", "args": {"scope": "profile"},
                         "label": "Choose a profile agent"},
                "team-by-name": {"action": "agents.open", "args": {"scope": "profile", "sort_by": "name"},
                                 "label": "Choose a profile agent alphabetically"},
                "directory": {"action": "agents.open", "args": {"scope": "all", "sort_by": "name"},
                              "label": "Choose any agent"},
                "outside": {"action": "agents.open", "args": {"scope": "outside"},
                            "label": "Choose outside this profile"},
                "policy-index": {"action": "policy.open", "args": {"sort_by": "name"},
                                 "label": "Browse policies alphabetically"},
                "narrow": {"action": "agents.open", "args": {"query": "team_beta"},
                           "label": "Search for beta"},
            },
            "keys": {
                "global": {
                    "alt+n": "agents.cycle",
                    "alt+p": {"action": "agents.cycle", "args": {"direction": "previous"}},
                    "alt+a": {"action": "agents.cycle", "args": {"scope": "all"}},
                    "alt+o": {"action": "agents.cycle", "args": {"scope": "outside"}},
                    "alt+i": {"action": "agents.cycle", "args": {"scope": "outside", "direction": "previous"}},
                    "alt+b": {"action": "agents.select", "args": {"text": "team_beta"}},
                    "alt+q": {"action": "agents.open", "args": {"scope": "profile", "query": "team_beta"}},
                    "alt+d": "command.narrow",
                },
                "picker": {"alt+v": {"action": "picker.move", "args": {"steps": 2}}},
                "pickers": {
                    "agents": {"enter": "none", "tab": "none", "f6": "picker.accept",
                               "alt+v": {"action": "picker.move", "args": {"steps": 1}}},
                    "policies": {"escape": "none", "ctrl+g": "picker.dismiss"},
                },
            },
            "status": {"left": ["profile", "agent", "policy"]},
        }

    with provider(SelectionProvider) as server:
        journey = Journey(root, "profile-agent-dispatchers", server.server_port, configure)
        with journey.tty() as terminal:
            wait_for(terminal, "Ask a question")
            turn(terminal, "/agents")
            wait_for(terminal, "Outside this profile")
            screen = terminal.logfile_read.text()
            assert screen.index("team_beta") < screen.index("aaa_outside")
            terminal.send("\x1b")
            wait_for(terminal, "Outside this profile", present=False)
            turn(terminal, "/narrow")
            wait_for(terminal, "All agents")
            screen = terminal.logfile_read.text()
            assert "Search: team_beta" in screen and "aaa_outside" not in screen, screen
            terminal.send("\x1b")
            wait_for(terminal, "All agents", present=False)
            terminal.send("\x1bd")
            wait_for(terminal, "Search: team_beta")
            wait_for(terminal, "All agents")
            terminal.send("\x1b")
            wait_for(terminal, "All agents", present=False)
            terminal.send("\x1bq")
            wait_for(terminal, "Profile agents")
            screen = terminal.logfile_read.text()
            assert "Search: team_beta" in screen and "aaa_outside" not in screen, screen
            terminal.send("\x1b")
            wait_for(terminal, "Profile agents", present=False)
            turn(terminal, "/team")
            wait_for(terminal, "Profile agents")
            screen = terminal.logfile_read.text()
            assert "team_beta" in screen and "aaa_outside" not in screen
            assert screen.index("team_beta") < screen.index("team_alpha")
            terminal.send("\x1b")
            wait_for(terminal, "Profile agents", present=False)
            turn(terminal, "/team-by-name")
            wait_for(terminal, "Profile agents")
            screen = terminal.logfile_read.text()
            assert screen.index("team_alpha") < screen.index("team_beta")
            terminal.send("\x1b")
            wait_for(terminal, "Profile agents", present=False)
            turn(terminal, "/directory")
            wait_for(terminal, "All agents")
            screen = terminal.logfile_read.text()
            assert screen.index("aaa_outside") < screen.index("team_beta")
            terminal.send("\x1b")
            wait_for(terminal, "All agents", present=False)
            turn(terminal, "/outside")
            wait_for(terminal, "Agents outside this profile")
            screen = terminal.logfile_read.text()
            assert "aaa_outside" in screen and "team_beta" not in screen
            terminal.send("\x1b")
            wait_for(terminal, "Agents outside this profile", present=False)
            for command, first, second in [
                ("/policy", "Zeta review", "Alpha read policy"),
                ("/policy-index", "Alpha read policy", "Zeta review"),
            ]:
                turn(terminal, command)
                wait_for(terminal, "Approval policies")
                screen = terminal.logfile_read.text()
                assert screen.index(first) < screen.index(second), screen
                wait_for(terminal, "Ctrl+G back")
                terminal.sendcontrol("g")
                wait_for(terminal, "Approval policies", present=False)

            terminal.send("\x1bn")
            wait_for(terminal, "Agent team_beta")
            turn(terminal, "beta turn")
            wait_for(terminal, "Completed beta turn")
            wait_for(terminal, "Ready")
            assert "Profile beta instructions." in requests[-1][0] and not requests[-1][1]
            terminal.send("\x1bp")
            wait_for(terminal, "Agent team_alpha")
            turn(terminal, "alpha turn")
            wait_for(terminal, "Completed alpha turn")
            wait_for(terminal, "Ready")
            assert "Global alpha instructions." in requests[-1][0]
            assert requests[-1][1] == ["files_read"]
            terminal.send("\x1bo")
            wait_for(terminal, "Agent aaa_outside")
            turn(terminal, "outside turn")
            wait_for(terminal, "Completed outside turn")
            wait_for(terminal, "Ready")
            assert "Outside instructions." in requests[-1][0]
            terminal.send("\x1ba")
            wait_for(terminal, "Agent code")
            terminal.send("\x1bi")
            wait_for(terminal, "Agent aaa_outside")
            terminal.send("\x1bb")
            wait_for(terminal, "Agent team_beta")
            turn(terminal, "/team")
            wait_for(terminal, "F6 select agent")
            wait_for(terminal, "Up/Alt+V move")
            terminal.send("\r\x1bv\x1b[17~")
            wait_for(terminal, "Agent team_gamma")
            terminal.sendcontrol("d")
            terminal.expect(pexpect.EOF)
        sessions = journey.cli("sessions", "list").stdout.splitlines()
        assert len(sessions) == 1
        session = sessions[0].split()[0]
        turns = json.loads(journey.cli("queue", "list", session, "--json").stdout)
        assert {turn["agent"] for turn in turns} == {"team_alpha", "team_beta", "aaa_outside"}

        journey.cli("--profile", "shared", "run", "shared turn")
        assert "Global beta instructions." in requests[-1][0] and requests[-1][1] == ["files_read"]
        queued = json.loads(journey.cli("--agent", "team_beta", "run", "--enqueue", "--json",
                                        "queued for beta").stdout)
        wrong = journey.cli("queue", "run", queued["session_id"], check=False)
        assert wrong.returncode != 0 and 'uses agent "team_beta"' in wrong.stderr, wrong.stderr
        assert journey.receipt(queued["request_id"])["status"] == "queued"
        journey.cli("--agent", "team_beta", "queue", "run", queued["session_id"])
        assert journey.receipt(queued["request_id"])["status"] == "completed"

        background = json.loads(journey.cli("--agent", "team_beta", "run", "--background", "--json",
                                            "background for beta").stdout)
        with journey.tty("queue", "serve") as wrong_worker:
            wait_for(wrong_worker, "Queue supervisor ready")
            time.sleep(0.55)
            assert journey.receipt(background["request_id"])["status"] == "queued"
            stop_supervisor(wrong_worker)
        with journey.tty("--agent", "team_beta", "queue", "serve") as worker:
            wait_for(worker, "Queue supervisor ready")
            wait_for_value(lambda: journey.receipt(background["request_id"])["status"] == "completed")
            assert "Profile beta instructions." in requests[-1][0]
            stop_supervisor(worker)

        reopened = json.loads(journey.cli("--agent", "team_beta", "run", "--enqueue", "--json",
                                          "a reopened agent turn").stdout)
        before_resume = len(requests)
        with journey.tty() as terminal:
            wait_for(terminal, "Ask a question")
            turn(terminal, f"/resume {reopened['session_id']}")
            wait_for(terminal, "1 queued")
            wait_for(terminal, "general | team_beta")
            terminal.send("\x1bp")
            wait_for(terminal, "Agent team_alpha")
            turn(terminal, "/queue")
            wait_for(terminal, "agent team_beta")
            terminal.send("\r")
            wait_for(terminal, 'uses agent "team_beta"')
            assert journey.receipt(reopened["request_id"])["status"] == "queued"
            assert len(requests) == before_resume
            terminal.send("\x1bb")
            wait_for(terminal, "Agent team_beta")
            turn(terminal, "/queue")
            wait_for(terminal, "Run queued requests")
            terminal.send("\r")
            wait_for(terminal, "Completed a reopened agent turn")
            wait_for_value(lambda: journey.receipt(reopened["request_id"])["status"] == "completed")
            assert len(requests) == before_resume + 1
            assert "Profile beta instructions." in requests[-1][0] and not requests[-1][1]
            terminal.sendcontrol("d")
            terminal.expect(pexpect.EOF)
    print("Command and key presets honored independent picker options, scoped bindings updated hints, and queued requests used their saved agent")
