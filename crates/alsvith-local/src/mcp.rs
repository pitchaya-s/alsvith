//! MCP tool client for user-configured, trusted HTTP and stdio servers.
//!
//! A server's descriptions, results, and read-only hints are self-reported.
//! Every call has the Integration effect, including calls labeled read-only.
//! The host is trusted with the approved arguments and controls remote effects.
//!
//! Supports request-scoped JSON and SSE over Streamable HTTP in the 2026-07-28
//! revision and initialization-based Streamable HTTP and stdio through
//! 2025-11-25, with live tool catalogs when the server advertises changes.
//! Servers that declare prompts offer them as slash commands, which send the prompt's text
//! as a turn, and servers that declare resources offer them as `@` mentions, which add the
//! resource's text to the draft. The client advertises no client capabilities.

mod action;
mod catalog;
mod config;
mod headers;
mod http;
mod notifications;
mod prompts;
mod protocol;
mod registry;
mod resources;
mod rpc;
mod selection;
mod stdio;
mod watch;

pub use config::{ServerConfig, TransportKind, validate_config};
pub(crate) use config::{valid_tool_name, validate_server_id};
pub use prompts::{
    MAX_PROMPT_BYTES, McpPrompt, PromptArgument, PromptCommand, parse_arguments, usage,
};
pub(crate) use registry::scoped_parts;
pub use registry::{RemoteServer, scoped_name};
pub use resources::{MAX_RESOURCE_BYTES, McpResource, ResourceMention};
pub use selection::ServerSelection;

#[cfg(test)]
mod tests;
