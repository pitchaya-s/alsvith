mod commands;
mod options;
pub(crate) mod questions;
mod sessions;
mod turn;

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use agent_client_protocol::schema::{
    AgentCapabilities, CancelNotification, ClientCapabilities, CloseSessionRequest,
    CloseSessionResponse, Implementation, InitializeRequest, InitializeResponse,
    ListSessionsRequest, LoadSessionRequest, LoadSessionResponse, McpServer, NewSessionRequest,
    NewSessionResponse, PromptCapabilities, PromptRequest, ProtocolVersion, ResumeSessionRequest,
    ResumeSessionResponse, SessionCapabilities, SessionCloseCapabilities, SessionConfigOption,
    SessionId, SessionListCapabilities, SessionResumeCapabilities, SetSessionConfigOptionRequest,
};
use agent_client_protocol::{
    Agent, Client, ConnectionTo, Error, ErrorCode, Lines, Result as AcpResult,
};
use alsvith_local::{
    config::LoadedConfig,
    engine::{Engine, Options, WorkspaceSelection},
    store::Store,
};
use anyhow::Result;
use futures_util::{SinkExt, StreamExt, stream};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use tokio_util::{
    codec::{FramedRead, FramedWrite, LinesCodec},
    sync::CancellationToken,
    task::TaskTracker,
};
use uuid::Uuid;

use super::text::safe_text;
type Connection = ConnectionTo<Client>;

const MAX_SESSIONS: usize = 32;
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
const MAX_PENDING_INTERACTIONS: usize = 128;

pub(crate) async fn serve(config: PathBuf, data: PathBuf, options: Options) -> Result<()> {
    let state = Arc::new(State {
        config: Arc::new(LoadedConfig::load(config)?),
        store: Store::open(&data)?,
        options,
        client_forms: OnceLock::new(),
        sessions: Mutex::default(),
        shutdown: CancellationToken::new(),
        interactions: Arc::new(Semaphore::new(MAX_PENDING_INTERACTIONS)),
        tasks: TaskTracker::new(),
    });
    let input = FramedRead::new(
        tokio::io::stdin(),
        LinesCodec::new_with_max_length(MAX_LINE_BYTES),
    );
    // Stop the engine before the protocol driver fails unanswered client requests.
    let incoming = stream::unfold(
        (input, state.shutdown.clone()),
        |(mut input, stop)| async move {
            let line = input.next().await;
            if !matches!(line, Some(Ok(_))) {
                stop.cancel();
            }
            line.map(|line| (line.map_err(io::Error::other), (input, stop)))
        },
    );
    let output_stop = state.shutdown.clone();
    let outgoing = SinkExt::<String>::sink_map_err(
        FramedWrite::new(tokio::io::stdout(), LinesCodec::new()),
        move |error| {
            output_stop.cancel();
            io::Error::other(error)
        },
    );
    let disconnected = state.shutdown.clone();
    let result = Agent
        .builder()
        .name("alsvith")
        .on_receive_request(
            {
                let state = state.clone();
                async move |request: InitializeRequest, responder, _| {
                    responder.respond_with_result(state.initialize(request.client_capabilities))
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let state = state.clone();
                async move |request: ListSessionsRequest, responder, _| {
                    if let Err(error) = state.require_initialized() {
                        return responder.respond_with_error(error);
                    }
                    let state = state.clone();
                    state.tasks.clone().spawn(async move {
                        let _ = responder.respond_with_result(state.list_sessions(request).await);
                    });
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let state = state.clone();
                async move |request: NewSessionRequest, responder, connection: Connection| {
                    let id = Uuid::new_v4();
                    if let Err(error) = state.reserve(id) {
                        return responder.respond_with_error(error);
                    }
                    let state = state.clone();
                    state.tasks.clone().spawn(async move {
                        let loaded = state
                            .open(
                                &request.cwd,
                                &request.additional_directories,
                                request.mcp_servers,
                                None,
                            )
                            .await;
                        state.finish_open(id, loaded, &connection, |opened| {
                            responder.respond_with_result(opened.map(|options| {
                                NewSessionResponse::new(id.to_string()).config_options(options)
                            }))
                        });
                    });
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let state = state.clone();
                async move |request: LoadSessionRequest, responder, connection: Connection| {
                    let id = match state.reserve_existing(&request.session_id) {
                        Ok(id) => id,
                        Err(error) => return responder.respond_with_error(error),
                    };
                    let state = state.clone();
                    state.tasks.clone().spawn(async move {
                        let loaded = state.load(request, id, connection.clone()).await;
                        state.finish_open(id, loaded, &connection, |opened| {
                            responder.respond_with_result(
                                opened.map(|options| {
                                    LoadSessionResponse::new().config_options(options)
                                }),
                            )
                        });
                    });
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let state = state.clone();
                async move |request: ResumeSessionRequest, responder, connection: Connection| {
                    let id = match state.reserve_existing(&request.session_id) {
                        Ok(id) => id,
                        Err(error) => return responder.respond_with_error(error),
                    };
                    let state = state.clone();
                    state.tasks.clone().spawn(async move {
                        let loaded = state
                            .open(
                                &request.cwd,
                                &request.additional_directories,
                                request.mcp_servers,
                                Some(id),
                            )
                            .await;
                        state.finish_open(id, loaded, &connection, |opened| {
                            responder.respond_with_result(opened.map(|options| {
                                ResumeSessionResponse::new().config_options(options)
                            }))
                        });
                    });
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let state = state.clone();
                async move |request: SetSessionConfigOptionRequest, responder, _| {
                    let state = state.clone();
                    state.tasks.clone().spawn(async move {
                        let _ =
                            responder.respond_with_result(state.set_config_option(request).await);
                    });
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let state = state.clone();
                async move |request: PromptRequest, responder, connection: Connection| {
                    let (id, run) = match state.start_prompt(&request.session_id) {
                        Ok(prompt) => prompt,
                        Err(error) => return responder.respond_with_error(error),
                    };
                    let interactions = state.interactions.clone();
                    let forms = state.client_forms.get().copied().unwrap_or_default();
                    state.tasks.spawn(async move {
                        let result = turn::prompt(
                            &run.session,
                            id,
                            request.prompt,
                            connection,
                            run.cancel.clone(),
                            interactions,
                            forms,
                        )
                        .await;
                        run.finish(|| {
                            let _ = responder.respond_with_result(result);
                        });
                    });
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            {
                let state = state.clone();
                async move |notification: CancelNotification, _| {
                    if let Ok(session) =
                        session_id(&notification.session_id).and_then(|id| state.session(id))
                        && let Some(running) = session.active.lock().unwrap().as_ref()
                    {
                        running.cancel.cancel();
                    }
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            {
                let state = state.clone();
                async move |request: CloseSessionRequest, responder, _| {
                    let (id, session) = match session_id(&request.session_id)
                        .and_then(|id| state.take_session(id).map(|session| (id, session)))
                    {
                        Ok(target) => target,
                        Err(error) => return responder.respond_with_error(error),
                    };
                    let state = state.clone();
                    state.tasks.clone().spawn(async move {
                        let active = session.active.lock().unwrap().clone();
                        if let Some(active) = active {
                            active.cancel.cancel();
                            active.done.cancelled().await;
                        }
                        let _engine = session.engine.lock().await;
                        state.sessions.lock().unwrap().remove(&id);
                        let _ = responder.respond(CloseSessionResponse::new());
                    });
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(Lines::new(outgoing, incoming), async move |_| {
            disconnected.cancelled().await;
            Ok(())
        })
        .await;
    state.shutdown.cancel();
    state.tasks.close();
    state.tasks.wait().await;
    Ok(result?)
}

struct State {
    config: Arc<LoadedConfig>,
    store: Store,
    options: Options,
    client_forms: OnceLock<bool>,
    // An empty entry reserves an ID while its session opens or closes.
    sessions: Mutex<BTreeMap<Uuid, Option<Arc<Session>>>>,
    shutdown: CancellationToken,
    interactions: Arc<Semaphore>,
    tasks: TaskTracker,
}

impl State {
    fn initialize(&self, capabilities: ClientCapabilities) -> AcpResult<InitializeResponse> {
        let forms = capabilities
            .elicitation
            .is_some_and(|modes| modes.form.is_some());
        if self.client_forms.set(forms).is_err() {
            return Err(Error::new(
                ErrorCode::InvalidRequest.into(),
                "ACP is already initialized",
            ));
        }
        Ok(InitializeResponse::new(ProtocolVersion::V1)
            .agent_info(
                Implementation::new("alsvith", env!("CARGO_PKG_VERSION"))
                    .title("Alsvith".to_owned()),
            )
            .agent_capabilities(
                AgentCapabilities::new()
                    .load_session(true)
                    .prompt_capabilities(
                        PromptCapabilities::new().image(true).embedded_context(true),
                    )
                    .session_capabilities(
                        SessionCapabilities::new()
                            .close(SessionCloseCapabilities::new())
                            .list(SessionListCapabilities::new())
                            .resume(SessionResumeCapabilities::new()),
                    ),
            ))
    }

    fn require_initialized(&self) -> AcpResult<()> {
        if self.client_forms.get().is_none() {
            return Err(Error::new(
                ErrorCode::InvalidRequest.into(),
                "initialize ACP before accessing sessions",
            ));
        }
        Ok(())
    }

    fn reserve(&self, id: Uuid) -> AcpResult<()> {
        self.require_initialized()?;
        let mut sessions = self.sessions.lock().unwrap();
        if sessions.contains_key(&id) {
            return Err(invalid("this session is already open or busy"));
        }
        if sessions.len() >= MAX_SESSIONS {
            return Err(invalid("close an editor session before opening another"));
        }
        sessions.insert(id, None);
        Ok(())
    }

    fn reserve_existing(&self, id: &SessionId) -> AcpResult<Uuid> {
        let id = session_id(id)?;
        self.reserve(id)?;
        Ok(id)
    }

    async fn open(
        &self,
        cwd: &Path,
        additional_directories: &[PathBuf],
        mcp: Vec<McpServer>,
        resume: Option<Uuid>,
    ) -> AcpResult<Engine> {
        if !additional_directories.is_empty() {
            return Err(invalid(
                "Alsvith supports one workspace directory per editor session",
            ));
        }
        let cwd = self
            .workspace_directory(Some(cwd))
            .await?
            .ok_or_else(|| invalid("select a directory for the editor session"))?;
        let mut options = self.options.clone();
        options.workspace = WorkspaceSelection::Directory(cwd.clone());
        let load = async {
            let engine = if let Some(id) = resume {
                let workspace = cwd
                    .into_os_string()
                    .into_string()
                    .map_err(|_| invalid("session cwd must be UTF-8"))?;
                if !self
                    .store
                    .editor_session_at(id, workspace)
                    .await
                    .map_err(operation)?
                {
                    return Err(invalid(
                        "select a saved conversation in its original editor workspace",
                    ));
                }
                Engine::load_for_resume(self.config.clone(), self.store.clone(), &options, None, id)
                    .await
            } else {
                Engine::load(self.config.clone(), self.store.clone(), &options, None).await
            }
            .map_err(operation)?;
            check_mcp(&engine, mcp)?;
            Ok(engine)
        };
        tokio::select! {
            _ = self.shutdown.cancelled() => Err(Error::new(-32800, "Request cancelled")),
            result = load => result,
        }
    }

    async fn load(
        &self,
        request: LoadSessionRequest,
        id: Uuid,
        connection: Connection,
    ) -> AcpResult<Engine> {
        let engine = self
            .open(
                &request.cwd,
                &request.additional_directories,
                request.mcp_servers,
                Some(id),
            )
            .await?;
        turn::replay(&engine, id, connection, self.shutdown.clone()).await?;
        Ok(engine)
    }

    fn finish_open(
        &self,
        id: Uuid,
        result: AcpResult<Engine>,
        connection: &Connection,
        respond: impl FnOnce(AcpResult<Option<Vec<SessionConfigOption>>>) -> AcpResult<()>,
    ) {
        let mut sessions = self.sessions.lock().unwrap();
        match result {
            Ok(engine) => {
                let options = options::available(&engine).map(|option| vec![option]);
                let commands = commands::notification(&engine, id);
                let session = Arc::new(Session {
                    engine: AsyncMutex::new(engine),
                    active: Mutex::default(),
                });
                sessions.insert(id, Some(session));
                if respond(Ok(options)).is_ok() {
                    let _ = connection.send_notification(commands);
                }
            }
            Err(error) => {
                sessions.remove(&id);
                let _ = respond(Err(error));
            }
        }
    }

    fn session(&self, id: Uuid) -> AcpResult<Arc<Session>> {
        self.sessions
            .lock()
            .unwrap()
            .get(&id)
            .and_then(Clone::clone)
            .ok_or_else(|| invalid("open the session before using it"))
    }

    fn take_session(&self, id: Uuid) -> AcpResult<Arc<Session>> {
        self.sessions
            .lock()
            .unwrap()
            .get_mut(&id)
            .and_then(Option::take)
            .ok_or_else(|| invalid("no open session with this ID"))
    }

    fn start_prompt(&self, id: &SessionId) -> AcpResult<(Uuid, ActiveTurn)> {
        let id = session_id(id)?;
        let sessions = self.sessions.lock().unwrap();
        let session = sessions
            .get(&id)
            .and_then(Clone::clone)
            .ok_or_else(|| invalid("open the session before using it"))?;
        let activity = Activity {
            cancel: self.shutdown.child_token(),
            done: CancellationToken::new(),
        };
        let mut active = session.active.lock().unwrap();
        if active.is_some() {
            return Err(invalid("the session already has an active prompt"));
        }
        *active = Some(activity.clone());
        drop(active);
        Ok((
            id,
            ActiveTurn {
                session,
                cancel: activity.cancel,
                done: activity.done,
            },
        ))
    }
}

struct Session {
    // Settings changes and prompt admission share this lock. Model generation uses a snapshot.
    engine: AsyncMutex<Engine>,
    active: Mutex<Option<Activity>>,
}

#[derive(Clone)]
struct Activity {
    cancel: CancellationToken,
    done: CancellationToken,
}

struct ActiveTurn {
    session: Arc<Session>,
    cancel: CancellationToken,
    done: CancellationToken,
}

impl ActiveTurn {
    fn finish(self, respond: impl FnOnce()) {
        let mut active = self.session.active.lock().unwrap();
        respond();
        active.take();
        self.done.cancel();
    }
}

impl Drop for ActiveTurn {
    fn drop(&mut self) {
        if !self.done.is_cancelled() {
            *self.session.active.lock().unwrap() = None;
            self.done.cancel();
        }
    }
}

fn session_id(id: &SessionId) -> AcpResult<Uuid> {
    Uuid::parse_str(&id.0).map_err(|_| invalid("invalid Alsvith session ID"))
}

fn check_mcp(engine: &Engine, servers: Vec<McpServer>) -> AcpResult<()> {
    if servers.len() > 8 {
        return Err(invalid("attach at most eight MCP servers"));
    }
    for server in servers {
        let McpServer::Stdio(server) = server else {
            return Err(invalid(
                "configure HTTP MCP servers in Alsvith's Lua configuration",
            ));
        };
        let mut command = vec![
            server
                .command
                .into_os_string()
                .into_string()
                .map_err(|_| invalid("MCP executable must be UTF-8"))?,
        ];
        command.extend(server.args);
        let mut environment = BTreeMap::new();
        for entry in server.env {
            if environment.insert(entry.name, entry.value).is_some() {
                return Err(invalid("duplicate MCP environment variable"));
            }
        }
        if !engine.configured_stdio(&server.name, &command, &environment) {
            return Err(invalid(format!(
                "MCP server {:?} must match an enabled Alsvith configuration",
                server.name
            )));
        }
    }
    Ok(())
}

fn invalid(message: impl ToString) -> Error {
    Error::new(
        ErrorCode::InvalidParams.into(),
        safe_text(&message.to_string()),
    )
}

fn operation(error: anyhow::Error) -> Error {
    Error::new(
        ErrorCode::InternalError.into(),
        safe_text(&format!("{error:#}")),
    )
}
