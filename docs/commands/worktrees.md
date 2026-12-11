# Worktrees

Use named Git worktrees to give parallel sessions separate files and branches. Start in a Git repository with a commit, or select its checkout with `--workspace`.

```sh
alsvth --worktree feature
alsvth --worktree fix run "Update the failing test."
alsvth --worktree feature --continue
```

Alsvith places named checkouts in the selected data directory and creates a Git branch called `alsvith/NAME`. Each checkout starts from a commit. Git shares history and branches across checkouts, while every checkout has its own working files. Selecting a subfolder with `--workspace` selects the corresponding subfolder in the worktree. Workspace sharing and action approvals apply to the selected folder.

| Command | Effect |
| --- | --- |
| `alsvth worktrees create NAME` | Create or inspect a named checkout. Add `--base REVISION` to start a new branch from a commit, branch, or tag. |
| `alsvth worktrees list` | Show named checkouts for the selected repository and data directory. |
| `alsvth worktrees remove NAME` | Remove a clean checkout. Git retains its branch and commits. |

All three commands support `--json`. The terminal and `run` select the checkout by name, and `--continue` and `run --resume` use the saved conversation's workspace scope. Keep the checkout when you want to return to its conversations.

Alsvith checks out committed files with Git hooks and filters disabled. Set up dependencies and generated files in each checkout as needed. Removal requires a checkout free of local changes, untracked files, and ignored files. Close sessions launched with its name before removing it.

Children launched with `delegation.isolation = "worktree"` also appear in this list. Review or commit their changes in the worktree before removing it. [Editable child checkouts](../configuration/agents.md#give-children-editable-checkouts)
