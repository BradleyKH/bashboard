//! Runs a connection's `tokenCommand` (docs/design/database.md section 3.36): an argument list
//! started without a shell, whose first line of output is the password or access token.

use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use super::Secret;

pub const TOKEN_TIMEOUT: Duration = Duration::from_secs(30);
/// Enough of stderr to explain a failure (an expired login, a missing extension) without
/// flooding the error line.
const STDERR_CHARS: usize = 400;

/// Runs `argv` and returns its first line of output, trimmed.
pub fn run_token_command(argv: &[String]) -> Result<Secret, String> {
    run_with_timeout(argv, TOKEN_TIMEOUT)
}

pub fn run_with_timeout(argv: &[String], timeout: Duration) -> Result<Secret, String> {
    let (program, args) = argv.split_first().ok_or("The token command is empty.")?;
    let program = program.trim();
    if program.is_empty() {
        return Err("The token command is empty.".into());
    }
    let mut cmd = Command::new(resolve(program));
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::child_process::prepare(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not run the token command {program}: {e}"))?;

    // Both pipes drain on their own threads, so a chatty command cannot fill one and stall.
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "The token command did not finish in {} seconds.",
                    timeout.as_secs()
                ));
            }
            Ok(None) => thread::sleep(Duration::from_millis(25)),
            Err(e) => return Err(format!("Could not wait for the token command: {e}")),
        }
    };
    let out = stdout.join().unwrap_or_default();
    let err = stderr.join().unwrap_or_default();
    let err_text = String::from_utf8_lossy(&err);
    if !status.success() {
        crate::credential_store::wipe(String::from_utf8(out).unwrap_or_default());
        let detail = shorten(err_text.trim());
        let code = status.code().map_or_else(
            || "it was stopped".to_string(),
            |c| format!("exit code {c}"),
        );
        return Err(if detail.is_empty() {
            format!("The token command failed ({code}).")
        } else {
            format!("The token command failed ({code}): {detail}")
        });
    }
    let text = String::from_utf8(out)
        .map_err(|_| "The token command's output is not UTF-8.".to_string())?;
    let token = text.lines().next().unwrap_or_default().trim().to_string();
    crate::credential_store::wipe(text);
    if token.is_empty() {
        return Err("The token command printed no token.".into());
    }
    Ok(Secret::new(token))
}

fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    })
}

fn shorten(text: &str) -> String {
    match text.char_indices().nth(STDERR_CHARS) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_string(),
    }
}

/// Finds a bare program name on `PATH` with each runnable extension. Without this Windows finds
/// only `.exe`, and token tools such as `az` install as `.cmd` scripts.
#[cfg(windows)]
fn resolve(program: &str) -> std::path::PathBuf {
    use std::path::{Path, PathBuf};
    let bare = Path::new(program);
    if bare.extension().is_some() || bare.components().count() > 1 {
        return PathBuf::from(program);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path) {
        for ext in ["exe", "cmd", "bat", "com"] {
            let candidate = dir.join(format!("{program}.{ext}"));
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from(program)
}

#[cfg(not(windows))]
fn resolve(program: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(program)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A command running `code` in a script interpreter: Python on Windows, sh elsewhere.
    fn script(windows_python: &str, posix_sh: &str) -> Vec<String> {
        if cfg!(windows) {
            vec!["py".into(), "-c".into(), windows_python.into()]
        } else {
            vec!["sh".into(), "-c".into(), posix_sh.into()]
        }
    }

    #[test]
    fn returns_the_first_line_trimmed() {
        let argv = script(
            "print('  tok-123  '); print('second')",
            "printf '  tok-123  \\nsecond\\n'",
        );
        assert_eq!(run_token_command(&argv).unwrap().expose(), "tok-123");
    }

    #[test]
    fn empty_output_is_an_error() {
        let argv = script("print('')", "echo");
        assert_eq!(
            run_token_command(&argv).err().unwrap(),
            "The token command printed no token."
        );
    }

    #[test]
    fn a_failure_reports_stderr_and_never_stdout() {
        let argv = script(
            "import sys; print('secret-out'); sys.stderr.write('login expired ' + 'x' * 1000); sys.exit(3)",
            "echo secret-out; printf 'login expired %01000d' 0 >&2; exit 3",
        );
        let error = run_token_command(&argv).err().unwrap();
        assert!(
            error.starts_with("The token command failed (exit code 3): login expired"),
            "{error}"
        );
        assert!(!error.contains("secret-out"));
        assert!(error.len() < 500, "{}", error.len());
    }

    #[test]
    fn a_slow_command_times_out() {
        let argv = script("import time; time.sleep(30)", "sleep 30");
        let started = Instant::now();
        let error = run_with_timeout(&argv, Duration::from_secs(1))
            .err()
            .unwrap();
        assert!(error.contains("did not finish in 1 seconds"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_missing_program_or_empty_list_fails() {
        assert!(run_token_command(&[]).is_err());
        let error = run_token_command(&["bashboard-no-such-program".into()])
            .err()
            .unwrap();
        assert!(
            error.starts_with("Could not run the token command"),
            "{error}"
        );
    }
}
