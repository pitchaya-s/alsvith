//! Account adapters. Each adapter binds credentials to its own provider audience.

pub mod google;
pub(crate) mod inference;
mod local;
mod loopback;
pub mod openai;
pub mod openrouter;
