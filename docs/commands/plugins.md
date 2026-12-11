# Plugin commands

Use the CLI to install, list, update and remove plugins. [Plugins](../guides/plugins.md)

## `alsvth plugins`

| Command | Use |
| --- | --- |
| `alsvth plugins list` | List plugins, their versions and descriptions, and the entries and skills each one adds. Add `--json` for scripts. |
| `alsvth plugins add SOURCE` | Install a plugin from a local folder or a Git URL starting with `https://`, `http://`, `ssh://`, `git@` or `file://`. A folder is copied without its `.git` data and cannot hold links. |
| `alsvth plugins add SOURCE --name NAME` | Install under another name, such as when the repository name is not a valid plugin name. Names use letters, digits, `-` and `_`. |
| `alsvth plugins add URL --ref BRANCH_OR_TAG` | Clone a branch or a tag rather than the default branch. |
| `alsvth plugins update [NAME]` | Fetch the newest commit of every plugin that came from Git, or of one. A plugin whose new commit does not load stays at its previous commit. |
| `alsvth plugins remove NAME --yes` | Delete an installed plugin. |

Plugins install into the `plugins` folder beside the configuration file that `--config` selects. `add` and `update` run the `git` program with its password prompt turned off, so a private repository needs credentials that Git finds on its own, such as a credential helper or an SSH agent.
