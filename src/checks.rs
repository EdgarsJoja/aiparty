//! Runs the user's check command (tests, linter) on an agent's work.

use std::collections::VecDeque;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const LIMIT: Duration = Duration::from_secs(30 * 60);

/// How much of the end of the output is kept.
const TAIL: usize = 6 * 1024;

/// Run `command` in `dir`. An error says why it failed, with the end of its output.
pub fn run(command: &str, dir: &Path, limit: Duration) -> Result<(), String> {
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(format!("exec 2>&1\n{command}"))
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // Its own group, so everything it starts can be stopped.
        .process_group(0)
        .spawn()
        .map_err(|e| format!("can't run the checks: {e}"))?;
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(mut out) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut tail: VecDeque<u8> = VecDeque::new();
            let mut buf = [0; 8192];
            while let Ok(n @ 1..) = out.read(&mut buf) {
                tail.extend(&buf[..n]);
                let over = tail.len().saturating_sub(TAIL);
                tail.drain(..over);
            }
            let _ = tx.send(tail.into_iter().collect::<Vec<u8>>());
        });
    }
    let started = Instant::now();
    let why = loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return Ok(()),
            Ok(Some(s)) => break format!("it ended with {s}"),
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(100)),
            other => {
                let group = format!("-{}", child.id());
                let _ = Command::new("kill").args(["-KILL", "--", &group]).status();
                let _ = child.kill();
                let _ = child.wait();
                break match other {
                    Err(e) => e.to_string(),
                    _ => format!("it took more than {} s", limit.as_secs()),
                };
            }
        }
    };
    // Something it left running may hold the output open.
    let out = rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    let out = String::from_utf8_lossy(&out);
    Err(format!(
        "`{command}`: {why}\n{}",
        crate::messaging::neutralize(out.trim())
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_report_how_they_failed() {
        let dir = std::env::temp_dir();
        let second = Duration::from_secs(1);
        assert_eq!(run("true && echo fine", &dir, 20 * second), Ok(()));
        let e = run("echo out; echo err >&2; exit 3", &dir, 20 * second).unwrap_err();
        assert!(e.contains("out\nerr") && e.contains('3'), "{e}");
        let e = run("yes line | head -n 100000; echo last; false", &dir, 20 * second).unwrap_err();
        assert!(e.len() < TAIL + 200 && e.ends_with("last"));
        let started = Instant::now();
        let e = run("sleep 30 | cat", &dir, second).unwrap_err();
        assert!(e.contains("more than 1 s") && started.elapsed() < 10 * second, "{e}");
    }
}
