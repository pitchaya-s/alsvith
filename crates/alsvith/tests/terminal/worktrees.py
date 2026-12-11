"""Named worktrees keep terminal launch and cleanup scoped to the checkout."""

import json

from .changes import git
from .fixture import turn, wait_for
from .recovery import Journey


def named_worktree_session(root, port):
    def configure(settings):
        settings["workspace"] = {"list_scope": "global"}

    journey = Journey(root, "named-worktree-session", port, configure)
    git(journey.workspace, "init", "-q")
    git(journey.workspace, "add", "fixture.md")
    git(journey.workspace, "-c", "commit.gpgsign=false", "commit", "-qm", "Fixture")

    with journey.attended("Ask a question", arguments=("--worktree", "isolated")) as terminal:
        entries = json.loads(journey.cli("worktrees", "list", "--json").stdout)
        entry, = entries
        assert entry["name"] == "isolated" and entry["branch"] == "alsvith/isolated"
        busy = journey.cli("worktrees", "remove", "isolated", check=False)
        assert busy.returncode == 2 and "worktree" in busy.stderr and "in use" in busy.stderr
        turn(terminal, "Conversation in the isolated worktree.")
        wait_for(terminal, "Fixture response.")
        wait_for(terminal, "Ready")

    journey.cli("run", "A newer conversation in the source checkout.")
    with journey.attended("Conversation in the isolated worktree.",
                          arguments=("--worktree", "isolated", "--continue")) as terminal:
        wait_for(terminal, "Fixture response.")
        wait_for(terminal, "A newer conversation in the source checkout.", present=False)

    journey.cli("worktrees", "remove", "isolated")
    assert json.loads(journey.cli("worktrees", "list", "--json").stdout) == []
    assert journey.file.read_text() == "Before review.\n"
    print("Named worktrees isolated terminal sessions, scoped continuation, and held a cleanup lease")
