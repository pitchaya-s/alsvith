# Connect a model provider

Choose a provider in the first-launch wizard or select **Connect a provider** in `/provider`. Select a model from the catalog, or enter its ID when the connection offers manual entry. The connection test sends a sample prompt to the endpoint.

## Set up an account or key

Run `alsvth setup` for the CLI wizard. Run `alsvth auth providers` to list the current routes, and `alsvth auth list` to inspect saved connections.

| Account or service | Setup command |
| --- | --- |
| ChatGPT account | `alsvth auth login openai` |
| OpenAI API key | `alsvth auth login openai-api` |
| OpenRouter browser authorization | `alsvth auth login openrouter` |
| Existing OpenRouter API key | `alsvth auth login openrouter-api` |
| Anthropic or Gemini API key | `alsvth auth login anthropic` or `alsvth auth login gemini` |
| DeepSeek, Groq, Mistral, or xAI API key | `alsvth auth login deepseek`, `groq`, `mistral`, or `xai` |
| Local or compatible endpoint | `alsvth auth login local` |

The available models depend on the connected account and its catalog. Use the ChatGPT route for account sign-in and the OpenAI API route for API credentials. OpenRouter browser authorization supports `--device` for a separate browser. Gemini Google Cloud authorization uses `alsvth auth login gemini-oauth --client-json CLIENT --quota-project PROJECT` with a Desktop OAuth client and an enabled Generative Language API.

When using a separate data directory, connect your account in that directory. Use the same configuration and data directory for setup and later requests. [Credential and data controls](../safety.md#credentials-and-conversations)

## Connect a local model

Start your local inference server and use its Chat Completions base URL and installed model ID. For an Ollama server on its default local port, the base URL is `http://127.0.0.1:11434/v1`. You can declare the same connection in Lua. Enable compatible tool calls only when the model and server support that protocol. [Lua provider settings](../configuration/models.md#configure-an-endpoint)

## Switch connections during use

Open `/provider` to select a connection and `/model` to select one of its models. Use `/effort` to see supported reasoning settings. The CLI equivalents are `--connection NAME`, `--model ID`, and `--effort LEVEL`. Reopen a saved conversation under its saved recipient and workspace. [Conversation scope](../guides/conversations.md#find-and-resume)
