# Models, reasoning, and context

## Configure an endpoint

Set a name under `providers` and select it from a profile. Use the model ID and context limit provided by your endpoint.

```lua
return {
  providers = {
    local_model = {
      kind = "openai_compatible",
      base_url = "http://127.0.0.1:11434/v1",
      model = "your-local-model",
      context_window = 16384,
      tool_mode = "compatible",
    },
  },
  profiles = {
    general = { provider = "local_model" },
  },
}
```

Set `tool_mode = "compatible"` for an OpenAI-compatible endpoint that supports tool calls. Add `credential = "env:PROVIDER_API_KEY"` when a privately configured endpoint requires a key. Set `stream_usage = true` when this endpoint supports Chat Completions stream usage. Set `structured_output = "json_object"` to request a JSON object with local schema validation. [Choose how a schema reaches the model](#choose-how-a-schema-reaches-the-model) Use `/provider` to connect a saved account through the wizard. [Provider setup](../get-started/providers.md) · [Request limits and execution](execution.md)

## Providers

Each `providers.NAME` defines an inference connection. Set `profiles.NAME.provider` or `--connection NAME` to select it. The provider wizard can save a managed connection and a matching profile.

| Field | Value and default | Effect |
| --- | --- | --- |
| `kind` | Required provider protocol | Choose from the protocols below. |
| `model` | Required exact model ID | Select the model sent to the endpoint. |
| `base_url` | URL, protocol default when omitted | Override the endpoint for supported protocols. Compatible endpoints require it. ChatGPT OAuth, OpenRouter, and Gemini OAuth use their official endpoints. |
| `credential` | Secret reference or saved registration | Use `env:NAME` or `keyring:NAME` for a key. Sign in to create managed account references. |
| `context_window` | Integer in tokens, 32,768 fallback | Bound the model context. Compatible endpoints require an explicit value. |
| `tool_mode` | `"compatible"` for compatible endpoints | Enable function tools when the endpoint implements compatible tool calls. Native protocols use their own tool behavior. |
| `stream_usage` | Boolean, `false` | Request usage in streaming Chat Completions responses. Applies to compatible endpoints. |
| `structured_output` | `"auto"`, `"schema"`, `"final"`, or `"json_object"`. Default `"auto"` | How a requested output schema reaches the model. Alsvith validates the result locally in every mode. |
| `reasoning_efforts` | Optional list of levels | Select which non-default levels the model offers. Set a distinct level once. |
| `reasoning_summary` | `"off"`, `"auto"`, `"concise"`, or `"detailed"`. Default `"off"` | Request summaries on Responses connections. Anthropic and Gemini accept `"auto"`. |
| `reasoning_token_budget` | Integer starting at −1, Gemini only | Set a numeric thinking budget in place of named effort levels. Gemini interprets the configured value. |
| `sampling` | Table of `temperature`, `top_p`, `top_k`, and `seed`. Unset by default | Send sampling controls with each request. Omitted fields keep the provider's defaults. |
| `idle_timeout_seconds` | 1–3600, 300 by default | Treat the request as stalled when the endpoint sends nothing for this long. Raise it for a local model that loads slowly. |
| `prompt_caching` | `true` or `false`, on by default for `anthropic` | Mark the instructions, tools, and conversation so Anthropic bills repeated input at its cached rate. |
| `images` | `true` or `false`. Unset by default | Say whether the model takes pictures. Unset, attached pictures are sent and the provider decides. With `false`, a turn that attaches a picture is refused before any request, and pictures from earlier turns and from tool results are replaced by a note saying they were left out. |
| `documents` | `true` or `false`. Unset by default | Say whether the model reads PDF documents. Unset, attached documents are sent and the provider decides. With `false`, a turn that attaches a PDF is refused before any request, and documents from earlier turns and from tool results are replaced by a note. `images = false` leaves documents alone. |
| `pricing` | Map from exact model IDs to price tables | Enable estimated charge and cost budgets. |
| `fallback` | List of up to four other provider names. Empty by default | Connections that answer, in order, while this one is unavailable. [Fall back to another connection](#fall-back-to-another-connection) |
| `fallback_cooldown_seconds` | 1–86,400, 60 by default | How long a connection that failed is passed over when its provider names no wait. |
| `headers` | Map of header names to values. Empty by default | Send these HTTP headers with every request. [Send headers and query parameters](#send-headers-and-query-parameters) |
| `header_credentials` | Map of header names to `env:NAME` or `keyring:NAME` references. Empty by default | Send headers whose values are secrets. |
| `query` | Map of up to 16 parameter names to values. Empty by default | Add these parameters to every request URL. |
| `body` | Table of up to 32 fields. Empty by default | Add these fields to the body of every model request. [Add fields to the request body](#add-fields-to-the-request-body) |

| Protocol | `kind` |
| --- | --- |
| OpenAI Responses API | `"openai_responses"` |
| Registered ChatGPT account | `"chatgpt_oauth"` |
| OpenRouter | `"openrouter"` |
| Anthropic Messages | `"anthropic"` |
| Gemini API and Google OAuth | `"gemini"` |
| Chat Completions endpoint, including local models | `"openai_compatible"` |

A price table supplies `input` and `output` in USD per million tokens. `cache_read` and `cache_write` are optional and use the input price when omitted. Budgeted cost estimates reserve usage before each request and settle with provider reporting when available. [Configure prices and usage](execution.md#set-a-usage-or-cost-limit)

## Fall back to another connection

A rate limit, an outage, or an overloaded endpoint can stop a turn. List other connections under `fallback`, and the next one answers when the selected connection is unavailable.

```lua
return {
  providers = {
    main = { kind = "anthropic", model = "your-model", credential = "env:ANTHROPIC_API_KEY" },
    backup = { kind = "openrouter", model = "your-backup-model", credential = "env:OPENROUTER_API_KEY" },
    nearby = {
      kind = "openai_compatible",
      base_url = "http://127.0.0.1:11434/v1",
      model = "your-local-model",
      context_window = 32768,
      tool_mode = "compatible",
    },
  },
  profiles = { general = { provider = "main" } },
}
```

Add `fallback = { "backup", "nearby" }` to `providers.main` to try `backup` and then `nearby`. A fallback answers only when a connection reports that it is unavailable before it sends any output: a rate limit, a timeout, a server error, a refused connection, or an endpoint that stays silent. A request the provider rejects as invalid fails the turn as before, because another connection would not change it.

A connection that fails is passed over for the wait its provider names in `Retry-After`, or for `fallback_cooldown_seconds` when it names none. While Alsvith stays open, later requests go straight to the next connection that is ready. When every connection is resting, each one is tried again. When none answers, the turn's `model_retries` budget applies to the whole list, and the error names each connection's failure.

The terminal shows **Answered by** with the connection's name, and the `model_fallback` event runs your [terminal hooks](terminal.md). Each request in `alsvth run --json` and the session journal records the connection that answered and why the selected one did not.

What changes when a fallback answers:

- **Cost.** The request is charged at the fallback's `pricing`. A cost budget needs prices for every connection in the list.
- **Context.** Alsvith fits the conversation to the smallest `context_window` in the list, so any connection can take the next request.
- **Reasoning.** A fallback that does not offer the selected effort answers with the provider's default effort.
- **Pictures and documents.** A fallback with `images = false` is passed over for a conversation that holds pictures, and one with `documents = false` for a conversation that holds PDF documents.
- **Tools.** Every fallback must call tools when the selected connection does. `alsvth config check` reports one that cannot.
- **Workspace.** Alsvith treats the list as local only when every connection in it is on this machine. With a remote fallback, `workspace.share` and `--no-share-workspace` decide whether the model reads the workspace, as they do for a remote connection. [Startup and workspace](workspace.md)

Alsvith does not follow a fallback's own `fallback` list. `--model` changes the selected connection's model and leaves the fallbacks as configured.

## Send headers and query parameters

A gateway or a proxy in front of a model often asks for its own headers or URL parameters. Add them to the provider entry.

```lua
providers = {
  gateway = {
    kind = "openai_compatible",
    base_url = "https://gateway.example.com/v1",
    model = "team-model",
    context_window = 128000,
    tool_mode = "compatible",
    credential = "env:GATEWAY_MODEL_KEY",
    headers = { ["X-Team"] = "research" },
    header_credentials = { ["X-Gateway-Key"] = "keyring:gateway" },
    query = { ["api-version"] = "2025-01-01" },
  },
}
```

Put a secret in `header_credentials` rather than `headers`, so that settings and their exports hold only the reference. Alsvith reads the secret when the connection opens and, as it does for `credential`, replaces it with `[redacted]` if a reply repeats it. A connection fails to open when a referenced secret is missing.

A connection may send up to 16 headers in all. It cannot set the headers that carry its own transport or sign-in, such as `Host`, `Content-Type`, `x-api-key` for Anthropic, or `Authorization` when it has a `credential`. A compatible endpoint without a `credential` can take `Authorization` from `header_credentials`, for a gateway that expects another scheme. A query parameter name has up to 64 letters, digits, `-`, `_` or `.`, and its value up to 1,024 bytes. ChatGPT OAuth connections accept neither headers nor parameters, and Gemini connections leave `alt` to Alsvith. `alsvth config check` reports each of these.

The headers and parameters also go with the request that lists the endpoint's models.

## Add fields to the request body

Some endpoints take options that Alsvith has no setting for. Put them in `body`, and Alsvith adds them to each model request as JSON. For example, OpenRouter reads a PDF with OCR that it charges for when the model cannot read files itself. This connection asks for its free parser instead:

```lua
providers = {
  openrouter = {
    kind = "openrouter",
    model = "openrouter/free",
    credential = "env:OPENROUTER_API_KEY",
    body = {
      plugins = { { id = "file-parser", pdf = { engine = "cloudflare-ai" } } },
    },
  },
}
```

A field may add to an object that Alsvith sends, such as `generationConfig` for Gemini, but it cannot replace a value Alsvith sets. Use the matching setting for those, such as `sampling` for the temperature or the reasoning effort for `reasoning_effort`. `alsvth config check` reports a field that every request would conflict with, and a turn fails before its request when a field conflicts with something only that turn sets. `body` takes up to 16 KiB of JSON nested up to eight levels, and ChatGPT OAuth connections do not accept it.

## Set sampling controls

Add `sampling` to a provider entry to fix its randomness. Each field is optional, and Alsvith sends only the ones you set.

```lua
providers = {
  drafting = {
    kind = "openai_compatible",
    base_url = "http://127.0.0.1:11434/v1",
    model = "your-local-model",
    context_window = 16384,
    sampling = { temperature = 0.2, top_p = 0.9, seed = 7 },
  },
}
```

| Field | Range | Accepted by |
| --- | --- | --- |
| `temperature` | 0 to 2, or 0 to 1 for Anthropic | Every protocol except ChatGPT OAuth |
| `top_p` | Above 0, up to 1 | Every protocol except ChatGPT OAuth |
| `top_k` | 1 or more | Chat Completions endpoints, OpenRouter, Anthropic, and Gemini |
| `seed` | Integer | Chat Completions endpoints, OpenRouter, and Gemini |

`alsvth config check` rejects a field the protocol cannot send. A provider can still refuse a control for one model. Current Claude models return an error for `temperature`, `top_p`, and `top_k`, so leave `sampling` unset for them. To use different settings for the same endpoint, define a second provider entry and select it from another profile.

## Choose how a schema reaches the model

`--output-schema` asks for a final response that matches a JSON Schema. Many endpoints hold every token of a reply to the schema, so a model that receives the schema together with tools answers at once and never calls a tool. `structured_output` sets how Alsvith avoids that.

| Mode | Requests |
| --- | --- |
| `"schema"` | Every request carries the schema in the provider's native field. Use it where the endpoint accepts a schema beside tool calls. |
| `"final"` | While tools are offered, the schema is described in the instructions and the request carries no format. When the model's answer does not match, Alsvith sends one more request with the native schema and no tools. A request without tools carries the schema directly. |
| `"json_object"` | A compatible endpoint is asked for a JSON object, without the schema. |
| `"auto"` | `"schema"` for `openai_responses`, `chatgpt_oauth`, and `anthropic`. `"final"` for `openrouter`, `openai_compatible`, and `gemini`. |

The extra request in `"final"` mode counts toward the turn's usage and spending. A response that still does not match fails the turn, and no part of it enters the transcript.

## Reuse cached input

Each request repeats the instructions, tool list, and conversation so far. Anthropic bills that repeated input at a lower rate when a request marks it, and Alsvith marks it by default for `anthropic` connections. The first request pays a higher rate to store the input, and requests that follow within five minutes read it at the cached rate. A long tool loop or conversation costs much less as a result.

Set `prompt_caching = false` on a connection that mostly sends unrelated single prompts, such as a batch script, where the stored input is rarely read again. OpenAI and Gemini endpoints cache repeated input without a request setting. `alsvth sessions usage SESSION_ID` shows the cached input each request read and wrote.

## Choose reasoning effort

`/effort` lists levels for the selected model. Choose one directly with `/effort high` or restore its automatic choice with `/effort default`. Set a global default with `defaults.effort`, an agent's choice with `agents.NAME.effort`, or override it for an invocation with `--effort LEVEL`.

Use `providers.NAME.reasoning_efforts` to declare named provider levels. Gemini models with a numeric thinking budget can use `reasoning_token_budget`. Request a summary with `reasoning_summary = "auto"` on a supported model, and use `ui.presentation.reasoning.expanded` to expand summaries by default. Context inspection shows the effective model and effort.

## Reasoning

`"default"` leaves the effort to the provider. Explicit selections are `"none"`, `"minimal"`, `"low"`, `"medium"`, `"high"`, `"xhigh"`, and `"max"` where supported. `/effort` lists the selected model's available levels. `--effort` overrides `agents.NAME.effort`, which overrides `defaults.effort`.

## Select instruction sources

`agents.NAME.context.sources` orders agent instructions, workspace guidance, saved memory, and applied skills. Its shipped order is `{ "agent", "workspace", "memory", "skill" }`. Use the sources you want and set `max_instruction_bytes` to bound the assembled instructions. Agent instructions can include `instructions` and a `system_prompt_file`. Use `workspace.instructions` to select workspace guidance files. Explicit text attachments use the workspace scope and the active path rules.

Use `/remember TITLE | TEXT` to save a note and `/memory` to inspect the notes for the current recipient and workspace. The CLI supports `alsvth memory save TITLE TEXT`. When the memory source is active, `agents.NAME.memory = "relevant"` includes matching notes. The default uses manual selection. [Memory commands](../commands/local.md#alsvth-memory)

## Manage long conversations

Open `/context` to see the context summary and usage for the active session. As room runs low, Alsvith can summarize older turns and reuse the recorded summary. Select `context.compaction.mode = "prune"` for whole-turn pruning. Set `keep_recent_turns` to control how much recent history stays verbatim.

Use `/compact` or `alsvth compact SESSION_ID` on a settled conversation to request a summary. The transcript remains available for browsing and search. The default policy can send excerpts of long tool results when the model window is tight. Set `context.tool_results = "full"` if the model must receive complete retained results, and use a larger context window or narrower tool requests when they do not fit. [Conversations](../guides/conversations.md)

## Context and compaction

| Key under `agents.NAME.context` | Value and default | Effect |
| --- | --- | --- |
| `sources` | Ordered list of `"agent"`, `"workspace"`, `"memory"`, and `"skill"`. Default uses that order | Assemble the allowed instructions and sourced text in this order. |
| `max_instruction_bytes` | 1,024–65,536, default 65,536 | Byte limit for the assembled instruction block. |
| `tool_results` | `"excerpt"` or `"full"`. Default `"excerpt"` | Permit shortened tool output in a tight model window or require full retained output. |
| `compaction.mode` | `"summarize"` or `"prune"`. Default `"summarize"` | Replace older context with a recorded summary or omit whole older turns. |
| `compaction.summary_tokens` | 128–2,048, default 512 | Maximum model output for a summary. |
| `compaction.wall_seconds` | 1–180, default 30 | Time allowance for generating a summary. |
| `compaction.keep_recent_turns` | 1–64, default 2 | Preserve this many recent turns in the compaction window. |
| `compaction.instructions` | Text, up to 4,096 bytes | Instructions sent to the summarizing model. Use `config defaults` for the shipped prompt. |
