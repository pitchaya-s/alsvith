# Built-in tool contracts

This catalog is generated with a workspace, a compatible tool provider, and delegation to the `research` profile. The delegation schema lists profiles enabled by the active agent. Use `alsvth tools list --all` to inspect the catalog and blockers for your current scope.

## `agents_delegate`

Ask a named read-only agent to work on a separate task. Include the information the child needs in the task.

Effect `agent_delegation`.

```json
{
  "additionalProperties": false,
  "properties": {
    "profile": {
      "enum": [
        "research"
      ],
      "type": "string"
    },
    "task": {
      "maxLength": 16384,
      "minLength": 1,
      "type": "string"
    }
  },
  "required": [
    "profile",
    "task"
  ],
  "type": "object"
}
```

## `code_lookup`

Ask a language server about code in a workspace file: where a name is defined or implemented, where it is used (references), its type and documentation (hover), the file's symbols, project symbols matching a query, or the file's errors and warnings (diagnostics). Name the line and the symbol on it to ask about a place. Lines count from 1.

Effect `workspace_read`.

```json
{
  "additionalProperties": false,
  "properties": {
    "column": {
      "description": "where on the line, when symbol is not given",
      "minimum": 1,
      "type": "integer"
    },
    "line": {
      "description": "for definition, implementation, references and hover",
      "minimum": 1,
      "type": "integer"
    },
    "operation": {
      "enum": [
        "definition",
        "implementation",
        "references",
        "hover",
        "symbols",
        "workspace_symbols",
        "diagnostics"
      ],
      "type": "string"
    },
    "path": {
      "description": "workspace-relative file. For workspace_symbols, any file in the language to search",
      "type": "string"
    },
    "query": {
      "description": "the name to search for with workspace_symbols",
      "type": "string"
    },
    "symbol": {
      "description": "the name on that line to ask about",
      "type": "string"
    }
  },
  "required": [
    "operation",
    "path"
  ],
  "type": "object"
}
```

## `code_outline`

Find code definitions and their source lines in Rust, Python, Go, JavaScript, and TypeScript files. Omit query for an outline or supply part of a definition name to find it across the workspace. Uses local syntax parsing.

Effect `workspace_read`.

```json
{
  "additionalProperties": false,
  "properties": {
    "directory": {
      "description": "workspace-relative folder, omit for workspace root",
      "type": "string"
    },
    "glob": {
      "description": "only matching paths, such as src/**/*.rs or src/lib.rs",
      "type": "string"
    },
    "limit": {
      "default": 60,
      "maximum": 160,
      "minimum": 1,
      "type": "integer"
    },
    "query": {
      "description": "case-insensitive definition name or part of one",
      "maxLength": 160,
      "minLength": 1,
      "type": "string"
    }
  },
  "type": "object"
}
```

## `files_edit`

Propose creating or replacing one UTF-8 file. The user reviews the exact diff.

Effect `workspace_edit`.

```json
{
  "additionalProperties": false,
  "properties": {
    "path": {
      "description": "workspace-relative path",
      "type": "string"
    },
    "text": {
      "description": "complete desired file content",
      "type": "string"
    }
  },
  "required": [
    "path",
    "text"
  ],
  "type": "object"
}
```

## `files_list`

List accessible regular files below a workspace directory

Effect `workspace_read`.

```json
{
  "additionalProperties": false,
  "properties": {
    "directory": {
      "description": "omit for workspace root",
      "type": "string"
    },
    "glob": {
      "description": "only matching paths, such as src/**/*.rs. Without / it matches file names anywhere",
      "type": "string"
    }
  },
  "required": [],
  "type": "object"
}
```

## `files_patch`

Propose one unified text patch for one or more workspace files. Use Git-style --- and +++ headers, @@ ranges and exact context. Supports creating, removing, renaming and editing files, including regular-file executable mode changes. All affected paths share one review.

Effect `workspace_edit`.

```json
{
  "additionalProperties": false,
  "properties": {
    "patch": {
      "maxLength": 131072,
      "minLength": 1,
      "type": "string"
    },
    "strip": {
      "description": "leading path components to remove. Defaults to stripping standard Git a/ and b/ prefixes",
      "maximum": 32,
      "minimum": 0,
      "type": "integer"
    }
  },
  "required": [
    "patch"
  ],
  "type": "object"
}
```

## `files_read`

Read a bounded UTF-8 excerpt with source line numbers, or a whole PNG, JPEG, GIF or WebP picture or PDF document

Effect `workspace_read`.

```json
{
  "additionalProperties": false,
  "properties": {
    "lines": {
      "maximum": 300,
      "minimum": 1,
      "type": "integer"
    },
    "path": {
      "description": "workspace-relative path",
      "type": "string"
    },
    "start_line": {
      "minimum": 1,
      "type": "integer"
    }
  },
  "required": [
    "path"
  ],
  "type": "object"
}
```

## `files_replace`

Propose replacing one exact, uniquely matching snippet in an existing UTF-8 file. Include enough surrounding context for a unique match.

Effect `workspace_edit`.

```json
{
  "additionalProperties": false,
  "properties": {
    "new": {
      "type": "string"
    },
    "old": {
      "minLength": 1,
      "type": "string"
    },
    "path": {
      "description": "workspace-relative path",
      "type": "string"
    }
  },
  "required": [
    "path",
    "old",
    "new"
  ],
  "type": "object"
}
```

## `files_search`

Find literal text or a regular expression in accessible UTF-8 files

Effect `workspace_read`.

```json
{
  "additionalProperties": false,
  "properties": {
    "context": {
      "description": "lines shown around each match",
      "maximum": 5,
      "minimum": 0,
      "type": "integer"
    },
    "directory": {
      "description": "omit for workspace root",
      "type": "string"
    },
    "glob": {
      "description": "only matching paths, such as **/*.rs",
      "type": "string"
    },
    "ignore_case": {
      "type": "boolean"
    },
    "query": {
      "type": "string"
    },
    "regex": {
      "description": "query is a regular expression without backreferences or lookaround",
      "type": "boolean"
    }
  },
  "required": [
    "query"
  ],
  "type": "object"
}
```

## `git_inspect`

Read the current Git HEAD reference and resolve a loose ref when present

Effect `workspace_read`.

```json
{
  "additionalProperties": false,
  "properties": {},
  "required": [],
  "type": "object"
}
```

## `process_output`

Read what a process started with process_start printed since you last read it, and whether it still runs. Without number, list the processes.

Effect `local_compute`.

```json
{
  "additionalProperties": false,
  "properties": {
    "number": {
      "minimum": 1,
      "type": "integer"
    },
    "wait_seconds": {
      "description": "wait this long for new output when there is none yet",
      "maximum": 30,
      "minimum": 0,
      "type": "integer"
    }
  },
  "type": "object"
}
```

## `process_run`

Ask to run a system executable inside an isolated copy of selected workspace files. Use argv, not shell syntax.

Effect `process`.

```json
{
  "additionalProperties": false,
  "properties": {
    "argv": {
      "items": {
        "type": "string"
      },
      "maxItems": 40,
      "minItems": 1,
      "type": "array"
    },
    "scratch": {
      "description": "make the disposable workspace copy writable",
      "type": "boolean"
    }
  },
  "required": [
    "argv"
  ],
  "type": "object"
}
```

## `process_start`

Ask to start a program that keeps running in the background, such as a development server or a file watcher, where process_run would run it. Returns its number and first output. Read more with process_output and end it with process_stop. Use argv, not shell syntax.

Effect `process`.

```json
{
  "additionalProperties": false,
  "properties": {
    "argv": {
      "items": {
        "type": "string"
      },
      "maxItems": 40,
      "minItems": 1,
      "type": "array"
    },
    "scratch": {
      "description": "make the disposable workspace copy writable",
      "type": "boolean"
    }
  },
  "required": [
    "argv"
  ],
  "type": "object"
}
```

## `process_stop`

Stop a process started with process_start and read its last output.

Effect `local_compute`.

```json
{
  "additionalProperties": false,
  "properties": {
    "number": {
      "minimum": 1,
      "type": "integer"
    }
  },
  "required": [
    "number"
  ],
  "type": "object"
}
```

## `todo_update`

Show the user your steps for multi-step work. Each call replaces the list. Keep one item in_progress and mark each done when it is finished.

Effect `local_compute`.

```json
{
  "additionalProperties": false,
  "properties": {
    "items": {
      "items": {
        "additionalProperties": false,
        "properties": {
          "status": {
            "enum": [
              "pending",
              "in_progress",
              "done"
            ],
            "type": "string"
          },
          "text": {
            "maxLength": 200,
            "type": "string"
          }
        },
        "required": [
          "text",
          "status"
        ],
        "type": "object"
      },
      "maxItems": 50,
      "type": "array"
    }
  },
  "required": [
    "items"
  ],
  "type": "object"
}
```

## `tool_search`

Find available MCP tools by exact name or keywords in their names and descriptions. Search before calling a tool whose contract is absent. Matching contracts can become available on the next step. Use an exact tool name or a short query for the most relevant results.

Effect `local_compute`.

```json
{
  "additionalProperties": false,
  "properties": {
    "limit": {
      "maximum": 5,
      "minimum": 1,
      "type": "integer"
    },
    "query": {
      "maxLength": 160,
      "minLength": 1,
      "type": "string"
    }
  },
  "required": [
    "query"
  ],
  "type": "object"
}
```

## `user_ask`

Ask the operator for decisions needed to continue. Use stable IDs and concise choices. Answers are returned as JSON. Never request passwords, keys, or secrets.

Effect `operator_input`.

```json
{
  "additionalProperties": false,
  "properties": {
    "questions": {
      "items": {
        "additionalProperties": false,
        "properties": {
          "allow_text": {
            "description": "Allow a custom text answer to a choice question",
            "type": "boolean"
          },
          "choices": {
            "description": "Provide choices for single and multiple modes",
            "items": {
              "additionalProperties": false,
              "properties": {
                "detail": {
                  "maxLength": 240,
                  "type": "string"
                },
                "id": {
                  "maxLength": 32,
                  "minLength": 1,
                  "pattern": "^[A-Za-z0-9_-]+$",
                  "type": "string"
                },
                "label": {
                  "maxLength": 120,
                  "minLength": 1,
                  "type": "string"
                }
              },
              "required": [
                "id",
                "label"
              ],
              "type": "object"
            },
            "maxItems": 8,
            "type": "array"
          },
          "id": {
            "maxLength": 32,
            "minLength": 1,
            "pattern": "^[A-Za-z0-9_-]+$",
            "type": "string"
          },
          "mode": {
            "enum": [
              "single",
              "multiple",
              "text"
            ],
            "type": "string"
          },
          "prompt": {
            "maxLength": 768,
            "minLength": 1,
            "type": "string"
          }
        },
        "required": [
          "id",
          "prompt",
          "mode"
        ],
        "type": "object"
      },
      "maxItems": 6,
      "minItems": 1,
      "type": "array"
    }
  },
  "required": [
    "questions"
  ],
  "type": "object"
}
```

## `web_fetch`

Ask to fetch one public HTTPS URL. No script execution or redirects.

Effect `public_fetch`.

```json
{
  "additionalProperties": false,
  "properties": {
    "url": {
      "type": "string"
    }
  },
  "required": [
    "url"
  ],
  "type": "object"
}
```

## `web_search`

Ask to search the web. Returns titles, links and snippets. Read a result with web_fetch.

Effect `public_fetch`.

```json
{
  "additionalProperties": false,
  "properties": {
    "query": {
      "maxLength": 400,
      "type": "string"
    },
    "results": {
      "maximum": 10,
      "minimum": 1,
      "type": "integer"
    }
  },
  "required": [
    "query"
  ],
  "type": "object"
}
```
