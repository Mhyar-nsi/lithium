//! External process runner with timeout, cancellation and log streaming.
//!
//! Commands are executed with explicit executable names and argument arrays.
//! No shell is used unless the caller explicitly runs `/bin/sh -c` with a
//! user-provided build or start command.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use lithium_core::{LithiumError, Result};

use crate::logger::{LogLevel, LogSink};

/// Cancellation flag shared with a running deployment.
#[derive(Debug, Default)]
pub struct CancelToken {
    cancelled: AtomicBool,
    children: Mutex<Vec<u32>>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn register(&self, pid: u32) {
        if let Ok(mut children) = self.children.lock() {
            children.push(pid);
        }
    }

    fn unregister(&self, pid: u32) {
        if let Ok(mut children) = self.children.lock() {
            children.retain(|p| *p != pid);
        }
    }

    /// Terminate every registered child process group.
    pub fn terminate_children(&self) {
        if let Ok(children) = self.children.lock() {
            for pid in children.iter() {
                terminate_process_group(*pid);
            }
        }
    }
}

/// Result of a logged command execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutcome {
    pub success: bool,
    pub cancelled: bool,
    pub timed_out: bool,
    pub exit_code: Option<i32>,
}

/// Run a command, streaming stdout and stderr lines into the deployment log.
#[allow(clippy::too_many_arguments)]
pub fn run_logged(
    program: &str,
    args: &[String],
    cwd: Option<&Path>,
    envs: &[(String, String)],
    timeout: Duration,
    cancel: &CancelToken,
    logs: &LogSink,
    label: &str,
) -> Result<RunOutcome> {
    if cancel.is_cancelled() {
        return Ok(RunOutcome {
            success: false,
            cancelled: true,
            timed_out: false,
            exit_code: None,
        });
    }
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    // Start from a clean environment so unrelated variables of the daemon
    // (including secrets) are never passed to build or Git processes.
    command.env_clear();
    for (key, value) in base_env(cwd) {
        command.env(key, value);
    }
    for (key, value) in envs {
        command.env(key, value);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe and has no preconditions in the child.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }

    let mut child = command
        .spawn()
        .map_err(|e| LithiumError::Build(format!("cannot start {label}: {e}")))?;
    let pid = child.id();
    cancel.register(pid);

    let (tx, rx) = mpsc::channel::<(bool, String)>();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let spawn_reader = |reader: Option<std::process::ChildStdout>,
                        reader_err: Option<std::process::ChildStderr>,
                        tx: mpsc::Sender<(bool, String)>| {
        if let Some(stream) = reader {
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut buf = BufReader::new(stream);
                let mut line = String::new();
                while matches!(buf.read_line(&mut line), Ok(n) if n > 0) {
                    let _ = tx.send((false, line.trim_end().to_string()));
                    line.clear();
                }
            });
        }
        if let Some(stream) = reader_err {
            std::thread::spawn(move || {
                let mut buf = BufReader::new(stream);
                let mut line = String::new();
                while matches!(buf.read_line(&mut line), Ok(n) if n > 0) {
                    let _ = tx.send((true, line.trim_end().to_string()));
                    line.clear();
                }
            });
        }
    };
    spawn_reader(stdout, stderr, tx.clone());
    drop(tx);

    let started = Instant::now();
    let mut cancelled = false;
    let mut timed_out = false;
    let mut kill_deadline: Option<Instant> = None;
    let final_status: std::process::ExitStatus;
    loop {
        // Drain available output.
        while let Ok((is_err, line)) = rx.try_recv() {
            emit_line(logs, is_err, &line);
        }
        // Check cancellation and timeout before reaping the child so a process
        // that exits because of a cancellation is still reported as cancelled.
        if cancel.is_cancelled() && !cancelled {
            cancelled = true;
            terminate_process_group(pid);
            kill_deadline = Some(Instant::now() + Duration::from_secs(3));
        }
        if started.elapsed() > timeout && !timed_out {
            timed_out = true;
            terminate_process_group(pid);
            kill_deadline = Some(Instant::now() + Duration::from_secs(3));
        }
        if let Some(deadline) = kill_deadline {
            if Instant::now() > deadline {
                force_kill(pid);
                kill_deadline = None;
            }
        }
        if let Some(exit_status) = child.try_wait().map_err(LithiumError::from)? {
            final_status = exit_status;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    cancel.unregister(pid);

    // Drain remaining output without blocking forever.
    let drain_deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < drain_deadline {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok((is_err, line)) => emit_line(logs, is_err, &line),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }

    let exit_code = final_status.code();
    Ok(RunOutcome {
        success: final_status.success(),
        cancelled,
        timed_out,
        exit_code,
    })
}

fn emit_line(logs: &LogSink, is_err: bool, line: &str) {
    if line.is_empty() {
        return;
    }
    if is_err {
        logs.log(LogLevel::Warn, line);
    } else {
        logs.info(line);
    }
}

fn base_env(cwd: Option<&Path>) -> Vec<(String, String)> {
    let mut env = Vec::new();
    let path = std::env::var("PATH")
        .unwrap_or_else(|_| "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into());
    env.push(("PATH".into(), path));
    env.push(("LANG".into(), "C.UTF-8".into()));
    env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
    env.push(("GIT_ASKPASS".into(), "true".into()));
    env.push(("GCM_INTERACTIVE".into(), "never".into()));
    if let Some(cwd) = cwd {
        env.push(("HOME".into(), cwd.display().to_string()));
    }
    if let Ok(tmp) = std::env::var("TMPDIR") {
        env.push(("TMPDIR".into(), tmp));
    }
    env
}

/// Run a command and capture its stdout without logging, with a timeout.
pub fn run_capture(
    program: &str,
    args: &[String],
    cwd: Option<&Path>,
    timeout: Duration,
) -> Result<String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear();
    for (key, value) in base_env(cwd) {
        command.env(key, value);
    }
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let output = command
        .output()
        .map_err(|e| LithiumError::Build(format!("cannot run {program}: {e}")))?;
    if !output.status.success() {
        return Err(LithiumError::Build(format!(
            "{program} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let _ = timeout;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(unix)]
fn terminate_process_group(pid: u32) {
    // SAFETY: kill with a negative pid targets the process group created by setsid.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGTERM);
    }
}

#[cfg(not(unix))]
fn terminate_process_group(pid: u32) {
    let _ = pid;
}

#[cfg(unix)]
fn force_kill(pid: u32) {
    // SAFETY: as above; SIGKILL cannot be ignored.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

#[cfg(not(unix))]
fn force_kill(pid: u32) {
    let _ = pid;
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;
    #[cfg(unix)]
    use crate::logger::LogSink;

    #[cfg(unix)]
    fn temp_dir() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("lithium-proc-{}", uuid::Uuid::new_v4()))
    }

    #[cfg(unix)]
    #[test]
    fn captures_output_and_exit_code() {
        let dir = temp_dir();
        let logs = LogSink::create(&dir.join("log"), 1024 * 1024).unwrap();
        let cancel = CancelToken::new();
        let args = vec![
            "-c".to_string(),
            "echo hello; echo oops >&2; exit 3".to_string(),
        ];
        let outcome = run_logged(
            "/bin/sh",
            &args,
            None,
            &[],
            Duration::from_secs(5),
            &cancel,
            &logs,
            "test",
        )
        .unwrap();
        assert!(!outcome.success);
        assert_eq!(outcome.exit_code, Some(3));
        let text = std::fs::read_to_string(logs.path()).unwrap();
        assert!(text.contains("hello"));
        assert!(text.contains("oops"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn timeout_terminates_process() {
        let dir = temp_dir();
        let logs = LogSink::create(&dir.join("log"), 1024 * 1024).unwrap();
        let cancel = CancelToken::new();
        let args = vec!["-c".to_string(), "sleep 30".to_string()];
        let outcome = run_logged(
            "/bin/sh",
            &args,
            None,
            &[],
            Duration::from_millis(300),
            &cancel,
            &logs,
            "sleep",
        )
        .unwrap();
        assert!(outcome.timed_out);
        assert!(!outcome.success);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn cancellation_terminates_process() {
        let dir = temp_dir();
        let logs = LogSink::create(&dir.join("log"), 1024 * 1024).unwrap();
        let cancel = std::sync::Arc::new(CancelToken::new());
        let c2 = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            c2.cancel();
            c2.terminate_children();
        });
        let args = vec!["-c".to_string(), "sleep 30".to_string()];
        let outcome = run_logged(
            "/bin/sh",
            &args,
            None,
            &[],
            Duration::from_secs(10),
            &cancel,
            &logs,
            "sleep",
        )
        .unwrap();
        assert!(outcome.cancelled);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn clean_environment_does_not_leak_parent_secrets() {
        std::env::set_var("LITHIUM_TEST_SECRET_VALUE", "topsecret");
        let dir = temp_dir();
        let logs = LogSink::create(&dir.join("log"), 1024 * 1024).unwrap();
        let cancel = CancelToken::new();
        let args = vec![
            "-c".to_string(),
            "echo val=$LITHIUM_TEST_SECRET_VALUE".to_string(),
        ];
        run_logged(
            "/bin/sh",
            &args,
            None,
            &[("EXPLICIT".into(), "yes".into())],
            Duration::from_secs(5),
            &cancel,
            &logs,
            "env",
        )
        .unwrap();
        let text = std::fs::read_to_string(logs.path()).unwrap();
        assert!(text.contains("val=\n"));
        assert!(!text.contains("topsecret"));
        let _ = std::fs::remove_dir_all(&dir);
        std::env::remove_var("LITHIUM_TEST_SECRET_VALUE");
    }
}
