# First session

Start with a disposable file and a model that supports tool calls. This example allows the selected provider to receive eligible content from the scratch workspace.

```sh
mkdir -p alsvith-scratch
printf 'Status: draft\n' > alsvith-scratch/status.txt
alsvth --workspace ./alsvith-scratch --share-workspace
```

## Ask for a reviewed change

1. Type `/` to browse commands. Open `/context` to inspect the model, workspace, and sharing scope.
2. Open `/policy` and choose **Ask for approval**.
3. Send `Replace Status: draft with Status: ready in status.txt.`
4. Read the proposed path and diff. In the shipped keymap, Ctrl+Y approves and Ctrl+N declines.
5. Open `/edits` to find the saved edit and inspect its reverse diff.

Use `/rewind-all` to review both the earlier conversation and its captured changes. Use `/redo` to review restoring the saved view and file versions. [Conversations and recovery](../guides/conversations.md#branch-rewind-and-restore)

## Chat with a selected file

With the same scratch folder, explicitly attach a text file and withhold automatic workspace sharing.

```sh
alsvth --workspace ./alsvith-scratch --no-share-workspace run --attach status.txt "Summarize the status in one line."
```

In the terminal, type `@` and part of a file name, or use `/attach`, to choose a text file. Pictures attach the same way, and you can drop a picture file on the terminal window. [Show the model a picture](../guides/terminal.md#show-the-model-a-picture) Use `alsvth --no-workspace` to start a personal conversation. [Permissions and data](../safety.md#choose-what-the-model-receives)

## Find the conversation again

Launch Alsvith from `alsvith-scratch` or pass the same `--workspace` again, then choose the conversation in `/sessions`. Use `alsvth sessions list --all` to find sessions from other folders. [Terminal controls](../guides/terminal.md) · [Session commands](../commands/conversations.md#alsvth-sessions)
