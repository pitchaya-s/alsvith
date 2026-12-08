use std::{
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::Path,
};

use alsvith_protocol::{Command, FRAME_TIMEOUT, MAX_COMMAND_BYTES, MAX_REPLY_BYTES, Reply};
use anyhow::{Context, Result, bail, ensure};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::timeout,
};

pub(in crate::cli) async fn one_reply(path: &Path, command: Command) -> Result<Reply> {
    let mut stream = send(path, command).await?;
    timeout(FRAME_TIMEOUT, receive(&mut stream))
        .await
        .context("waiting for the supervisor's reply")?
}

pub(super) async fn send(path: &Path, command: Command) -> Result<BufReader<UnixStream>> {
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("inspect {}", path.display()))?;
    let user = rustix::process::geteuid().as_raw();
    ensure!(
        metadata.file_type().is_socket()
            && metadata.uid() == user
            && metadata.permissions().mode() & 0o077 == 0,
        "expected a private Unix socket owned by the current user"
    );
    let mut stream = timeout(FRAME_TIMEOUT, UnixStream::connect(path))
        .await?
        .with_context(|| format!("connect to {}", path.display()))?;
    ensure!(
        stream.peer_cred()?.uid() == user,
        "supervisor socket belongs to a different user"
    );
    let mut frame = serde_json::to_vec(&command)?;
    frame.push(b'\n');
    ensure!(
        frame.len() <= MAX_COMMAND_BYTES,
        "control command exceeds its size limit"
    );
    timeout(FRAME_TIMEOUT, stream.write_all(&frame)).await??;
    Ok(BufReader::new(stream))
}

pub(super) async fn receive(stream: &mut BufReader<UnixStream>) -> Result<Reply> {
    let mut frame = Vec::new();
    stream
        .take((MAX_REPLY_BYTES + 1) as u64)
        .read_until(b'\n', &mut frame)
        .await?;
    ensure!(
        frame.len() <= MAX_REPLY_BYTES && frame.last() == Some(&b'\n'),
        "the supervisor closed an incomplete reply or exceeded its size limit"
    );
    let message = serde_json::from_slice(&frame).context("decode supervisor reply")?;
    match message {
        Reply::Error { message } => bail!("{message}"),
        reply => Ok(reply),
    }
}
