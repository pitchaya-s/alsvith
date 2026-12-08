mod transport;

use std::{path::Path, sync::Arc};

use anyhow::Result;
use tokio::{net::UnixListener, sync::Semaphore, task::JoinSet};
use tokio_util::sync::CancellationToken;

use crate::{engine::Engine, service::ControlService};

use transport::SocketPath;

const MAX_CONNECTIONS: usize = 16;
const MAX_SUBSCRIPTIONS: usize = 12;

pub struct ControlSocket {
    listener: UnixListener,
    path: SocketPath,
}

impl ControlSocket {
    pub async fn bind(directory: &Path) -> Result<Self> {
        crate::store::private_directory(directory)?;
        let (listener, path) = transport::bind(directory.join("control.sock")).await?;
        Ok(Self { listener, path })
    }

    pub fn path(&self) -> &Path {
        self.path.path()
    }

    pub async fn run(self, engine: Arc<Engine>, shutdown: CancellationToken) -> Result<()> {
        let service = Arc::new(ControlService::new(engine));
        let subscriptions = Arc::new(Semaphore::new(MAX_SUBSCRIPTIONS));
        let mut clients = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                _ = clients.join_next(), if !clients.is_empty() => {}
                accepted = self.listener.accept(), if clients.len() < MAX_CONNECTIONS => {
                    let (stream, _) = accepted?;
                    if !transport::same_user(&stream) {
                        continue;
                    }
                    let (service, subscriptions, shutdown) =
                        (service.clone(), subscriptions.clone(), shutdown.clone());
                    clients.spawn(async move {
                        transport::serve(stream, service, subscriptions, shutdown).await
                    });
                }
            }
        }
        while clients.join_next().await.is_some() {}
        Ok(())
    }
}
