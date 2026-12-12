# Conversations and recovery

## Find and resume

Start with `alsvth --continue` to reopen the most recent conversation, or `alsvth --resume` to choose one from the list. Inside the interface, open `/sessions` to browse sessions for the current workspace. Saved sessions keep their recipient and workspace scope. Open `/context` after reopening one to inspect that binding. Use `--all` on the CLI to find sessions across workspaces.

```sh
alsvth sessions list --all
alsvth sessions search "workshop agenda" --all
alsvth sessions show SESSION_ID
alsvth run --resume SESSION_ID "Summarize our decisions."
```

Use `/organize` to open the organization editor for a conversation. Name, tag, move, or archive a session so you can find it later. [Session commands](../commands/conversations.md#alsvth-sessions)

A saved preset records the selected profile, agent, policy, effort, and tool, skill, and MCP overrides. Inspect it with `alsvth sessions preset SESSION_ID --json`. A branch copies that preset and can change it independently. If the active configuration has removed the saved connection, the transcript remains available. Restore the connection and use `/reload` to send to it again.

## Branch, rewind, and restore

Choose the operation that matches what you want to recover.

| Terminal command | Effect |
| --- | --- |
| `/fork` | Start a branch at an earlier prompt |
| `/rewind-chat` | Review switching the conversation to an earlier view |
| `/timeline` | Review reopening a saved conversation view |
| `/edits` | Review restoring one recorded workspace edit |
| `/rewind` | Review captured file changes from a selected turn |
| `/rewind-all` | Review both the history view and the captured file changes |
| `/redo` | Review restoring the retained file versions and any associated history view |
| `/checkpoint NAME` | Save a named checkpoint of permitted workspace files |
| `/checkpoints` | Browse checkpoints and preview their restoration |

A rewind can stage the selected prompt for revision. Inspect its earlier sources and attach the ones you want to send. File restores compare the reviewed versions before applying changes. When using `/rewind-all`, the history switch and the file receipt settle together.

In scripts, preview first and use the returned confirmation token to apply the reviewed change.

```sh
alsvth sessions turns SESSION_ID
alsvth sessions rewind SESSION_ID --before EVENT_SEQUENCE --conversation --json
alsvth sessions rewind SESSION_ID --before EVENT_SEQUENCE --conversation --approve CONFIRMATION
alsvth sessions redo SESSION_ID
```

Use `alsvth checkpoints save NAME` for a named workspace snapshot and `alsvth checkpoints restore CHECKPOINT_ID` for its preview. Include `--prune` only when you want the review to include deletion of eligible extra files. [Checkpoint commands](../commands/conversations.md#alsvth-checkpoints)

In `/checkpoints`, the key legend shows how to include extra files in the removal plan. The picker shows a warning above the results while that option is active.

## Export and import

Export committed events for scripting or use a portable bundle to transfer a conversation.

```sh
alsvth sessions export SESSION_ID
alsvth sessions export SESSION_ID --bundle --output conversation.json
alsvth sessions import conversation.json
```

Add `--include-content` to an event export to include transcript and tool content. Review a portable bundle before sharing it. Archive conversations you want to keep out of the main list. Use `alsvth sessions delete SESSION_ID --yes` when you intend to remove the saved data. [Stored data](../safety.md#credentials-and-conversations)

## Recover after interruption

Find the waiting or interrupted request in `/queue`, or run `alsvth queue show REQUEST_ID`. For a pending action, inspect `alsvth sessions pending SESSION_ID` and the recorded proposal before restoring or acknowledging it. A pending rewind includes the command for reopening its preview. Review the remaining changes and approve that new preview.

Recover an eligible request in `/queue` or with `alsvth queue recover REQUEST_ID --review`. Use the original profile, agent, recipient, and workspace. Completed tool receipts stay available during recovery.
