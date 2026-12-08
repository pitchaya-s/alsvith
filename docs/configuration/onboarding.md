# Setup wizard

Set `ui.onboarding` for initial connection setup and the **Connect a provider** action in `/provider`. It controls wizard choices and copy. Use `providers` to configure inference connections. [Model settings](models.md)

| Key | Value and effect |
| --- | --- |
| `default_provider` | The highlighted provider route. Defaults to `"openai"`. |
| `provider_order` | The route IDs offered in order. Include the default provider. |
| `local_endpoint` | Suggested base URL for a local endpoint. Defaults to `http://127.0.0.1:11434/v1`. |
| `context_window` | Suggested context window in tokens. Defaults to 32,768. |
| `providers.ROUTE.label` | Text for a provider route. |
| `providers.ROUTE.detail` | Secondary explanation of that route. |
| `prompts.KEY` | Single-line text for the indicated wizard prompt. |

The route IDs are `openai`, `openai-api`, `anthropic`, `local`, `gemini`, `openrouter`, `gemini-oauth`, `openrouter-api`, `deepseek`, `groq`, `mistral`, and `xai`. [Connect a provider](../get-started/providers.md)

## Prompt keys

| Setup step | Keys |
| --- | --- |
| Provider selection | `choose_provider` is the chooser heading. `connect_provider` and `connect_provider_detail` label and explain adding a connection. |
| Exiting setup | `setup_stopped` is the message after stopping. `try_another` returns to selection and `exit_setup` labels the exit action. |
| Shared wizard interface | `setup_brand` is the heading brand. `setup_search` is the filter hint and `setup_empty` is the empty list message. |
| Key hints | `setup_choose_hint` applies to choices, `setup_text_hint` to text entry, and `setup_waiting_hint` while waiting. `setup_masked_help` explains hidden input. |
| Clipboard | `setup_copy_hint` describes the copy key. `setup_link_copied` and `setup_clipboard_unavailable` report the result. |
| Endpoint | `model_identifier`, `base_url`, and `context_window` label the model, endpoint, and context fields. `enable_tools` asks about compatible tools and `enable_function_calling` labels function calling. |
| Credential choices | `credential_source` is the chooser heading. `credential_env_name`, `credential_keyring_name`, and `credential_none_name` name choices. `credential_environment`, `credential_keyring`, and `credential_none` supply their descriptions. |
| Credential entry | `environment_name` labels the environment variable prompt and `api_key` labels masked key entry. |
| Confirmation and test | `confirm_no`, `confirm_yes`, and `confirm_skip` name choices. `send_test`, `test_detail`, and `testing` label the connection test, explanation, and progress. |
| Keyring recovery | `save_key_failed` and `store_unavailable` describe saving failures. `use_env_fallback` labels the alternative credential choice. |
| Accounts | `chatgpt_accounts` is the saved account chooser heading. `use_account`, `reconnect_account`, `connect_another`, and `connect_another_detail` label its actions and new-account explanation. |
| ChatGPT | `authorize_chatgpt`, `load_chatgpt_models`, and `choose_chatgpt_model` label browser sign-in, catalog loading, and model selection. |
| OpenRouter | `authorize_openrouter`, `load_openrouter_models`, and `choose_openrouter_model` label sign-in and catalog steps. `openrouter_auto` labels automatic routing, `openrouter_code` labels manual code entry, and `openrouter_connecting` is connection progress. |
| Google Cloud | `authorize_google`, `google_project`, `google_client`, and `google_quota_help` guide browser sign-in, project, client file, and quota. `load_google_models` and `choose_google_model` label catalog stages. |
| Browser | `browser_manual` presents the URL to open and `browser_wait` describes completing authorization. |
| Model catalog | `model_catalog_loading` and `model_catalog` label loading and selection. `model_manual` and `model_manual_detail` describe manual entry. `model_catalog_unavailable` labels the fallback prompt. |

Use `alsvth config defaults` to see the shipped text for every route and prompt. [Shipped Lua defaults](defaults.md)
