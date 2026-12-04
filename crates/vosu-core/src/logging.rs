//! Non-blocking daemon logging and retained log management.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

mod retention;
mod tail;

pub use retention::{CleanupReport, cleanup_logs, rotate_latest};
pub use tail::{logs_dir, print_logs, system_logs_dir};

const RESET: &str = "\x1b[0m";
const GREY: &str = "\x1b[38;2;170;170;170m";
const GREEN_TEXT: &str = "\x1b[38;2;60;200;100m";
const HIGHLIGHT: &str = "\x1b[1m\x1b[37m";
const SEPARATOR: &str = "┃";
const PROGRESS_FILLED: &str = "━";
const PROGRESS_EMPTY: &str = "─";
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// Source-compatible log severity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
    DebugError,
    Debug,
    Time,
}

impl LogLevel {
    fn file_name(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
            Self::DebugError => "derror",
            Self::Debug => "debug",
            Self::Time => "time",
        }
    }

    fn color(self) -> &'static str {
        match self {
            Self::Info => "\x1b[38;2;80;250;123m",
            Self::Warn => "\x1b[38;2;255;184;108m",
            Self::Error => "\x1b[38;2;255;85;85m",
            Self::DebugError => "\x1b[38;2;189;147;249m",
            Self::Debug => "\x1b[38;2;120;120;120m",
            Self::Time => "\x1b[38;2;80;80;80m",
        }
    }

    fn debug_only(self) -> bool {
        matches!(self, Self::Debug | Self::Time | Self::DebugError)
    }
}

/// A replaceable console boundary. Implementations must not retain `text`.
pub trait ConsoleSink: Send + Sync + 'static {
    fn is_tty(&self) -> bool;
    fn write_log(&self, text: &str) -> io::Result<()>;
    fn clear_progress(&self, line_count: usize) -> io::Result<()>;
    fn write_progress(&self, text: &str) -> io::Result<()>;
}

/// The process stdout console.
#[derive(Debug, Default)]
pub struct StdoutConsole;

impl ConsoleSink for StdoutConsole {
    fn is_tty(&self) -> bool {
        std::io::IsTerminal::is_terminal(&std::io::stdout())
    }

    fn write_log(&self, text: &str) -> io::Result<()> {
        let mut stdout = io::stdout().lock();
        stdout.write_all(text.as_bytes())?;
        stdout.flush()
    }

    fn clear_progress(&self, line_count: usize) -> io::Result<()> {
        if line_count == 0 {
            return Ok(());
        }
        let mut stdout = io::stdout().lock();
        write!(stdout, "\x1b[{line_count}A\r\x1b[J")?;
        stdout.flush()
    }

    fn write_progress(&self, text: &str) -> io::Result<()> {
        let mut stdout = io::stdout().lock();
        stdout.write_all(text.as_bytes())?;
        stdout.flush()
    }
}

#[derive(Clone)]
pub struct Logger {
    inner: Arc<Inner>,
}

struct Inner {
    version: Arc<str>,
    started: Instant,
    debug: AtomicBool,
    tx: mpsc::Sender<WriterCommand>,
    dropped: AtomicU64,
    console: Arc<dyn ConsoleSink>,
    progress: Arc<Mutex<ProgressData>>,
    writer: Mutex<Option<JoinHandle<()>>>,
}

struct ProgressData {
    next_token: u64,
    bars: BTreeMap<u64, ProgressState>,
    last_line_count: usize,
    disabled: bool,
}

struct ProgressState {
    title: String,
    progress: f64,
    message: String,
    last_render: Option<Instant>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ProgressToken(u64);

#[derive(Clone, Debug)]
pub struct LoggerOptions {
    /// Console line prefix: the running executable's version, supplied by the
    /// application. This crate's own package version is unrelated.
    pub version: String,
    pub debug_log: bool,
    pub queue_capacity: usize,
}

impl Default for LoggerOptions {
    fn default() -> Self {
        Self {
            version: String::new(),
            debug_log: false,
            queue_capacity: 4096,
        }
    }
}

struct ConsoleCommand {
    clear_lines: usize,
    text: String,
    progress: bool,
}

enum WriterCommand {
    Line {
        file_line: String,
        console: Option<ConsoleCommand>,
    },
    Flush(oneshot::Sender<io::Result<()>>),
    Shutdown(oneshot::Sender<io::Result<()>>),
}

impl Logger {
    /// Rotates and cleans the log directory, then starts its sole file owner.
    ///
    /// Normal logging uses `try_send`: when the bounded queue is full (or the
    /// writer has closed), the newest complete command is dropped and
    /// `dropped_lines` is incremented. File and console output share one
    /// ordered queue, so a blocked console cannot block producers or reorder
    /// accepted output.
    pub fn new(
        logs_dir: impl AsRef<Path>,
        options: LoggerOptions,
        console: Arc<dyn ConsoleSink>,
    ) -> io::Result<Self> {
        let logs_dir = logs_dir.as_ref();
        let created_fresh = match fs::create_dir(logs_dir) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
            Err(_) => {
                fs::create_dir_all(logs_dir)?;
                false
            }
        };
        if !created_fresh {
            rotate_latest(logs_dir)?;
            cleanup_logs(logs_dir)?;
        }

        let latest = logs_dir.join("latest.log");
        let file = OpenOptions::new().create(true).append(true).open(&latest)?;
        let file = tokio::fs::File::from_std(file);

        let (tx, rx) = mpsc::channel(options.queue_capacity.max(1));
        let writer_console = console.clone();
        let progress = Arc::new(Mutex::new(ProgressData {
            next_token: 1,
            bars: BTreeMap::new(),
            last_line_count: 0,
            disabled: false,
        }));
        let writer_progress = Arc::clone(&progress);
        // `writer_task` is already async and only ever awaits channel
        // receives and async (`tokio::fs`) I/O, so it belongs on a plain
        // task, not wrapped in `spawn_blocking` driving a *second*,
        // independent `block_on` of this same handle: on a
        // `current_thread` runtime (every plain `#[tokio::test]`,
        // including this crate's own `plugin::logging` tests) there is
        // only one scheduler "core" to drive, and a second `block_on`
        // entry from another thread must wait for the first to park
        // before it can make any progress at all. With a background
        // task that only wakes on its own ~1s cadence (`PluginLogRouter`'s
        // flush ticker) contending for that same core, the two can starve
        // each other for an unbounded time — observed as this logger
        // never finishing `flush()` on native Windows, where the
        // handoff is slow enough to make that starvation practically
        // permanent instead of just rare.
        let writer = tokio::task::spawn(writer_task(file, rx, writer_console, writer_progress));
        Ok(Self {
            inner: Arc::new(Inner {
                version: Arc::from(options.version),
                started: Instant::now(),
                debug: AtomicBool::new(options.debug_log),
                tx,
                dropped: AtomicU64::new(0),
                console,
                progress,
                writer: Mutex::new(Some(writer)),
            }),
        })
    }

    /// Applies the reloadable `DEBUG_LOG` value to subsequent console writes.
    pub fn update_debug(&self, enabled: bool) {
        self.inner.debug.store(enabled, Ordering::Release);
    }

    /// Applies the debug field from a freshly published configuration snapshot.
    pub fn update_config(&self, config: &crate::config::Config) {
        self.update_debug(config.debug_log);
    }

    pub fn debug_enabled(&self) -> bool {
        self.inner.debug.load(Ordering::Acquire)
    }

    pub fn dropped_lines(&self) -> u64 {
        self.inner.dropped.load(Ordering::Relaxed)
    }

    pub fn running_time(&self) -> String {
        format_running_time(self.inner.started.elapsed())
    }

    pub fn log(&self, level: LogLevel, message: impl Into<String>) {
        let message = message.into();
        let time = self.running_time();
        let file_line = format_file_line(&time, level, &message);
        let console = if level.debug_only() && !self.debug_enabled() {
            None
        } else {
            let console_line = format_console_line(&self.inner.version, &time, level, &message);
            self.console_command(Some(console_line), Instant::now())
        };
        self.try_send_line(file_line, console);
    }

    fn try_send_line(&self, file_line: String, console: Option<ConsoleCommand>) {
        if self
            .inner
            .tx
            .try_send(WriterCommand::Line { file_line, console })
            .is_err()
        {
            self.inner.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn info(&self, message: impl Into<String>) {
        self.log(LogLevel::Info, message);
    }

    pub fn warn(&self, message: impl Into<String>) {
        self.log(LogLevel::Warn, message);
    }

    pub fn error(&self, message: impl Into<String>) {
        self.log(LogLevel::Error, message);
    }

    pub fn debug(&self, message: impl Into<String>) {
        self.log(LogLevel::Debug, message);
    }

    pub fn time(&self, message: impl Into<String>) {
        self.log(LogLevel::Time, message);
    }

    pub fn debug_error(&self, message: impl Into<String>) {
        self.log(LogLevel::DebugError, message);
    }

    /// Logs a fatal line without the lossy path, then durably flushes it.
    pub async fn fatal(&self, message: impl Into<String>) -> io::Result<()> {
        let message = message.into();
        let time = self.running_time();
        let line = format_file_line(&time, LogLevel::Error, &message);
        let console_line =
            format_console_line(&self.inner.version, &time, LogLevel::Error, &message);
        self.inner
            .tx
            .send(WriterCommand::Line {
                file_line: line,
                console: self.console_command(Some(console_line), Instant::now()),
            })
            .await
            .map_err(|_| broken_writer())?;
        self.flush().await
    }

    /// Acknowledges only after all preceding lines have reached the OS file.
    pub async fn flush(&self) -> io::Result<()> {
        let (ack_tx, ack_rx) = oneshot::channel();
        self.inner
            .tx
            .send(WriterCommand::Flush(ack_tx))
            .await
            .map_err(|_| broken_writer())?;
        ack_rx.await.map_err(|_| broken_writer())?
    }

    /// Flushes, closes the file owner, and waits for its task to finish.
    pub async fn shutdown(&self) -> io::Result<()> {
        let handle = take_writer(&self.inner.writer);
        let Some(handle) = handle else {
            return Ok(());
        };
        let (ack_tx, ack_rx) = oneshot::channel();
        self.inner
            .tx
            .send(WriterCommand::Shutdown(ack_tx))
            .await
            .map_err(|_| broken_writer())?;
        let result = ack_rx.await.map_err(|_| broken_writer())?;
        handle
            .await
            .map_err(|error| io::Error::other(format!("log writer task failed: {error}")))?;
        result
    }

    pub fn progress_start(&self, title: impl Into<String>) -> ProgressToken {
        let token = {
            let mut data = lock(&self.inner.progress);
            let token = data.next_token;
            data.next_token = data.next_token.wrapping_add(1).max(1);
            if !data.disabled {
                data.bars.insert(
                    token,
                    ProgressState {
                        title: title.into(),
                        progress: 0.0,
                        message: String::new(),
                        last_render: None,
                    },
                );
            }
            ProgressToken(token)
        };
        self.enqueue_progress_render(Instant::now());
        token
    }

    pub fn progress_update(&self, token: ProgressToken, progress: f64, message: impl Into<String>) {
        let now = Instant::now();
        let should_render = {
            let mut data = lock(&self.inner.progress);
            let Some(bar) = data.bars.get_mut(&token.0) else {
                return;
            };
            bar.progress = progress;
            bar.message = message.into();
            let due = progress >= 1.0
                || bar
                    .last_render
                    .is_none_or(|last| now.duration_since(last) >= PROGRESS_INTERVAL);
            if due {
                bar.last_render = Some(now);
            }
            due
        };
        if should_render {
            self.enqueue_progress_render(now);
        }
    }

    pub async fn progress_end(
        &self,
        token: ProgressToken,
        message: impl Into<String>,
        delay: Duration,
    ) {
        let title = {
            let mut data = lock(&self.inner.progress);
            let Some(bar) = data.bars.get_mut(&token.0) else {
                return;
            };
            bar.progress = 1.0;
            bar.title.clone()
        };
        self.enqueue_progress_render(Instant::now());
        if self.inner.console.is_tty() && !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        {
            let mut data = lock(&self.inner.progress);
            data.bars.remove(&token.0);
        }
        self.info(format!("{title}: {}", message.into()));
    }

    fn console_command(&self, prefix: Option<String>, now: Instant) -> Option<ConsoleCommand> {
        if !self.inner.console.is_tty() {
            return prefix.map(|text| ConsoleCommand {
                clear_lines: 0,
                text,
                progress: false,
            });
        }
        let mut data = lock(&self.inner.progress);
        if data.disabled {
            return prefix.map(|text| ConsoleCommand {
                clear_lines: 0,
                text,
                progress: false,
            });
        }
        let clear_lines = data.last_line_count;
        data.last_line_count = 0;
        if data.bars.is_empty() {
            return prefix.map(|text| ConsoleCommand {
                clear_lines,
                text,
                progress: false,
            });
        }
        let time = format_running_time(now.duration_since(self.inner.started));
        let mut text = prefix.unwrap_or_default();
        if !text.is_empty() {
            text.push('\n');
        }
        for bar in data.bars.values() {
            let progress = bar.progress.clamp(0.0, 1.0);
            let filled = (30.0 * progress).round() as usize;
            let empty = 30 - filled;
            let percentage = (progress * 100.0).round() as u32;
            text.push_str(LogLevel::Info.color());
            text.push_str(SEPARATOR);
            text.push(' ');
            text.push_str(GREY);
            text.push_str(&time);
            text.push_str(RESET);
            text.push_str("  ");
            text.push_str(&bar.title);
            text.push_str(" [");
            text.push_str(GREEN_TEXT);
            text.push_str(&PROGRESS_FILLED.repeat(filled));
            text.push_str(GREY);
            text.push_str(&PROGRESS_EMPTY.repeat(empty));
            text.push_str(RESET);
            text.push_str(&format!("] {percentage:>3}% {}\n", bar.message));
        }
        text.pop();
        data.last_line_count = data.bars.len();
        Some(ConsoleCommand {
            clear_lines,
            text,
            progress: true,
        })
    }

    fn enqueue_progress_render(&self, now: Instant) {
        let Some(console) = self.console_command(None, now) else {
            return;
        };
        if self
            .inner
            .tx
            .try_send(WriterCommand::Line {
                file_line: String::new(),
                console: Some(console),
            })
            .is_err()
        {
            self.inner.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

async fn writer_task(
    mut file: tokio::fs::File,
    mut rx: mpsc::Receiver<WriterCommand>,
    console: Arc<dyn ConsoleSink>,
    progress: Arc<Mutex<ProgressData>>,
) {
    let mut first_error: Option<(io::ErrorKind, String)> = None;
    let mut file_batch = String::new();
    let mut console_batch = Vec::new();
    while let Some(command) = rx.recv().await {
        let control = match command {
            WriterCommand::Line {
                file_line,
                console: output,
            } => {
                file_batch.clear();
                console_batch.clear();
                file_batch.push_str(&file_line);
                if let Some(output) = output {
                    console_batch.push(output);
                }
                let mut pending_control = None;
                while let Ok(next) = rx.try_recv() {
                    match next {
                        WriterCommand::Line {
                            file_line,
                            console: output,
                        } => {
                            file_batch.push_str(&file_line);
                            if let Some(output) = output {
                                console_batch.push(output);
                            }
                        }
                        control => {
                            pending_control = Some(control);
                            break;
                        }
                    }
                }
                if !file_batch.is_empty()
                    && let Err(error) = file.write_all(file_batch.as_bytes()).await
                    && first_error.is_none()
                {
                    first_error = Some((error.kind(), error.to_string()));
                }
                for output in console_batch.drain(..) {
                    let result = write_console(console.as_ref(), output, &progress);
                    if let Err(error) = result
                        && first_error.is_none()
                    {
                        first_error = Some((error.kind(), error.to_string()));
                    }
                }
                pending_control
            }
            control => Some(control),
        };
        match control {
            Some(WriterCommand::Flush(ack)) => {
                let result = flush_result(&mut file, &mut first_error).await;
                let _ = ack.send(result);
            }
            Some(WriterCommand::Shutdown(ack)) => {
                let result = flush_result(&mut file, &mut first_error).await;
                let _ = ack.send(result);
                break;
            }
            Some(WriterCommand::Line { .. }) | None => {}
        }
    }
}

fn write_console(
    console: &dyn ConsoleSink,
    output: ConsoleCommand,
    progress: &Mutex<ProgressData>,
) -> io::Result<()> {
    let result = console.clear_progress(output.clear_lines).and_then(|_| {
        if output.progress {
            console.write_progress(&output.text)
        } else {
            console.write_log(&output.text)
        }
    });
    if result.is_err() {
        let mut data = lock(progress);
        data.disabled = true;
        data.bars.clear();
        data.last_line_count = 0;
    }
    result
}

async fn flush_result(
    file: &mut tokio::fs::File,
    first_error: &mut Option<(io::ErrorKind, String)>,
) -> io::Result<()> {
    let flush_error = file.flush().await.err();
    if let Some((kind, message)) = first_error.take() {
        return Err(io::Error::new(kind, message));
    }
    match flush_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn broken_writer() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "log writer is closed")
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn take_writer(mutex: &Mutex<Option<JoinHandle<()>>>) -> Option<JoinHandle<()>> {
    lock(mutex).take()
}

pub fn format_running_time(elapsed: Duration) -> String {
    let total_seconds = elapsed.as_secs();
    let hours = total_seconds / 3600;
    let minutes = total_seconds % 3600 / 60;
    let seconds = total_seconds % 60;
    format!(
        "{hours:02}:{minutes:02}:{seconds:02}.{:03}",
        elapsed.subsec_millis()
    )
}

fn format_file_line(time: &str, level: LogLevel, message: &str) -> String {
    let label = format!("[{}]", level.file_name());
    format!("{time} {label:<8} {}\n", strip_highlights(message))
}

fn format_console_line(version: &str, time: &str, level: LogLevel, message: &str) -> String {
    format!(
        "{GREY}{version}{RESET}  {}{SEPARATOR}{RESET}  {GREY}{time}{RESET}  {}\n",
        level.color(),
        ansi_highlights(message)
    )
}

fn transform_highlights(text: &str, ansi: bool) -> String {
    let mut output = String::with_capacity(text.len());
    let mut remaining = text;
    while let Some(open) = remaining.find('%') {
        output.push_str(&remaining[..open]);
        let after_open = &remaining[open + 1..];
        let Some(close) = after_open.find('%') else {
            output.push_str(&remaining[open..]);
            return output;
        };
        if after_open[..close].contains('\n') {
            output.push('%');
            remaining = after_open;
            continue;
        }
        if ansi {
            output.push_str(HIGHLIGHT);
        }
        output.push_str(&after_open[..close]);
        if ansi {
            output.push_str(RESET);
        }
        remaining = &after_open[close + 1..];
    }
    output.push_str(remaining);
    output
}

fn strip_highlights(text: &str) -> String {
    transform_highlights(text, false)
}

fn ansi_highlights(text: &str) -> String {
    transform_highlights(text, true)
}

#[cfg(test)]
mod tests;
