use anyhow::{Context, Result, ensure};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

pub(super) async fn read_callback(socket: &mut TcpStream) -> Result<String> {
    let mut header = Vec::new();
    let mut chunk = [0; 1024];
    loop {
        let read = socket.read(&mut chunk).await?;
        ensure!(read > 0, "OAuth browser disconnected");
        header.extend_from_slice(&chunk[..read]);
        ensure!(header.len() <= 8192, "OAuth callback header too large");
        if header.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    let first = std::str::from_utf8(&header)?
        .lines()
        .next()
        .context("OAuth callback has no request")?;
    let mut parts = first.split_ascii_whitespace();
    ensure!(
        parts.next() == Some("GET"),
        "unsupported OAuth callback method"
    );
    Ok(parts
        .next()
        .context("OAuth callback has no path")?
        .to_owned())
}

pub(super) async fn send_callback(socket: &mut TcpStream, status: u16, message: &str) {
    let response = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{message}",
        if status == 200 { "OK" } else { "Bad Request" },
        message.len()
    );
    let _ = tokio::time::timeout(
        Duration::from_secs(2),
        socket.write_all(response.as_bytes()),
    )
    .await;
}
