use std::{
    fs::{self, Permissions},
    io,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};

use alsvith_protocol::{Command, FRAME_TIMEOUT, MAX_COMMAND_BYTES, MAX_REPLY_BYTES, Reply};
use anyhow::{Context, Result, bail, ensure};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::Semaphore,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use crate::service::{ControlResponse, ControlService};

pub(super) async fn bind(path: PathBuf) -> Result<(UnixListener, SocketPath)> {
    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            ensure!(
                metadata.file_type().is_socket()
                    && metadata.uid() == rustix::process::geteuid().as_raw(),
                "control path is not an owned Unix socket"
            );
            match timeout(FRAME_TIMEOUT, UnixStream::connect(&path)).await? {
                Ok(_) => bail!("the control socket is already accepting connections"),
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    let current = fs::symlink_metadata(&path)?;
                    ensure!(
                        current.file_type().is_socket()
                            && current.dev() == metadata.dev()
                            && current.ino() == metadata.ino(),
                        "the control socket changed during startup"
                    );
                    fs::remove_file(&path)?
                }
                Err(error) => return Err(error).context("check the existing control socket"),
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("inspect the control socket path"),
    }
    let listener = UnixListener::bind(&path).with_context(|| format!("bind {}", path.display()))?;
    let metadata = fs::symlink_metadata(&path)?;
    let owned = SocketPath {
        path,
        device: metadata.dev(),
        inode: metadata.ino(),
    };
    fs::set_permissions(owned.path(), Permissions::from_mode(0o600))?;
    Ok((listener, owned))
}

pub(super) struct SocketPath {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl SocketPath {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SocketPath {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path).is_ok_and(|metadata| {
            metadata.file_type().is_socket()
                && metadata.dev() == self.device
                && metadata.ino() == self.inode
        }) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(super) fn same_user(stream: &UnixStream) -> bool {
    stream
        .peer_cred()
        .is_ok_and(|peer| peer.uid() == rustix::process::geteuid().as_raw())
}

pub(super) async fn serve(
    stream: UnixStream,
    service: Arc<ControlService>,
    subscriptions: Arc<Semaphore>,
    shutdown: CancellationToken,
) -> Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let mut bytes = Vec::new();
    let command = async {
        (&mut reader)
            .take((MAX_COMMAND_BYTES + 1) as u64)
            .read_until(b'\n', &mut bytes)
            .await?;
        ensure!(
            bytes.len() <= MAX_COMMAND_BYTES && bytes.last() == Some(&b'\n'),
            "expected one bounded JSON command followed by a newline"
        );
        serde_json::from_slice::<Command>(&bytes).context("invalid control command")
    };
    let command = tokio::select! {
        _ = shutdown.cancelled() => return Ok(()),
        result = timeout(FRAME_TIMEOUT, command) => result.context("timed out reading a control command")?,
    };
    let result = match command {
        Ok(command) => tokio::select! {
            biased;
            _ = shutdown.cancelled() => return Ok(()),
            _ = reader.read_u8() => return Ok(()),
            result = dispatch(&service, &subscriptions, command, &mut writer) => result,
        },
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        send(
            &mut writer,
            &Reply::Error {
                message: error.to_string(),
            },
        )
        .await?;
    }
    Ok(())
}

async fn dispatch(
    service: &ControlService,
    subscriptions: &Semaphore,
    command: Command,
    output: &mut (impl AsyncWrite + Unpin),
) -> Result<()> {
    let _subscription = if matches!(command, Command::Watch { .. }) {
        Some(
            subscriptions
                .try_acquire()
                .context("too many active session observers")?,
        )
    } else {
        None
    };
    match service.handle(command).await? {
        ControlResponse::Reply(reply) => send(output, &reply).await,
        ControlResponse::Events(mut events) => {
            while let Some(event) = events.next().await? {
                send(output, &Reply::Event(event)).await?;
            }
            send(output, &Reply::End).await
        }
    }
}

async fn send(output: &mut (impl AsyncWrite + Unpin), reply: &Reply) -> Result<()> {
    let mut frame = serde_json::to_vec(reply)?;
    frame.push(b'\n');
    ensure!(
        frame.len() <= MAX_REPLY_BYTES,
        "control reply exceeds its size limit"
    );
    timeout(FRAME_TIMEOUT, output.write_all(&frame)).await??;
    Ok(())
}
