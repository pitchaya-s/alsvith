# Configure tools

## Tool filters

Use `profiles.NAME.tools` to choose which eligible tools the profile offers to the model.

| Key | Value | Effect |
| --- | --- | --- |
| `default` | `"on"` by default or `"off"` | Start with all eligible tools or an empty selection. |
| `include` | List of names, empty by default | Add exact tools to the selection. |
| `exclude` | List of names, empty by default | Remove exact tools. Exclusions take precedence. |

Use exact model-facing tool names. Run `alsvth tools list --all` for the names and availability reasons under your selected provider and workspace. Use an approval policy to control when an eligible tool requires review. [Tool contracts](../guides/tool-contracts.md) · [Approval policies](policies.md)

## Define a local tool

Each `custom_tools` entry supplies a description, an input schema, an optional output schema, and a bounded Lua handler.

```lua
return {
  custom_tools = {
    seats = {
      description = "Count the seats across two workshop rooms.",
      input_schema = {
        type = "object",
        required = { "first", "second" },
        properties = { first = { type = "integer" }, second = { type = "integer" } },
      },
      output_schema = {
        type = "object",
        required = { "total" },
        properties = { total = { type = "integer" } },
      },
      script = "return { total = args.first + args.second }",
    },
  },
}
```

This tool appears as `lua_seats`. Include it in an explicit profile tool list to offer it to the model. The `local_compute` policy controls whether a Lua tool can run automatically or requires approval. Inputs and outputs are checked against their contracts. Keep handler data in `args` and return a JSON-compatible value. [Inspect the tool catalog](../guides/tools.md#inspect-tool-access)

### Lua tool options

Each `custom_tools.NAME` entry creates model-facing tool `lua_NAME`.

| Field | Value and effect |
| --- | --- |
| `description` | Required user-readable explanation passed to the model. |
| `input_schema` | Required JSON Schema table for the call's arguments. |
| `output_schema` | Optional JSON Schema table for the result. |
| `script` | Required Lua code. Read the validated input as `args` and return a JSON-compatible value. |
| `timeout_ms` | Milliseconds of execution, 10–5,000, default 500. |
