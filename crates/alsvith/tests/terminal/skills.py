import json
import os
import subprocess

import pexpect

from .fixture import BINARY, Display, Fixture, local_settings, turn, wait_for, write_config


def skill_library(root, port):
    folder = root / "skill-library"
    folder.mkdir()
    config = folder / "config.lua"
    settings = local_settings(port)
    settings["skills"] = {"paths": {"user": []}}
    write_config(config, settings)
    source = folder / "handbook.md"
    instructions = "Put the meeting decision first. Keep the result at two bullets."
    source.write_text(f"---\nname: agenda-brief\ndescription: Make a short meeting brief\n---\n{instructions}\n")
    arguments = ["--config", str(config), "--data-dir", str(folder / "data")]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    def cli(*args, fail=False):
        result = subprocess.run([BINARY, *arguments, *args], env=env, capture_output=True,
                                text=True, timeout=8)
        assert result.returncode == (2 if fail else 0), result.stderr
        return result.stderr if fail else result.stdout

    assert json.loads(cli("skills", "list", "--json")) == []
    cli("skills", "install", str(source))
    assert "already has a local directory" in cli("skills", "install", str(source), fail=True)
    summary, = json.loads(cli("skills", "list", "--json"))
    assert summary["name"] == "agenda-brief" and summary["description"] == "Make a short meeting brief"
    assert "body" not in summary
    document, = json.loads(cli("skills", "show", "agenda-brief", "--json"))
    assert document["body"].strip() == instructions

    before = len(Fixture.requests)
    with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                       dimensions=(26, 104), env=env) as terminal:
        terminal.logfile_read = Display(104, 26)
        wait_for(terminal, "Ask a question")
        turn(terminal, "/skills")
        wait_for(terminal, "Make a short meeting brief")
        assert len(Fixture.requests) == before
        terminal.send("\r")
        wait_for(terminal, "/skill agenda-brief")
        turn(terminal, "Summarize the Tuesday planning meeting.")
        wait_for(terminal, "Fixture response.")
        wait_for(terminal, "Ready")
        assert len(Fixture.requests) == before + 1
        model_input = Fixture.requests[-1]["messages"]
        assert instructions in model_input[0]["content"]
        assert model_input[-1]["content"] == "Summarize the Tuesday planning meeting."
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0

    installed = folder / "skills" / "agenda-brief" / "SKILL.md"
    asset = installed.with_name("reference.md")
    asset.write_text("Keep this reference.")
    assert "pass --yes" in cli("skills", "remove", "agenda-brief", fail=True)
    assert installed.is_file()
    cli("skills", "remove", "agenda-brief", "--yes")
    assert json.loads(cli("skills", "list", "--json")) == []
    assert asset.read_text() == "Keep this reference."
    print("skill library installed, inspected, activated, and removed a local instruction file")


def skill_discovery(root, port):
    folder = root / "skill-discovery"
    folder.mkdir()
    workspace = folder / "project"
    project_defaults = workspace / ".agents" / "skills"
    custom_user = folder / "shared"
    secondary_user = folder / "fallback"

    def put(directory, name, description, body):
        target = directory / name / "SKILL.md"
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(f"---\nname: {name}\ndescription: {description}\n---\n{body}\n")
        return target

    user = put(custom_user, "common-review", "Custom user review", "The chosen user rule.")
    second = put(secondary_user, "common-review", "Second user review", "The second user rule.")
    project_review = put(project_defaults, "common-review", "Project review", "The project rule.")
    instructions = "Start the project brief with the governing decision."
    project = put(project_defaults, "project-brief", "Project briefing workflow", instructions)
    native = put(workspace / ".alsvith" / "skills", "native-skill", "Native workspace skill", "Local guidance.")
    native.write_text("---\nname: native-skill # native package\ndescription: >-\n"
                      "  Native workspace\n  skill with a multiline description.\n"
                      "metadata:\n  source: editorial\n---\nLocal guidance.\n")
    outside = put(folder / "external", "outside-skill", "External", "The outside rule.")
    (project_defaults / "outside-skill").symlink_to(outside.parent, target_is_directory=True)
    config = folder / "config.lua"
    settings = local_settings(port)
    settings["skills"] = {"paths": {"user": ["shared", str(secondary_user)]}}
    write_config(config, settings)
    arguments = ["--config", str(config), "--data-dir", str(folder / "data")]
    scope = ["--workspace", str(workspace)]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    def cli(*args, extra=(), fail=False):
        result = subprocess.run([BINARY, *arguments, *extra, *args], env=env, text=True,
                                capture_output=True, timeout=10)
        assert result.returncode == (2 if fail else 0), result.stderr
        return result.stderr if fail else result.stdout

    user_only = json.loads(cli("skills", "list", "--json"))
    assert [row["source"] for row in user_only] == [str(user), str(second)]
    assert all(row["origin"] == "user" and row["matches"] == 2 for row in user_only)
    entries = json.loads(cli("skills", "list", "--json", extra=scope))
    catalog = {row["name"]: row for row in entries}
    assert set(catalog) == {"common-review", "project-brief", "native-skill"}
    assert catalog["project-brief"]["source"] == str(project)
    assert catalog["project-brief"]["origin"] == "workspace"
    assert {row["source"] for row in entries if row["name"] == "common-review"} == {
        str(user), str(second), str(project_review)
    }
    assert catalog["native-skill"]["source"] == str(native)
    assert catalog["native-skill"]["description"] == "Native workspace skill with a multiline description."
    assert "unavailable" in cli("skills", "show", "outside-skill", extra=scope, fail=True)
    assert "unavailable" in cli("skills", "show", "./.agents/skills/outside-skill", extra=scope, fail=True)

    before = len(Fixture.requests)
    with pexpect.spawn(str(BINARY), [*arguments, *scope], encoding="utf-8", timeout=12,
                       dimensions=(26, 112), env=env) as terminal:
        terminal.logfile_read = Display(112, 26)
        wait_for(terminal, "Ask a question")
        turn(terminal, "/skills")
        wait_for(terminal, "project-brief · Workspace")
        wait_for(terminal, "Project briefing workflow")
        assert len(Fixture.requests) == before
        turn(terminal, "project-brief")
        wait_for(terminal, "/skill project-brief")
        turn(terminal, "Write a brief for the team.")
        wait_for(terminal, "Fixture response.")
        wait_for(terminal, "Ready")
        assert len(Fixture.requests) == before + 1
        assert instructions in Fixture.requests[-1]["messages"][0]["content"]
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0

    project_config = workspace / ".alsvith" / "config.lua"
    write_config(project_config, {"workspace": {"exclude": [".agents/skills/project-brief/**"]}})
    trusted_scope = [*scope, "--trust-project"]
    assert "unavailable" in cli("skills", "show", "project-brief", extra=trusted_scope, fail=True)

    renamed = put(workspace / ".custom" / "recipes", "test-recipe", "Custom project root", "A custom rule.")
    settings["skills"] = {"paths": {"user": [], "workspace": [".custom/recipes"]}}
    write_config(config, settings)
    recipe, = json.loads(cli("skills", "list", "--json", extra=scope))
    assert recipe["source"] == str(renamed)
    settings["skills"]["paths"]["workspace"] = []
    write_config(config, settings)
    assert json.loads(cli("skills", "list", "--json", extra=scope)) == []
    settings["skills"]["paths"]["workspace"] = ["../external"]
    write_config(config, settings)
    assert "invalid directory" in cli("config", "check", extra=scope, fail=True)
    print("skills discovered duplicate user and workspace names and respected custom paths and project exclusions")


def profile_skill_groups(root, port):
    folder = root / "profile-skills"
    folder.mkdir()
    workspace = folder / "workspace"
    config = folder / "config.lua"

    def create(file, name, instruction):
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(f"---\nname: {name}\ndescription: {name} instructions\n---\n{instruction}\n")
        return file

    user = create(folder / "shared" / "format" / "SKILL.md", "format", "Keep the public API.")
    regular = create(workspace / ".alsvith" / "skills" / "format" / "SKILL.md",
                     "format", "Use a compact workspace brief.")
    review = create(workspace / "review-skills" / "format" / "SKILL.md",
                    "format", "Call out a possible regression.")
    manual = create(workspace / "manual instructions" / "report.md",
                    "report", "List every completed check.")
    create(workspace / "review-skills" / "withheld" / "SKILL.md",
           "withheld", "Do not include this instruction.")
    settings = local_settings(port)
    settings["skills"] = {
        "default": "off",
        "paths": {"user": ["shared"]},
        "exclude": ["withheld"],
        "groups": {"python": ["format", "./manual instructions/report.md"]},
    }
    settings["profiles"]["review"] = {
        "extends": "general",
        "skills": {
            "paths": {"workspace": ["review-skills"]},
            "include": ["@bundle"],
            "groups": {"bundle": ["@python", "withheld"]},
        },
    }
    settings["commands"] = {
        "review-report": {"kind": "skill", "skill": "./manual instructions/report.md"},
    }
    write_config(config, settings)
    arguments = ["--config", str(config), "--data-dir", str(folder / "data"),
                 "--workspace", str(workspace)]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    def cli(*args, profile=None, fail=False):
        profile_args = [] if profile is None else ["--profile", profile]
        result = subprocess.run([BINARY, *arguments, *profile_args, *args],
                                env=env, text=True, timeout=10, capture_output=True)
        assert result.returncode == (2 if fail else 0), result.stderr
        return result

    assert json.loads(cli("skills", "list", "--json").stdout) == []
    inactive, = json.loads(cli("skills", "groups", "--json").stdout)
    assert inactive == {"name": "python", "active": 0, "matched": 3}
    paths = cli("config", "explain", "profiles.review.skills.paths.user")
    assert '"shared"' in paths.stdout
    enabled = cli("--enable-skill-group", "@python", "skills", "show", "@python", "--json")
    assert {entry["source"] for entry in json.loads(enabled.stdout)} == {str(user), str(regular), str(manual)}
    both = cli("skills", "show", "format", "--json", profile="review")
    assert "Duplicate skill" in both.stderr and str(user) in both.stderr and str(review) in both.stderr
    assert [entry["source"] for entry in json.loads(both.stdout)] == [str(user), str(review)]
    exact = cli("skills", "show", "./review-skills/format", "--json", profile="review")
    assert not exact.stderr
    single, = json.loads(exact.stdout)
    assert single["source"] == str(review)
    bundle = cli("skills", "show", "@bundle", "--json", profile="review")
    assert {entry["source"] for entry in json.loads(bundle.stdout)} == {str(user), str(review), str(manual)}
    manually_enabled = cli("--enable-skill-group", "@bundle", "skills", "list", "--json",
                           profile="review")
    assert "withheld" in {entry["name"] for entry in json.loads(manually_enabled.stdout)}
    assert json.loads(cli("--disable-skill-group", "@python", "skills", "list", "--json",
                          profile="review").stdout) == []
    assert "unknown skill group" in cli("--enable-skill-group", "@unknown", "skills", "list", fail=True).stderr

    combined = cli("skills", "run", "@python", "Apply the review group.", profile="review")
    assert "Duplicate skill" in combined.stderr
    instructions = Fixture.requests[-1]["messages"][0]["content"]
    assert "Keep the public API." in instructions
    assert "Call out a possible regression." in instructions
    assert "List every completed check." in instructions
    assert "compact workspace brief" not in instructions and "Do not include" not in instructions
    cli("invoke", "review-report", "Apply only the explicit path.", profile="review")
    instructions = Fixture.requests[-1]["messages"][0]["content"]
    assert "List every completed check." in instructions and "Keep the public API." not in instructions

    before = len(Fixture.requests)
    with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                       dimensions=(28, 120), env=env) as terminal:
        terminal.logfile_read = Display(120, 28)
        wait_for(terminal, "Ask a question")
        turn(terminal, "/profile")
        wait_for(terminal, "Profiles")
        terminal.send("\x1b")
        wait_for(terminal, "Profiles", present=False)
        turn(terminal, "/skills @python")
        wait_for(terminal, "Off · 3 skills")
        terminal.send(" ")
        wait_for(terminal, "On · 3/3 skills")
        terminal.send("\r")
        wait_for(terminal, "/skill @python")
        turn(terminal, "Apply the session skill group.")
        wait_for(terminal, "Duplicate skill")
        wait_for(terminal, "Ready")
        assert len(Fixture.requests) == before + 1
        instructions = Fixture.requests[-1]["messages"][0]["content"]
        assert "compact workspace brief" in instructions and "Keep the public API." in instructions
        turn(terminal, "/skills @python")
        wait_for(terminal, "On · 3/3 skills")
        terminal.send(" ")
        wait_for(terminal, "Off · 3 skills")
        terminal.send("\x1b")
        wait_for(terminal, "Off · 3 skills", present=False)
        turn(terminal, "/skills report")
        wait_for(terminal, "Off · report instructions")
        terminal.send(" ")
        wait_for(terminal, "Off · report instructions", present=False)
        wait_for(terminal, "report instructions")
        terminal.send("\x1b")
        wait_for(terminal, "report instructions", present=False)
        turn(terminal, '/skill "./manual instructions/report.md" Apply the quoted path.')
        wait_for(terminal, "Quoted path applied.")
        wait_for(terminal, "Ready")
        assert len(Fixture.requests) == before + 2
        instructions = Fixture.requests[-1]["messages"][0]["content"]
        assert "List every completed check." in instructions and "Keep the public API." not in instructions
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0

    assert "pass --yes" in cli("skills", "remove", "format", profile="review", fail=True).stderr
    unrelated = workspace / "README.md"
    unrelated.write_text("Ordinary document.\n")
    settings["profiles"]["unrestricted"] = {"extends": "general", "skills": {"default": "on"}}
    write_config(config, settings)
    assert "not a valid skill file" in cli("skills", "remove", "./README.md", "--yes",
                                          profile="unrestricted", fail=True).stderr
    assert unrelated.is_file()
    asset = review.with_name("reference.md")
    asset.write_text("Keep this resource.\n")
    removal = cli("skills", "remove", "format", "--yes", profile="review")
    assert "Duplicate skill" in removal.stderr and "Removed" in removal.stdout
    assert not user.exists() and not review.exists() and regular.exists() and asset.is_file()

    settings["skills"]["groups"]["python"].append("@python")
    write_config(config, settings)
    assert "cyclic skill group" in cli("config", "check", fail=True).stderr
    print("profile skill groups honored overlays, duplicate warnings, path selection, and session toggles")
