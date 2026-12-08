# Local data and diagnostics

Inspect the running environment with `doctor`. Keep notes with `memory` under the selected recipient and workspace. Check, back up, and restore every saved session with `store`.

## `alsvth memory`

Notes belong to a model recipient and a workspace or personal scope. Use the same connection and workspace when reading or editing them later. The agent's memory policy and context sources determine which notes enter a request. [Memory settings](../configuration/models.md#select-instruction-sources)

| Command | Use |
| --- | --- |
| `alsvth memory list` | List note IDs and titles visible in the active scope. |
| `alsvth memory show ID` | Print the title and text of one note. |
| `alsvth memory save TITLE TEXT` | Save a note and print its ID. Quote arguments with spaces. |
| `alsvth memory edit ID TITLE TEXT` | Replace the selected note's title and text. |
| `alsvth memory remove ID` | Delete the selected note from this scope. |

```sh
alsvth --no-workspace memory save "Workshop" "Confirm attendance by Friday."
alsvth --no-workspace memory list
```

## `alsvth store`

The session database holds conversations, tool receipts, saved edits, checkpoints, goals, workflows, schedules, and notes. These commands work on the whole database in the selected data directory. Provider accounts and stored keys stay outside a backup, so sign in again on a new machine.

| Command | Use |
| --- | --- |
| `alsvth store check` | Verify the database and print its size and contents. Add `--quick` to skip the index comparison. |
| `alsvth store backup FILE` | Write a consistent snapshot to a new private file and print its SHA-256 digest. Other sessions can keep running. |
| `alsvth store restore FILE` | Verify a backup and show what it contains. |
| `alsvth store restore FILE --yes` | Replace the current sessions with the verified backup. |

```sh
alsvth store backup ~/alsvith-sessions.sqlite3
alsvth store check
alsvth store restore ~/alsvith-sessions.sqlite3
alsvth store restore ~/alsvith-sessions.sqlite3 --yes
```

A backup never overwrites an existing file. `check` and a restore preview exit with 1 when they find damage, a broken reference, or a different storage layout, and each finding is printed. Add `--json` to any of these commands for a machine-readable result.

Close other Alsvith processes before restoring. A restore stops when a session is running or a queue supervisor holds the data directory. It first saves the current database as `sessions.before-restore-TIME.sqlite3` in the data directory and prints that path. Restore that file to undo the change, and delete it when you no longer need it. A file with an unmerged write-ahead log is a copy of a live database, so `restore` refuses it. Use `store backup` to create the file you keep.

## `alsvth completions` and `alsvth man`

Both commands describe the installed executable and read no configuration or session data.

| Command | Use |
| --- | --- |
| `alsvth completions SHELL` | Print a completion script for `bash`, `zsh`, `fish`, `elvish`, or `powershell`. |
| `alsvth man` | Print the manual page for the main command. |
| `alsvth man --dir DIRECTORY` | Write one page per command, such as `alsvth-store-restore.1`, and create the directory when needed. |

```sh
alsvth completions zsh > ~/.zfunc/_alsvth
alsvth man | man -l -
```

The scripts complete command and option names. Session IDs, profiles, and other names come from your configuration and data, so list them with the matching command. [Install completions](../get-started/install.md#add-completions-and-manual-pages)

## `alsvth doctor`

Show the version, the host, the configuration path, the local data directory, and whether contained command execution is available. `alsvth --version` prints the version line alone, with the release, the source commit, and the build target. For a supervisor started with `queue serve --listen`, use `alsvth --socket PATH doctor` to see the worker's selected recipient and workspace.

```sh
alsvth doctor
alsvth --config ./alsvith-test.lua --data-dir ./alsvith-test-data doctor
```

[Installation](../get-started/install.md) · [Troubleshooting](../troubleshooting.md)
