use std::fmt;

use alsvith_core::{Event, EventBody, EventSink};
use uuid::Uuid;

use super::Engine;

#[derive(Clone, PartialEq, Eq)]
pub enum ConnectionNotice {
    ProjectProfile(String),
    McpUnavailable { server: String, summary: String },
}

impl Engine {
    pub(super) fn report_new_mcp_failures(
        &self,
        previous: &Self,
        session: Uuid,
        request: Uuid,
        emit: &EventSink,
    ) {
        for notice in &self.connection_notices {
            if let ConnectionNotice::McpUnavailable { server, summary } = notice
                && !previous.connection_notices.contains(notice)
            {
                emit(Event {
                    session_id: session,
                    run_id: request,
                    sequence: None,
                    body: EventBody::McpUnavailable {
                        server: server.clone(),
                        summary: summary.clone(),
                    },
                });
            }
        }
    }
}

impl fmt::Display for ConnectionNotice {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProjectProfile(profile) => {
                write!(out, "Project suggests profile {profile}")
            }
            Self::McpUnavailable { server, summary } => {
                write!(out, "MCP {server} unavailable · {summary}")
            }
        }
    }
}
