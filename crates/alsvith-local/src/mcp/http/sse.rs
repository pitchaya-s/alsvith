use std::time::Duration;

use anyhow::{Result, ensure};

use super::MAX_RESPONSE_BYTES;

#[derive(Default)]
pub(in crate::mcp) struct EventStream {
    line: Vec<u8>,
    data: Vec<u8>,
    event: Vec<u8>,
    retry: Option<Duration>,
    saw_line: bool,
    after_cr: bool,
}

impl EventStream {
    pub(in crate::mcp) fn push<T>(
        &mut self,
        bytes: &[u8],
        mut receive: impl FnMut(&[u8]) -> Result<Option<T>>,
    ) -> Result<Option<T>> {
        for &byte in bytes {
            if std::mem::take(&mut self.after_cr) && byte == b'\n' {
                continue;
            }
            if byte == b'\r' || byte == b'\n' {
                self.after_cr = byte == b'\r';
                let result = self.finish_line(&mut receive)?;
                self.line.clear();
                if result.is_some() {
                    return Ok(result);
                }
            } else {
                ensure!(
                    self.line.len() < MAX_RESPONSE_BYTES,
                    "MCP SSE line exceeds byte limit"
                );
                self.line.push(byte);
            }
        }
        Ok(None)
    }

    pub(in crate::mcp) fn retry(&self) -> Option<Duration> {
        self.retry
    }

    fn finish_line<T>(
        &mut self,
        receive: &mut impl FnMut(&[u8]) -> Result<Option<T>>,
    ) -> Result<Option<T>> {
        let mut line = self.line.as_slice();
        if !std::mem::replace(&mut self.saw_line, true) {
            line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
        }
        if line.is_empty() {
            // Priming events and keep-alives carry no JSON-RPC message.
            let result = match self.data.strip_suffix(b"\n") {
                Some(data)
                    if !data.is_empty() && (self.event.is_empty() || self.event == b"message") =>
                {
                    receive(data)
                }
                _ => Ok(None),
            };
            self.data.clear();
            self.event.clear();
            return result;
        }
        let (field, value) = match line.iter().position(|byte| *byte == b':') {
            Some(at) => (&line[..at], &line[at + 1..]),
            None => (line, &[][..]),
        };
        let value = value.strip_prefix(b" ").unwrap_or(value);
        match field {
            b"data" => {
                ensure!(
                    self.data.len() + value.len() < MAX_RESPONSE_BYTES,
                    "MCP SSE event exceeds byte limit"
                );
                self.data.extend_from_slice(value);
                self.data.push(b'\n');
            }
            b"event" => {
                self.event.clear();
                self.event.extend_from_slice(value);
            }
            b"retry" if !value.is_empty() && value.iter().all(u8::is_ascii_digit) => {
                if let Some(milliseconds) = std::str::from_utf8(value)
                    .ok()
                    .and_then(|value| value.parse().ok())
                {
                    self.retry = Some(Duration::from_millis(milliseconds));
                }
            }
            _ => {}
        }
        Ok(None)
    }
}
