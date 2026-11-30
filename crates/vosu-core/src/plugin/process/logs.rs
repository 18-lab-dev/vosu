//! Bounded per-plugin ring buffer for captured `vosu plugin-host` stdout/stderr
//! output and lightweight drain threads.
//!
//! Each plugin id owns one [`ProcessLogBuffer`] capped at [`MAX_LINES`] lines
//! and [`MAX_TOTAL_BYTES`] bytes total, with per-line reads bounded by
//! [`MAX_LINE_BYTES`] so a noisy or non-newline-emitting child can never cause
//! unbounded memory growth in core.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::logging::Logger;

/// Maximum buffered lines retained per plugin id.
pub const MAX_LINES: usize = 500;
/// Maximum total UTF-8 bytes retained across all buffered lines per plugin id.
pub const MAX_TOTAL_BYTES: usize = 256 * 1024;
/// Maximum raw bytes accumulated into one line before splitting.
pub const MAX_LINE_BYTES: usize = 4 * 1024;
/// Maximum non-empty stderr lines included in a [`StartupFailure`] snippet.
const STARTUP_SNIPPET_LINES: usize = 3;
/// Maximum characters included in a [`StartupFailure`] stderr snippet.
const STARTUP_SNIPPET_MAX_CHARS: usize = 400;

/// Which standard stream a captured line arrived on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogStream {
    Stdout,
    Stderr,
}

impl LogStream {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}

struct LogEntry {
    seq: u64,
    stream: LogStream,
    line: String,
}

#[derive(Default)]
struct BufferInner {
    entries: VecDeque<LogEntry>,
    total_bytes: usize,
    next_seq: u64,
}

/// Bounded ring buffer of captured stdout/stderr lines for one plugin id.
#[derive(Default)]
pub struct ProcessLogBuffer {
    inner: Mutex<BufferInner>,
}

impl ProcessLogBuffer {
    /// Current monotonic sequence counter; pass to [`Self::stderr_tail_since`]
    /// to read only lines captured after a launch began.
    pub fn seq(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .next_seq
    }

    /// Appends one sanitized, bounded line to the ring buffer, evicting oldest
    /// entries to stay within [`MAX_LINES`] and [`MAX_TOTAL_BYTES`].
    pub fn push(&self, stream: LogStream, raw: &str) {
        let line = sanitize_line(raw);
        let entry_bytes = line.len();
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        while inner.entries.len() >= MAX_LINES
            || (inner.total_bytes + entry_bytes > MAX_TOTAL_BYTES && !inner.entries.is_empty())
        {
            if let Some(evicted) = inner.entries.pop_front() {
                inner.total_bytes = inner.total_bytes.saturating_sub(evicted.line.len());
            }
        }
        inner.next_seq = inner.next_seq.saturating_add(1);
        let seq = inner.next_seq;
        inner.total_bytes += entry_bytes;
        inner.entries.push_back(LogEntry { seq, stream, line });
    }

    /// Snapshot of all retained lines, tagged with their stream.
    pub fn lines(&self) -> Vec<String> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner
            .entries
            .iter()
            .map(|entry| format!("[{}] {}", entry.stream.as_str(), entry.line))
            .collect()
    }

    /// Returns a sanitized tail snippet of up to 3 recent non-empty stderr
    /// lines (at most 400 characters) captured strictly after `since_seq`.
    pub fn stderr_tail_since(&self, since_seq: u64) -> Option<String> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut tail: Vec<&str> = inner
            .entries
            .iter()
            .rev()
            .take_while(|entry| entry.seq > since_seq)
            .filter(|entry| entry.stream == LogStream::Stderr)
            .map(|entry| entry.line.trim())
            .filter(|line| !line.is_empty())
            .take(STARTUP_SNIPPET_LINES)
            .collect();
        if tail.is_empty() {
            return None;
        }
        tail.reverse();
        let joined = tail.join(" | ");
        Some(truncate_chars(&joined, STARTUP_SNIPPET_MAX_CHARS))
    }
}

/// Per-plugin registry of [`ProcessLogBuffer`]s owned by [`crate::plugin::PluginHost`].
#[derive(Default)]
pub struct ProcessLogStore {
    buffers: Mutex<HashMap<String, Arc<ProcessLogBuffer>>>,
}

impl ProcessLogStore {
    pub fn buffer_for(&self, plugin_id: &str) -> Arc<ProcessLogBuffer> {
        let mut buffers = self.buffers.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(
            buffers
                .entry(plugin_id.to_owned())
                .or_insert_with(|| Arc::new(ProcessLogBuffer::default())),
        )
    }

    pub fn lines_for(&self, plugin_id: &str) -> Vec<String> {
        let buffer = {
            let buffers = self.buffers.lock().unwrap_or_else(PoisonError::into_inner);
            buffers.get(plugin_id).cloned()
        };
        buffer.map_or_else(Vec::new, |buffer| buffer.lines())
    }
}

/// Completion signal for a detached stdio drain thread.
///
/// Drain threads are intentionally detached (never joined unconditionally) so
/// a subprocess that inherited fd 1/2 and outlives `vosu plugin-host` can
/// never deadlock plugin teardown. Callers that want to capture a startup
/// failure's stderr tail wait at most a short bounded timeout via
/// [`Self::wait_timeout`].
#[derive(Clone, Default)]
pub(crate) struct DrainCompletion {
    state: Arc<(Mutex<bool>, Condvar)>,
}

impl DrainCompletion {
    fn mark_done(&self) {
        let (lock, condvar) = &*self.state;
        let mut done = lock.lock().unwrap_or_else(PoisonError::into_inner);
        *done = true;
        condvar.notify_all();
    }

    /// Waits at most `timeout` for the drain thread to observe EOF and flush
    /// all buffered lines. Returns `true` if the drain finished before the
    /// deadline.
    pub(crate) fn wait_timeout(&self, timeout: Duration) -> bool {
        let (lock, condvar) = &*self.state;
        let deadline = Instant::now() + timeout;
        let mut done = lock.lock().unwrap_or_else(PoisonError::into_inner);
        while !*done {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (guard, result) = condvar
                .wait_timeout(done, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            done = guard;
            if result.timed_out() {
                return *done;
            }
        }
        true
    }
}

struct FinishOnDrop(DrainCompletion);

impl Drop for FinishOnDrop {
    fn drop(&mut self) {
        self.0.mark_done();
    }
}

/// Spawns one detached lightweight reader thread that drains `pipe`
/// line-by-line into `buffer` and forwards each line to the daemon logger
/// tagged with `plugin_id`.
pub(crate) fn spawn_stdio_drain(
    plugin_id: String,
    stream: LogStream,
    pipe: std::fs::File,
    buffer: Arc<ProcessLogBuffer>,
    logger: Option<Logger>,
) -> io::Result<DrainCompletion> {
    let completion = DrainCompletion::default();
    let thread_completion = completion.clone();
    let thread_name = format!("vosu-plugin-{}", stream.as_str());
    let _detached = std::thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            let _finish = FinishOnDrop(thread_completion);
            drain_reader(pipe, |line| {
                buffer.push(stream, &line);
                forward_line(&plugin_id, stream, &line, logger.as_ref());
            });
        })?;
    Ok(completion)
}

fn forward_line(plugin_id: &str, stream: LogStream, line: &str, logger: Option<&Logger>) {
    let sanitized = sanitize_line(line);
    if sanitized.trim().is_empty() {
        return;
    }
    if let Some(logger) = logger {
        let message = format!("[plugin:{plugin_id}:{}] {sanitized}", stream.as_str());
        match stream {
            LogStream::Stdout => logger.info(message),
            LogStream::Stderr => logger.warn(message),
        }
    } else {
        match stream {
            LogStream::Stdout => {
                tracing::info!(plugin = %plugin_id, stream = "stdout", "{sanitized}");
            }
            LogStream::Stderr => {
                tracing::warn!(plugin = %plugin_id, stream = "stderr", "{sanitized}");
            }
        }
    }
}

/// Reads `reader` in bounded 4 KiB chunks, splitting cleanly on `\n` and
/// flushing any line that reaches [`MAX_LINE_BYTES`] without a newline.
fn drain_reader(mut reader: impl io::Read, mut on_line: impl FnMut(String)) {
    let mut chunk = [0_u8; 4096];
    let mut pending = Vec::with_capacity(256);
    loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let mut slice = &chunk[..read];
        while !slice.is_empty() {
            if let Some(newline) = slice.iter().position(|&b| b == b'\n') {
                let take = newline.min(MAX_LINE_BYTES.saturating_sub(pending.len()));
                pending.extend_from_slice(&slice[..take]);
                emit_pending(&mut pending, &mut on_line);
                slice = &slice[newline + 1..];
            } else {
                let room = MAX_LINE_BYTES.saturating_sub(pending.len());
                if slice.len() >= room {
                    pending.extend_from_slice(&slice[..room]);
                    emit_pending(&mut pending, &mut on_line);
                    slice = &slice[room..];
                } else {
                    pending.extend_from_slice(slice);
                    break;
                }
            }
        }
    }
    if !pending.is_empty() {
        emit_pending(&mut pending, &mut on_line);
    }
}

fn emit_pending(pending: &mut Vec<u8>, on_line: &mut impl FnMut(String)) {
    if pending.last() == Some(&b'\r') {
        pending.pop();
    }
    let line = String::from_utf8_lossy(pending).into_owned();
    pending.clear();
    on_line(line);
}

fn sanitize_line(raw: &str) -> String {
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    let mut out = String::with_capacity(trimmed.len().min(MAX_LINE_BYTES));
    for ch in trimmed.chars() {
        let mapped = if ch == '\t' {
            ' '
        } else if ch.is_control() {
            continue;
        } else {
            ch
        };
        if out.len() + mapped.len_utf8() > MAX_LINE_BYTES {
            break;
        }
        out.push(mapped);
    }
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = text.chars().take(keep).collect();
    out.push_str("...");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_bounds_lines_and_bytes_and_formats_stderr_snippet() {
        let buffer = ProcessLogBuffer::default();
        let before = buffer.seq();
        for i in 0..(MAX_LINES + 50) {
            buffer.push(LogStream::Stdout, &format!("line-{i}"));
        }
        let lines = buffer.lines();
        assert_eq!(lines.len(), MAX_LINES);
        assert_eq!(lines.first().unwrap(), "[stdout] line-50");
        assert_eq!(
            lines.last().unwrap(),
            &format!("[stdout] line-{}", MAX_LINES + 49)
        );
        assert_eq!(buffer.stderr_tail_since(before), None);

        let mark = buffer.seq();
        buffer.push(LogStream::Stderr, "   ");
        buffer.push(LogStream::Stderr, "dlopen failed: libfoo.so missing\r\n");
        buffer.push(LogStream::Stdout, "stdout noise");
        buffer.push(LogStream::Stderr, "panic: initialization aborted\x07");
        let snippet = buffer.stderr_tail_since(mark).unwrap();
        assert_eq!(
            snippet,
            "dlopen failed: libfoo.so missing | panic: initialization aborted"
        );
    }

    #[test]
    fn drain_reader_splits_lines_handles_lossy_utf8_and_bounds_long_lines() {
        let mut input = Vec::new();
        input.extend_from_slice(b"first\r\nsecond\xFFline\n");
        input.extend(std::iter::repeat_n(b'a', MAX_LINE_BYTES + 10));
        let mut out = Vec::new();
        drain_reader(io::Cursor::new(input), |line| out.push(line));
        assert_eq!(out[0], "first");
        assert_eq!(out[1], "second\u{FFFD}line");
        assert_eq!(out[2].len(), MAX_LINE_BYTES);
        assert_eq!(out[3].len(), 10);
    }
}
