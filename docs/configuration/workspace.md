# Startup and workspace

## Configuration files

| Setting | Value | Effect |
| --- | --- | --- |
| `imports` | Ordered list of paths to Lua files | Merge each imported table before the declaring file. Paths resolve relative to that file and stay in the main configuration directory. |
| `alsvith.array({})` | Lua helper | Explicitly supply an empty list, replacing an inherited list. |
| `alsvith.null` | Lua value | Clear an optional setting inherited from an earlier file or preset. |
| `defaults.profile` | Profile name, `"general"` by default | Choose a startup profile. `--profile` takes precedence over `ALSVITH_PROFILE`, which takes precedence over this field. |
| `defaults.policy` | Policy name, `"ask-for-approval"` in the shipped configuration | Set the policy when the profile and invocation leave it unset. A custom policy table supplies its own default selection. |
| `defaults.effort` | Effort level, `"default"` by default | Set reasoning effort when the invocation and agent leave it unset. [Effort levels](models.md#reasoning) |

The user file defaults to `~/.alsvith/config.lua`. Use `--config FILE` for an alternate configuration. Saved provider registrations load before its overrides. Named tables merge by key. Scalars and lists replace earlier values. The project file has a restricted set of fields described below. [Lua examples and reload](../configuration.md)

## Workspace

| Key under `workspace` | Value and default | Effect |
| --- | --- | --- |
| `root` | Path, `true`, or `false`. Default `"."` | Select the launch-relative or absolute workspace. `true` selects the launch directory. `false` starts personal mode. |
| `share` | Boolean, `true` | Allow eligible automatic workspace access for remote providers. Explicit attachments remain selectable with `false`. |
| `list_scope` | `"workspace"`, `"global"`, or `"session"`. Default `"workspace"` | Set the starting scope for session and task pickers. An invocation can set its own scope. |
| `folders` | List of up to 8 paths, empty | Let the read tools also read these folders beside the workspace. [Added folders](#added-folders) |
| `exclude` | List of workspace-relative glob patterns, empty | Exclude paths from eligible file operations and workspace source discovery. |
| `instructions` | List of workspace-relative instruction paths, empty | Select guidance included by the agent's `workspace` context source under the sharing and path rules. |
| `discover_instructions` | Boolean, `true` | Include the workspace's own guide as guidance when one exists. |
| `guide_names` | List of up to 8 workspace-relative paths. Default `{ "AGENTS.md", "CLAUDE.md" }` | Paths to try in order. The first one that holds text is the guide. |
| `guide_max_bytes` | Integer from 256 to 1,048,576, default 32,768 | Include at most this many bytes of the guide. |
| `folder_guides` | Boolean, `true` | Send a subfolder's guide with the model's first read of a file below it. Needs `discover_instructions`. [Workspace guidance](#workspace-guidance) |
| `respect_gitignore` | Boolean, `true` | Apply `.gitignore` from the workspace folder and its subfolders when listing, searching, or suggesting files. [File discovery](#file-discovery) |
| `source_scan_limit` | Integer from 1 to 1,000,000, default 100,000 | Bound filesystem entries visited by the file picker per search. |
| `edit_history.enabled` | Boolean, `true` | Record recoverable versions for new managed edits. |
| `edit_history.max_entries` | Integer, 128 | Cap the number of retained edits. |
| `edit_history.max_bytes` | Integer, 64 MiB | Cap retained edit content in bytes. |
| `checkpoints.max_paths` | Integer, 8,192, up to 32,768 | Cap paths per checkpoint. |
| `checkpoints.max_file_bytes` | Integer, 4 MiB, up to 32 MiB | Cap bytes per eligible file. |
| `checkpoints.max_bytes` | Integer, 64 MiB, up to 512 MiB | Cap bytes per checkpoint. |
| `checkpoints.max_store_bytes` | Integer, 512 MiB | Cap bytes held by the checkpoint store. |

Checkpoint limits must allow at least one path and one byte, and the per-file, checkpoint, and store limits must increase in that order or be equal. Select a folder with `--workspace` or start without it with `--no-workspace`. `--share-workspace` and `--no-share-workspace` override the remote sharing choice. [Recovery](../guides/conversations.md#branch-rewind-and-restore)

## File discovery

`files_list`, `files_search`, `@` file suggestions, and the `/attach` picker apply `.gitignore` patterns within the selected workspace. Patterns apply relative to the folder containing the ignore file, and rules in subfolders can override rules from above. Discovery matches paths on disk, including tracked files. Set `workspace.respect_gitignore = false` in your Lua configuration to include paths that match ignore patterns.

Use `workspace.exclude` and workspace path rules to control access. Explicit file reads and attachments follow those rules. [Workspace path rules](policies.md#workspace-path-rules)

## Added folders

A task can need files from outside the workspace, such as a neighbouring repository or a library's sources. List such folders in `workspace.folders`, or add one for a single run with `--add-dir DIR`, which you can repeat. A relative path in the settings starts at the workspace folder, `~/` starts at your home folder, and a relative `--add-dir` starts at the launch folder. A session reads at most 8 added folders.

```lua
return {
  workspace = {
    folders = { "../api", "~/src/shared-lib" },
  },
}
```

The model reads an added folder by naming it in the `folder` argument of `files_read`, `files_list`, `files_search`, and `code_outline`, with paths relative to that folder. Each folder is named after its last path component, with characters other than letters, digits, `-`, `_`, and `.` replaced by `-`. A second folder with the same name gets `-2`, and so on. Tool activity shows the folder name before the path, such as `api:src/main.rs`, and `/context` lists each folder with its location.

Added folders are read-only. The edit tools refuse the `folder` argument and change only the workspace. Reads follow the same rules as in the workspace:

- `workspace.exclude`, the folders Alsvith always hides such as `.git` and `.ssh`, and `.gitignore` when `respect_gitignore` is on.
- The active policy's workspace path rules, matched against paths inside the folder. A rule for `**/*.pem` covers every added folder, and a rule for `src/**` covers each folder's own `src`.
- Approvals you remember for a read in an added folder apply only to that folder.

Sandboxed commands can read the added folders and cannot change them. Attachments and `@` file suggestions cover the workspace only.

A folder inside the workspace is skipped, because the workspace already holds it. Alsvith refuses to start with a folder that holds the workspace or the Alsvith data folder, or one inside `.ssh`, `.config`, `.git`, or another folder it keeps private. Added folders need a workspace: `--add-dir` with `--no-workspace` is an error, and `workspace.folders` has no effect without a workspace. A repository's project configuration cannot add folders. Conversations do not save their folders, so a resumed conversation reads the folders of the current launch.

## Workspace guidance

Many projects keep instructions for coding agents in a file such as `AGENTS.md`. Alsvith looks in the workspace folder for each path in `workspace.guide_names`, in order, and includes the first one that holds text with each request as workspace guidance. The shipped list is `AGENTS.md`, then `CLAUDE.md`. The model receives the file as data from the workspace. It grants no permissions, and the active policy still decides every action.

The file is included under the same conditions as a path in `workspace.instructions`. The workspace must be shared with the selected provider, the policy must allow workspace reads, and the path rules and `workspace.exclude` must allow the file. Alsvith includes up to `workspace.guide_max_bytes` of the file, 32 KiB by default, and tells the model when the rest was left out. A file that is missing, empty, or not text is skipped, and the next path is tried. Set `discover_instructions = false` to send only the paths you list.

A path that `workspace.instructions` already lists counts as the guide. The search ends there and the file is sent once. A file above the workspace is never read.

A subfolder can have a guide of its own. The first time the model reads a file below such a folder, the read carries the folder's guide, found by the file names in `guide_names`, such as `src/AGENTS.md`. Guides of nested folders follow from the outermost inward, each sent once while the conversation stays open, with up to 16 KiB of each guide and 32 KiB in one read. The guide must pass the same path rules and exclusions. Set `workspace.folder_guides = false` to send only the workspace folder's guide.

```lua
return {
  workspace = {
    guide_names = { "docs/AGENTS.md", "AGENTS.md" },
    guide_max_bytes = 16 * 1024,
  },
}
```

## Project configuration

`--trust-project` admits the selected workspace's `.alsvith/config.lua`. It accepts `workspace.exclude`, `workspace.instructions`, and `defaults.profile`. Project exclusions narrow workspace access and the profile is offered as a suggestion. Review the project file and its guidance before admitting it. [Permissions and data](../safety.md)

## Environment

| Variable | Use |
| --- | --- |
| `ALSVITH_PROFILE` | Default profile for an invocation without `--profile`. |
| `ALSVITH_MODEL` | Default model override for an invocation without `--model`. |
| `XDG_DATA_HOME` | Base for the Linux `alsvith` data directory. Set `--data-dir` to override it. The home fallback is `~/.local/share/alsvith`. |
| `VISUAL`, `EDITOR` | Editor fallback when `ui.editor` is unset. |
| `TERM`, `COLORTERM` | Terminal capabilities used for display. |
| `NO_COLOR` | A nonempty value selects a monochrome terminal palette. |

Credentials supplied by a provider, MCP server, or header can name an environment variable with `env:NAME`. `keyring:NAME` refers to a saved secret. Use the provider wizard to create account registrations. [Provider setup](../get-started/providers.md)
