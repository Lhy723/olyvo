//! Bounded subprocess execution: no shell, piped stdout, null stdin/stderr.
//!
//! Every wait is bounded by a deadline and a cooperative cancellation flag so a
//! hung rclone cannot block a background task forever. Child output is never
//! logged, and stderr is discarded at the pipe level: no caller can surface it.

use crate::RcloneFailure;
use std::{
    ffi::OsString,
    io::{self, BufRead, BufReader, Read},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const POLL_INTERVAL: Duration = Duration::from_millis(10);
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(50);

pub(crate) enum LineRead {
    Eof,
    Line(Vec<u8>),
    TooLong,
}

pub(crate) enum StreamEvent {
    Line(Vec<u8>),
    TooLong,
    Failed(io::Error),
}

enum Capture {
    Data(Vec<u8>),
    TooLarge,
    Failed(io::Error),
}

enum CaptureRead {
    TooLarge,
    Io(io::Error),
}

fn isolate_config_environment(command: &mut Command, args: &[&str]) {
    if args.iter().any(|arg| arg.starts_with("--config=")) {
        // A remote or backend env var set in the parent environment would
        // otherwise override a same-named section or memory-only `--config=`.
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("RCLONE_")
            {
                command.env_remove(key);
            }
        }
    }
}

/// Spawn with either the inherited environment (`None`) or a cleared
/// environment populated exactly from `env` (`Some`).
pub(crate) fn spawn_with_env(
    executable: &Path,
    args: &[&str],
    env: Option<&[(OsString, OsString)]>,
) -> Result<Child, RcloneFailure> {
    let mut command = Command::new(executable);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    isolate_config_environment(&mut command, args);
    if let Some(env) = env {
        command
            .env_clear()
            .envs(env.iter().map(|(name, value)| (name, value)));
    }
    crate::proxy::apply_proxy_env(&mut command, args)?;
    command.spawn().map_err(spawn_error)
}

/// Spawn with all three standard streams null.
///
/// `env` is either the inherited environment (`None`) or a cleared environment
/// populated exactly from `env` (`Some`). Copy and mkdir commands never expose
/// stdout or stderr because either may contain paths or credentials.
pub(crate) fn spawn_null_stdio(
    executable: &Path,
    args: &[&str],
    env: Option<&[(OsString, OsString)]>,
) -> Result<Child, RcloneFailure> {
    let mut command = Command::new(executable);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    isolate_config_environment(&mut command, args);
    if let Some(env) = env {
        command
            .env_clear()
            .envs(env.iter().map(|(name, value)| (name, value)));
    }
    crate::proxy::apply_proxy_env(&mut command, args)?;
    command.spawn().map_err(spawn_error)
}

/// Spawn with null stdin/stdout and a piped stderr.
///
/// Only the copy paths use this: with `--use-json-log` rclone writes one JSON
/// object per line to stderr, which is the single source of byte progress. The
/// caller must read that pipe line by line and keep numeric fields only, so no
/// human text, path or error message can reach a caller, a log or a screen.
/// stdout stays null because rclone's own messages may contain paths.
pub(crate) fn spawn_stats_stderr(
    executable: &Path,
    args: &[&str],
    env: Option<&[(OsString, OsString)]>,
) -> Result<Child, RcloneFailure> {
    let mut command = Command::new(executable);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    isolate_config_environment(&mut command, args);
    if let Some(env) = env {
        command
            .env_clear()
            .envs(env.iter().map(|(name, value)| (name, value)));
    }
    crate::proxy::apply_proxy_env(&mut command, args)?;
    command.spawn().map_err(spawn_error)
}

/// [`spawn_null_stdio`] with a mandatory cleared environment.
pub(crate) fn spawn_null_stdio_with_env(
    executable: &Path,
    args: &[&str],
    env: &[(OsString, OsString)],
) -> Result<Child, RcloneFailure> {
    spawn_null_stdio(executable, args, Some(env))
}

/// Run one command with null stdio and no captured output, bounded by a
/// deadline and a cancellation flag.
///
/// Used by mutations such as `mkdir` that only need the exit status: no child
/// output is ever read, and a cancelled or timed-out child is killed and
/// reaped before this returns. A non-zero exit is [`RcloneFailure::CommandFailed`].
pub(crate) fn run_null_stdio(
    executable: &Path,
    args: &[&str],
    env: Option<&[(OsString, OsString)]>,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<ExitStatus, RcloneFailure> {
    if cancel.load(Ordering::Relaxed) {
        return Err(RcloneFailure::Cancelled);
    }
    let mut child = spawn_null_stdio(executable, args, env)?;
    let status = wait_bounded(&mut child, timeout, cancel)?;
    if status.success() {
        Ok(status)
    } else {
        Err(RcloneFailure::CommandFailed(status.code()))
    }
}

fn spawn_error(err: io::Error) -> RcloneFailure {
    if err.kind() == io::ErrorKind::NotFound {
        RcloneFailure::NotFound
    } else {
        RcloneFailure::Io(err)
    }
}

pub(crate) fn kill_and_reap(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Poll a child until it exits, the deadline passes, or cancellation is set.
pub(crate) fn wait_bounded(
    child: &mut Child,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<ExitStatus, RcloneFailure> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(err) => {
                kill_and_reap(child);
                return Err(RcloneFailure::Io(err));
            }
        }
        if cancel.load(Ordering::Relaxed) {
            kill_and_reap(child);
            return Err(RcloneFailure::Cancelled);
        }
        if Instant::now() >= deadline {
            kill_and_reap(child);
            return Err(RcloneFailure::TimedOut { after: timeout });
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// Run one command, capturing at most `limit` bytes of stdout.
///
/// The whole command is bounded by `timeout`. On timeout or cancellation the
/// child is killed, reaped and its output reader joined before returning.
pub(crate) fn run_capture(
    executable: &Path,
    args: &[&str],
    timeout: Duration,
    cancel: &AtomicBool,
    limit: usize,
) -> Result<Vec<u8>, RcloneFailure> {
    run_capture_with_env(executable, args, None, timeout, cancel, limit)
}

/// Like [`run_capture`], but with either the inherited environment (`None`) or
/// a cleared environment populated exactly from `env` (`Some`).
pub(crate) fn run_capture_with_env(
    executable: &Path,
    args: &[&str],
    env: Option<&[(OsString, OsString)]>,
    timeout: Duration,
    cancel: &AtomicBool,
    limit: usize,
) -> Result<Vec<u8>, RcloneFailure> {
    if cancel.load(Ordering::Relaxed) {
        return Err(RcloneFailure::Cancelled);
    }
    let mut child = spawn_with_env(executable, args, env)?;
    let stdout = child.stdout.take().ok_or(RcloneFailure::InvalidResponse)?;
    let (tx, rx) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut data = Vec::new();
        match read_capture(&mut reader, &mut data, limit) {
            Ok(()) => {
                let _ = tx.send(Capture::Data(data));
            }
            Err(CaptureRead::TooLarge) => {
                let _ = tx.send(Capture::TooLarge);
            }
            Err(CaptureRead::Io(err)) => {
                let _ = tx.send(Capture::Failed(err));
            }
        }
    });

    let deadline = Instant::now() + timeout;
    let mut status: Option<ExitStatus> = None;
    let mut captured: Option<Capture> = None;
    loop {
        if status.is_none() {
            match child.try_wait() {
                Ok(Some(exit)) => status = Some(exit),
                Ok(None) => {}
                Err(err) => {
                    kill_and_reap(&mut child);
                    drop(rx);
                    let _ = reader.join();
                    return Err(RcloneFailure::Io(err));
                }
            }
        }
        if captured.is_none() {
            match rx.try_recv() {
                Ok(result) => captured = Some(result),
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    captured = Some(Capture::Failed(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "rclone output reader stopped",
                    )));
                }
            }
        }
        if let Some(exit) = status
            && let Some(result) = captured.take()
        {
            let _ = reader.join();
            return match result {
                Capture::Data(data) if exit.success() => Ok(data),
                Capture::Data(_) => Err(RcloneFailure::CommandFailed(exit.code())),
                Capture::TooLarge => Err(RcloneFailure::OutputTooLarge { limit }),
                Capture::Failed(err) => Err(RcloneFailure::Io(err)),
            };
        }
        if matches!(&captured, Some(Capture::TooLarge)) {
            kill_and_reap(&mut child);
            drop(rx);
            let _ = reader.join();
            return Err(RcloneFailure::OutputTooLarge { limit });
        }
        if matches!(&captured, Some(Capture::Failed(_))) {
            let Some(Capture::Failed(err)) = captured.take() else {
                unreachable!();
            };
            kill_and_reap(&mut child);
            drop(rx);
            let _ = reader.join();
            return Err(RcloneFailure::Io(err));
        }
        if cancel.load(Ordering::Relaxed) {
            kill_and_reap(&mut child);
            drop(rx);
            let _ = reader.join();
            return Err(RcloneFailure::Cancelled);
        }
        if Instant::now() >= deadline {
            kill_and_reap(&mut child);
            drop(rx);
            let _ = reader.join();
            return Err(RcloneFailure::TimedOut { after: timeout });
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn read_capture(
    reader: &mut impl Read,
    data: &mut Vec<u8>,
    limit: usize,
) -> Result<(), CaptureRead> {
    let mut buffer = [0_u8; 8192];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => {
                if data.len().saturating_add(read) > limit {
                    return Err(CaptureRead::TooLarge);
                }
                data.extend_from_slice(&buffer[..read]);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(CaptureRead::Io(err)),
        }
    }
}

/// Read one newline-terminated line without ever buffering more than `limit`
/// bytes of it. Overlong lines are drained and reported as [`LineRead::TooLong`].
pub(crate) fn read_bounded_line(reader: &mut impl BufRead, limit: usize) -> io::Result<LineRead> {
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return if too_long {
                Ok(LineRead::TooLong)
            } else if line.is_empty() {
                Ok(LineRead::Eof)
            } else {
                Ok(LineRead::Line(line))
            };
        }
        if let Some(newline) = available.iter().position(|byte| *byte == b'\n') {
            if !too_long {
                if line.len().saturating_add(newline) > limit {
                    too_long = true;
                } else {
                    line.extend_from_slice(&available[..newline]);
                }
            }
            reader.consume(newline + 1);
            return if too_long {
                Ok(LineRead::TooLong)
            } else {
                Ok(LineRead::Line(line))
            };
        }
        if !too_long {
            if line.len().saturating_add(available.len()) > limit {
                too_long = true;
                line.clear();
            } else {
                line.extend_from_slice(available);
            }
        }
        let consumed = available.len();
        reader.consume(consumed);
    }
}

/// Start a thread that forwards every line (or overlong-line marker).
///
/// The stream is generic so the copy paths can pass their piped stderr, which
/// carries the JSON stats line, instead of stdout.
pub(crate) fn spawn_line_reader<R: Read + Send + 'static>(
    stream: R,
    limit: usize,
) -> (mpsc::Receiver<StreamEvent>, thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::sync_channel(1);
    let handle = thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        loop {
            match read_bounded_line(&mut reader, limit) {
                Ok(LineRead::Eof) => break,
                Ok(LineRead::Line(line)) => {
                    if tx.send(StreamEvent::Line(line)).is_err() {
                        break;
                    }
                }
                Ok(LineRead::TooLong) => {
                    if tx.send(StreamEvent::TooLong).is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let _ = tx.send(StreamEvent::Failed(err));
                    break;
                }
            }
        }
    });
    (rx, handle)
}

/// Poll interval used by streaming loops when waiting for the next line.
pub(crate) const STREAM_POLL_INTERVAL: Duration = CANCEL_POLL_INTERVAL;
