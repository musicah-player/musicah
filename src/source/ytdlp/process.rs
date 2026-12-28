//! Starting yt-dlp and reading its answers and errors.

use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::tools;

use super::{PROGRESS_CHECK_INTERVAL, YtDlp};

impl YtDlp {
    /// Standard output of yt-dlp with `args`.
    pub(crate) fn run_json(&self, args: &[&str]) -> crate::Result<String> {
        self.run(args).and_then(json_output)
    }

    /// Runs `yt-dlp`, draining both pipes in reader threads while polling for
    /// completion. `-J` output can exceed the OS pipe buffer, so waiting for
    /// the child before reading its pipes would deadlock.
    fn run(&self, args: &[&str]) -> crate::Result<ProcessOutput> {
        self.run_command(tools::command(&self.binary), args, RunOptions::default())
    }

    pub(super) fn run_command(
        &self,
        mut cmd: Command,
        args: &[&str],
        options: RunOptions<'_>,
    ) -> crate::Result<ProcessOutput> {
        let RunOptions {
            inherit_stdio,
            cancel,
            written,
        } = options;
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(if inherit_stdio {
                Stdio::inherit()
            } else {
                Stdio::piped()
            })
            .stderr(if inherit_stdio {
                Stdio::inherit()
            } else {
                Stdio::piped()
            });
        let mut child = cmd
            .spawn()
            .map_err(|error| spawn_error(&self.binary, error))?;

        let stdout_reader = if inherit_stdio {
            None
        } else {
            let Some(stdout) = child.stdout.take() else {
                let _ = child.kill();
                let _ = child.wait();
                return Err(crate::Error::Io(io::Error::other(
                    "failed to capture yt-dlp stdout",
                )));
            };
            Some(spawn_reader(stdout))
        };
        let stderr_reader = if inherit_stdio {
            None
        } else {
            let Some(stderr) = child.stderr.take() else {
                let _ = child.kill();
                let _ = child.wait();
                return Err(crate::Error::Io(io::Error::other(
                    "failed to capture yt-dlp stderr",
                )));
            };
            Some(spawn_reader(stderr))
        };

        let mut deadline = Instant::now() + self.timeout;
        let mut next_check = Instant::now() + PROGRESS_CHECK_INTERVAL;
        let mut last_size = 0;

        loop {
            if let Some(written) = written
                && Instant::now() >= next_check
            {
                next_check = Instant::now() + PROGRESS_CHECK_INTERVAL;
                let size = written();
                if size != last_size {
                    last_size = size;
                    deadline = Instant::now() + self.timeout;
                }
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    let stdout = stdout_reader
                        .map(|r| r.join().unwrap_or_default())
                        .unwrap_or_default();
                    let stderr = stderr_reader
                        .map(|r| r.join().unwrap_or_default())
                        .unwrap_or_default();
                    return Ok(ProcessOutput {
                        status,
                        stdout,
                        stderr,
                    });
                }
                Ok(None) => {
                    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                        let _ = child.kill();
                        let _ = child.wait();
                        drop((stdout_reader, stderr_reader));
                        return Err(crate::Error::Io(io::Error::new(
                            io::ErrorKind::Interrupted,
                            "yt-dlp download cancelled",
                        )));
                    }
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        // Do not join the readers: a grandchild (e.g. the deno
                        // JS runtime) may still hold the pipes open. They end
                        // on their own when the last writer closes.
                        drop((stdout_reader, stderr_reader));
                        let message = format!("yt-dlp timed out after {:?}", self.timeout);
                        return Err(crate::Error::Offline(message));
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(reader) = stdout_reader {
                        let _ = reader.join();
                    }
                    if let Some(reader) = stderr_reader {
                        let _ = reader.join();
                    }
                    return Err(crate::Error::Io(error));
                }
            }
        }
    }
}

/// How to run yt-dlp, when it is not just for its output.
#[derive(Clone, Copy, Default)]
pub(super) struct RunOptions<'a> {
    /// Shows its messages on the terminal.
    pub(super) inherit_stdio: bool,
    pub(super) cancel: Option<&'a AtomicBool>,
    /// Bytes written so far: the timeout starts again whenever they change.
    pub(super) written: Option<&'a dyn Fn() -> u64>,
}

/// Size of the files a download with this `-o` template has written so far.
pub(super) fn bytes_written(template: &str) -> u64 {
    let base = Path::new(template.trim_end_matches("%(ext)s"));
    let (Some(dir), Some(prefix)) = (base.parent(), base.file_name()) else {
        return 0;
    };
    let prefix = prefix.to_string_lossy();
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&*prefix))
        .filter_map(|entry| entry.metadata().ok())
        .map(|metadata| metadata.len())
        .sum()
}

pub(super) struct ProcessOutput {
    pub(super) status: ExitStatus,
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
}

/// Standard output of a successful run, or what went wrong.
pub(super) fn json_output(output: ProcessOutput) -> crate::Result<String> {
    if !output.status.success() {
        return Err(failure(&output));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub(super) fn failure(output: &ProcessOutput) -> crate::Error {
    let stderr = String::from_utf8_lossy(&output.stderr);
    classify_failure(&format!(
        "yt-dlp exited with {}: {}",
        output.status,
        stderr.trim()
    ))
}

/// yt-dlp only explains itself in words.
pub(super) fn classify_failure(message: &str) -> crate::Error {
    let lower = message.to_ascii_lowercase();
    let mentions = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));
    if mentions(&["requested format is not available"]) {
        crate::Error::YtDlp("no supported audio format for this track".into())
    } else if mentions(&["confirm your age"]) {
        crate::Error::AgeRestricted
    } else if mentions(&["drm protected"]) {
        crate::Error::Protected
    } else if mentions(&[
        "failed to resolve",
        "name or service not known",
        "temporary failure in name resolution",
        "getaddrinfo",
        "network is unreachable",
        "connection refused",
        "timed out",
        "timeout",
    ]) {
        crate::Error::Offline(message.into())
    } else if mentions(&[
        "video unavailable",
        "video is unavailable",
        "private video",
        "this video is not available",
        "members-only",
    ]) {
        crate::Error::Unavailable(message.into())
    } else if mentions(&["http error 429"]) {
        // Too many requests: a different yt-dlp would be refused as well.
        crate::Error::Media(message.into())
    } else {
        crate::Error::YtDlp(message.into())
    }
}

fn spawn_reader<R>(mut reader: R) -> thread::JoinHandle<Vec<u8>>
where
    R: Read + Send + 'static,
{
    thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = reader.read_to_end(&mut buffer);
        buffer
    })
}

fn spawn_error(binary: &str, error: io::Error) -> crate::Error {
    let message = if error.kind() == io::ErrorKind::NotFound {
        format!(
            "yt-dlp binary '{binary}' not found (install yt-dlp and make sure it is in PATH): {error}"
        )
    } else {
        format!("failed to run yt-dlp binary '{binary}': {error}")
    };
    crate::Error::NoYtDlp(message)
}
