from copy import deepcopy
import json
from pathlib import Path
import sqlite3

from .fixture import Fixture, turn, wait_for, write_config
from .recovery import Journey, kill_owner, provider
from .session_presets import quit_terminal


REPLY = "The workshop draft is ready."
AGENDA = "Place the discussion agenda before the exercises."
SPEAKER = "Use one sentence for each speaker introduction."


def write_skill(workspace: Path, name: str, label: str, body: str):
    path = workspace / ".alsvith" / "skills" / name / "SKILL.md"
    path.parent.mkdir(parents=True)
    path.write_text(f"---\nname: {name}\ndescription: {label}\n---\n{body}\n")
    return path


def reopen(terminal, session):
    wait_for(terminal, "Ask a question")
    turn(terminal, f"/resume {session}")
    wait_for(terminal, REPLY)


def select_skill(terminal, selector, detail):
    turn(terminal, f"/skills {selector}")
    wait_for(terminal, "Skills")
    wait_for(terminal, detail)


def close_skills(terminal):
    terminal.send("\x1b")
    wait_for(terminal, "Space toggle", present=False)


def skill_presets(root):
    inputs = []
    configured = {}

    class WorkshopFixture(Fixture):
        requests = []

        def send_chat_reply(self, request):
            inputs.append(request["messages"][0]["content"])
            self.chat_choice({"content": REPLY})

    def configure(settings):
        settings["skills"] = {
            "default": "off", "paths": {"user": [], "workspace": [".alsvith/skills"]},
            "groups": {"workshop": ["agenda", "speaker"]},
        }
        settings["profiles"]["alternate"] = {
            "extends": "general", "skills": {"include": ["speaker"]},
        }
        configured.update(deepcopy(settings))

    with provider(WorkshopFixture) as server:
        journey = Journey(root, "durable-skill-presets", server.server_port, configure)
        write_skill(journey.workspace, "agenda", "Agenda format", AGENDA)
        speaker = write_skill(journey.workspace, "speaker", "Speaker format", SPEAKER)
        journey.cli("run", "Open a conversation about the workshop.")
        session = journey.cli("sessions", "list").stdout.split()[0]

        def choices(id=session):
            preset = json.loads(journey.cli("sessions", "preset", id, "--json").stdout)
            return preset.get("skill_overrides", [])

        with journey.tty() as terminal:
            reopen(terminal, session)
            select_skill(terminal, "@workshop", "Off · 2 skills")
            terminal.send(" ")
            wait_for(terminal, "On · 2/2 skills")
            close_skills(terminal)
            select_skill(terminal, "speaker", "Speaker format")
            terminal.send(" ")
            wait_for(terminal, "Off · Speaker format")
            kill_owner(terminal)
        saved = [{"group": "workshop", "enabled": True}, {"file": str(speaker), "enabled": False}]
        assert choices() == saved

        journey.cli("skills", "run", "@workshop", "Apply the saved workshop group.", "--resume", session)
        assert AGENDA in inputs[-1] and SPEAKER not in inputs[-1]
        refused = journey.cli("skills", "run", "speaker", "Use the speaker skill.", "--resume", session, check=False)
        assert refused.returncode == 2 and "unavailable in this profile" in refused.stderr
        journey.cli("--enable-skill-group", "@workshop", "skills", "run", "@workshop",
                    "Override the group for this invocation.", "--resume", session)
        assert AGENDA in inputs[-1] and SPEAKER in inputs[-1]
        assert choices() == saved

        database = journey.workspace.parent / "data" / "sessions.sqlite3"
        with sqlite3.connect(database) as db:
            db.execute("""CREATE TRIGGER refuse_skill_selection BEFORE UPDATE ON session_presets
                          BEGIN SELECT RAISE(ABORT, 'write refused'); END""")
        with journey.tty() as terminal:
            reopen(terminal, session)
            select_skill(terminal, "speaker", "Off · Speaker format")
            terminal.send(" ")
            wait_for(terminal, "write refused")
            select_skill(terminal, "@workshop", "On · 1/2 skills")
            close_skills(terminal)
            quit_terminal(terminal)
        assert choices() == saved
        with sqlite3.connect(database) as db:
            db.execute("DROP TRIGGER refuse_skill_selection")

        branch = journey.cli("sessions", "branch", session).stdout.strip()
        assert choices(branch) == saved
        with journey.tty() as terminal:
            reopen(terminal, branch)
            select_skill(terminal, "@workshop", "On · 1/2 skills")
            terminal.send(" ")
            wait_for(terminal, "Off · 2 skills")
            close_skills(terminal)
            turn(terminal, "/profile alternate")
            wait_for(terminal, "Profiles")
            terminal.send("\r")
            wait_for(terminal, "Profile alternate loaded")
            select_skill(terminal, "@workshop", "On · 1/2 skills")
            close_skills(terminal)
            quit_terminal(terminal)
        assert choices() == saved and choices(branch) == []
        journey.cli("skills", "run", "@workshop", "Apply the alternate profile.", "--resume", branch)
        assert SPEAKER in inputs[-1] and AGENDA not in inputs[-1]

        changed = deepcopy(configured)
        changed["skills"]["groups"] = {}
        changed["skills"]["paths"]["workspace"] = []
        with journey.tty() as terminal:
            reopen(terminal, session)
            select_skill(terminal, "@workshop", "On · 1/2 skills")
            close_skills(terminal)
            write_config(Path(journey.arguments[1]), changed)
            turn(terminal, "/reload")
            wait_for(terminal, "Configuration reloaded")
            select_skill(terminal, "speaker", "No matching entries")
            close_skills(terminal)
            turn(terminal, "Continue without the removed discovery root.")
            wait_for(terminal, "Continue without the removed discovery root.")
            wait_for(terminal, "Ready")
            quit_terminal(terminal)
        assert choices() == saved
        print("Skill selections restored in order after a kill, survived a rejected write, branched independently, and respected removed discovery roots")
