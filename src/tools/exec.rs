//! Shared shell-capture helper for tools that need structured command output.
//!
//! Uses temporary files rather than pipes so a chatty command cannot deadlock
//! by filling a pipe buffer before we read it.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use wait_timeout::ChildExt;

use crate::utils::{random_u32, read_text, truncate};

pub struct Captured {
    pub ok: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl Captured {
    pub fn combined(&self, limit: usize) -> String {
        let mut parts = Vec::new();
        if self.timed_out {
            parts.push("timed_out".to_string());
        } else if let Some(code) = self.code {
            parts.push(format!("exit_code: {code}"));
        }
        if !self.stdout.trim().is_empty() {
            parts.push(self.stdout.trim_end().to_string());
        }
        if !self.stderr.trim().is_empty() {
            let mut text = String::from("stderr:\n");
            text.push_str(self.stderr.trim_end());
            parts.push(text);
        }
        if parts.is_empty() {
            return "(no output)".to_string();
        }
        truncate(&parts.join("\n"), limit)
    }
}

/// Run a shell command and capture it. `cwd` must exist.
pub fn capture(
    command: &str,
    cwd: &Path,
    timeout_secs: u64,
    env: &HashMap<String, String>,
    stdin: Option<&[u8]>,
) -> Result<Captured, String> {
    let stamp = format!("miniagi-exec-{}-{}", std::process::id(), random_u32());
    let out_path = std::env::temp_dir().join(format!("{stamp}.out"));
    let err_path = std::env::temp_dir().join(format!("{stamp}.err"));
    let in_path = std::env::temp_dir().join(format!("{stamp}.in"));

    let stdout = File::create(&out_path).map_err(|e| format!("cannot create temp file: {e}"))?;
    let stderr = File::create(&err_path).map_err(|e| format!("cannot create temp file: {e}"))?;
    let stdin_file = if let Some(bytes) = stdin {
        let mut file =
            File::create(&in_path).map_err(|e| format!("cannot create temp stdin: {e}"))?;
        file.write_all(bytes)
            .map_err(|e| format!("cannot write temp stdin: {e}"))?;
        file.flush().ok();
        Some(File::open(&in_path).map_err(|e| format!("cannot reopen temp stdin: {e}"))?)
    } else {
        None
    };

    let mut builder = Command::new("bash");
    builder
        .arg("-c")
        .arg(command)
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    if let Some(stdin_file) = stdin_file {
        builder.stdin(Stdio::from(stdin_file));
    } else {
        builder.stdin(Stdio::null());
    }

    let mut child = match builder.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = fs::remove_file(&out_path);
            let _ = fs::remove_file(&err_path);
            let _ = fs::remove_file(&in_path);
            return Err(format!("failed to start bash: {error}"));
        }
    };

    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
    let mut timed_out = false;
    let status = loop {
        if crate::interrupt::cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        match child.wait_timeout(Duration::from_millis(100)) {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(&out_path);
                let _ = fs::remove_file(&err_path);
                let _ = fs::remove_file(&in_path);
                return Err(format!("failed waiting for command: {error}"));
            }
        }
    };

    let mut out = String::new();
    if let Ok(mut file) = File::open(&out_path) {
        let mut buffer = Vec::new();
        let _ = file.read_to_end(&mut buffer);
        out = String::from_utf8_lossy(&buffer).into_owned();
    }
    let mut err = String::new();
    if let Ok(mut file) = File::open(&err_path) {
        let mut buffer = Vec::new();
        let _ = file.read_to_end(&mut buffer);
        err = String::from_utf8_lossy(&buffer).into_owned();
    }
    let _ = fs::remove_file(&out_path);
    let _ = fs::remove_file(&err_path);
    let _ = fs::remove_file(&in_path);

    let code = status.as_ref().and_then(|status| status.code());
    Ok(Captured {
        ok: !timed_out && status.map(|status| status.success()).unwrap_or(false),
        code,
        stdout: truncate(&out, 4_000_000),
        stderr: truncate(&err, 4_000_000),
        timed_out,
    })
}

/// Convenience for commands that only need text output.
#[allow(dead_code)]
pub fn run_text(
    command: &str,
    cwd: &Path,
    timeout_secs: u64,
    env: &HashMap<String, String>,
) -> Result<String, String> {
    let captured = capture(command, cwd, timeout_secs, env, None)?;
    if !captured.ok {
        return Err(captured.combined(4000));
    }
    Ok(captured.stdout)
}

/// Read a file with a byte cap, for tools that accept either inline text or a path.
pub fn read_limited(path: &Path, limit: usize) -> Result<String, String> {
    let text =
        read_text(path, Some(limit)).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(text)
}
