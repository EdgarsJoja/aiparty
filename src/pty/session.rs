//! One child process in a pseudo-terminal, with a vt100 parser fed by a
//! background reader thread.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use color_eyre::eyre::{Result, eyre};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::event::{AppEvent, TabId};

/// Terminal callbacks: remembers the window title and collects replies to
/// terminal queries (cursor position, device attributes, colours) which many
/// TUIs block on at startup.
pub struct TermCallbacks {
    pub title: String,
    pub replies: Vec<u8>,
    pub bell: bool,
    /// Last directory reported by the shell with OSC 7.
    pub cwd: Option<PathBuf>,
    fg_rgb: (u8, u8, u8),
    bg_rgb: (u8, u8, u8),
}

impl vt100::Callbacks for TermCallbacks {
    fn audible_bell(&mut self, _: &mut vt100::Screen) {
        self.bell = true;
    }

    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.title = String::from_utf8_lossy(title).trim().to_string();
    }

    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        _i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, c) {
            // DSR: cursor position report.
            (None, 'n') if first == 6 => {
                let (row, col) = screen.cursor_position();
                self.replies
                    .extend(format!("\x1b[{};{}R", row + 1, col + 1).into_bytes());
            }
            // DSR: status report.
            (None, 'n') if first == 5 => self.replies.extend(b"\x1b[0n"),
            // DA1: primary device attributes.
            (None, 'c') if first == 0 => self.replies.extend(b"\x1b[?62;22c"),
            // DA2: secondary device attributes.
            (Some(b'>'), 'c') => self.replies.extend(b"\x1b[>1;10;0c"),
            _ => {}
        }
    }

    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]]) {
        // OSC 7 ; file://host/path -> the shell's current directory.
        if params.first() == Some(&&b"7"[..]) && params.len() >= 2 {
            let url = params[1..]
                .iter()
                .map(|p| String::from_utf8_lossy(p))
                .collect::<Vec<_>>()
                .join(";");
            if let Some(p) = parse_osc7(&url) {
                self.cwd = Some(p);
            }
            return;
        }
        // OSC 10/11 ; ? -> report foreground / background colour.
        if params.len() >= 2 && params[1] == b"?" {
            let rgb = match params[0] {
                b"10" => Some(self.fg_rgb),
                b"11" => Some(self.bg_rgb),
                _ => None,
            };
            if let Some((r, g, b)) = rgb {
                let which = String::from_utf8_lossy(params[0]);
                self.replies.extend(
                    format!("\x1b]{which};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x1b\\").into_bytes(),
                );
            }
        }
    }
}

pub type Parser = vt100::Parser<TermCallbacks>;

#[derive(Debug, Clone)]
pub struct SpawnSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub rows: u16,
    pub cols: u16,
    pub scrollback: usize,
    pub fg_rgb: (u8, u8, u8),
    pub bg_rgb: (u8, u8, u8),
}

pub struct PtySession {
    master: Box<dyn MasterPty + Send>,
    /// To the thread that writes to the terminal.
    input: Sender<Vec<u8>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    pub parser: Arc<Mutex<Parser>>,
    /// Nanoseconds since `epoch` of the last output chunk, plus 1 (0 = none yet).
    /// Exact, so output right after a keystroke always counts as after it.
    last_output_ns: Arc<AtomicU64>,
    /// Set by the reader when an output event is in flight; cleared by the app.
    pending: Arc<AtomicBool>,
    epoch: Instant,
    pub exited: bool,
    child_pid: Option<u32>,
    /// Set by this session's wait thread when its own child has exited.
    child_exited: Arc<AtomicBool>,
}

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v.max(1)).unwrap_or(NonZeroU16::MIN)
}

impl PtySession {
    pub fn spawn(id: TabId, spec: &SpawnSpec, tx: Sender<AppEvent>) -> Result<PtySession> {
        let size = PtySize {
            rows: spec.rows.max(1),
            cols: spec.cols.max(1),
            pixel_width: 0,
            pixel_height: 0,
        };
        let pair = native_pty_system().openpty(size).map_err(|e| eyre!("openpty: {e}"))?;

        let mut cmd = CommandBuilder::new(&spec.program);
        cmd.args(&spec.args);
        if spec.cwd.is_dir() {
            cmd.cwd(&spec.cwd);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("AIPARTY", "1");
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| eyre!("spawn {}: {e}", spec.program))?;
        drop(pair.slave);
        let killer = child.clone_killer();
        let child_pid = child.process_id();
        let mut reader = pair.master.try_clone_reader().map_err(|e| eyre!("pty reader: {e}"))?;
        let mut writer = pair.master.take_writer().map_err(|e| eyre!("pty writer: {e}"))?;
        // A program that doesn't read its input blocks whoever writes to it once
        // the kernel's buffer is full. That must not be the main loop, nor the
        // reader (the program may be waiting for its output to be read).
        let (input, to_write) = channel::<Vec<u8>>();
        thread::Builder::new().name(format!("pty-write-{id}")).spawn(move || {
            while let Ok(bytes) = to_write.recv() {
                if let Err(e) = writer.write_all(&bytes).and_then(|_| writer.flush()) {
                    tracing::debug!("pty write failed: {e}");
                }
            }
        })?;

        let callbacks = TermCallbacks {
            title: String::new(),
            replies: vec![],
            bell: false,
            cwd: None,
            fg_rgb: spec.fg_rgb,
            bg_rgb: spec.bg_rgb,
        };
        let parser = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(
            nz(spec.rows),
            nz(spec.cols),
            spec.scrollback,
            callbacks,
        )));
        let epoch = Instant::now();
        let last_output_ns = Arc::new(AtomicU64::new(0));
        let pending = Arc::new(AtomicBool::new(false));

        {
            let parser = parser.clone();
            let input = input.clone();
            let last = last_output_ns.clone();
            let pending = pending.clone();
            let tx = tx.clone();
            thread::Builder::new().name(format!("pty-read-{id}")).spawn(move || {
                let mut buf = [0u8; 16 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let replies = {
                                let mut p = parser.lock().unwrap_or_else(|e| e.into_inner());
                                p.process(&buf[..n]);
                                std::mem::take(&mut p.callbacks_mut().replies)
                            };
                            if !replies.is_empty() {
                                let _ = input.send(replies);
                            }
                            // +1 so output in the very first millisecond isn't read as "none yet" (0).
                            last.store(epoch.elapsed().as_nanos() as u64 + 1, Ordering::Relaxed);
                            if !pending.swap(true, Ordering::AcqRel) && tx.send(AppEvent::PtyOutput(id)).is_err() {
                                break;
                            }
                        }
                    }
                }
            })?;
        }

        let child_exited = Arc::new(AtomicBool::new(false));
        let exited_flag = child_exited.clone();
        thread::Builder::new().name(format!("pty-wait-{id}")).spawn(move || {
            let code = match child.wait() {
                Ok(status) => status.exit_code() as i32,
                Err(_) => -1,
            };
            exited_flag.store(true, Ordering::Release);
            let _ = tx.send(AppEvent::PtyExit(id, code));
        })?;

        Ok(PtySession {
            master: pair.master,
            input,
            killer,
            parser,
            last_output_ns,
            pending,
            epoch,
            exited: false,
            child_pid,
            child_exited,
        })
    }

    /// Queue input for the program. Never blocks.
    pub fn write(&self, bytes: &[u8]) {
        if self.exited || bytes.is_empty() {
            return;
        }
        let _ = self.input.send(bytes.to_vec());
    }

    /// (rows, cols) of the terminal.
    pub fn size(&self) -> (u16, u16) {
        let p = self.parser.lock().unwrap_or_else(|e| e.into_inner());
        let (r, c) = p.screen().size();
        (r.get(), c.get())
    }

    /// Resize the terminal (nothing happens if it already has that size, so
    /// programs aren't asked to redraw for nothing).
    pub fn resize(&self, rows: u16, cols: u16) {
        if self.size() == (rows.max(1), cols.max(1)) {
            return;
        }
        let _ = self.master.resize(PtySize {
            rows: rows.max(1),
            cols: cols.max(1),
            pixel_width: 0,
            pixel_height: 0,
        });
        if let Ok(mut p) = self.parser.lock() {
            p.set_size(nz(rows), nz(cols));
        }
    }

    pub fn clear_pending(&self) {
        self.pending.store(false, Ordering::Release);
    }

    /// Instant of the last output, or None if nothing was printed yet.
    pub fn last_output(&self) -> Option<Instant> {
        match self.last_output_ns.load(Ordering::Relaxed) {
            0 => None,
            ns => Some(self.epoch + std::time::Duration::from_nanos(ns - 1)),
        }
    }

    pub fn application_cursor(&self) -> bool {
        self.parser
            .lock()
            .map(|p| p.screen().application_cursor())
            .unwrap_or(false)
    }

    pub fn bracketed_paste(&self) -> bool {
        self.parser
            .lock()
            .map(|p| p.screen().bracketed_paste())
            .unwrap_or(false)
    }

    pub fn title(&self) -> String {
        self.parser
            .lock()
            .map(|p| p.callbacks().title.clone())
            .unwrap_or_default()
    }

    /// Take (and clear) the "program rang the bell" flag.
    pub fn take_bell(&self) -> bool {
        self.parser
            .lock()
            .map(|mut p| std::mem::take(&mut p.callbacks_mut().bell))
            .unwrap_or(false)
    }

    /// When the process was started.
    pub fn started(&self) -> Instant {
        self.epoch
    }

    /// Whether this session's own child process has exited. An exit event for
    /// the tab may come from a previous session that was replaced (restart).
    pub fn child_has_exited(&self) -> bool {
        self.child_exited.load(Ordering::Acquire)
    }

    /// The process aiparty started in this terminal.
    pub fn child_pid(&self) -> Option<u32> {
        self.child_pid
    }

    /// The directory the tab's process (usually the shell) is in now.
    pub fn current_dir(&self) -> Option<PathBuf> {
        #[cfg(target_os = "linux")]
        if let Some(pid) = self.child_pid {
            if let Ok(p) = std::fs::read_link(format!("/proc/{pid}/cwd")) {
                return Some(p);
            }
        }
        let p = self.parser.lock().unwrap_or_else(|e| e.into_inner());
        p.callbacks().cwd.clone()
    }

    /// The program running in the foreground of this terminal (its process
    /// group id and name), e.g. `(1234, "claude")` after typing `claude` in a shell.
    pub fn foreground_command(&self) -> Option<(i32, String)> {
        let pid = self.master.process_group_leader()?;
        let name = foreground_name(pid)?;
        Some((pid, name))
    }

    /// The live screen's text, even while the user has scrolled back.
    pub fn live_screen_text(&self) -> String {
        let Ok(mut p) = self.parser.lock() else {
            return String::new();
        };
        let offset = p.screen().scrollback();
        if offset == 0 {
            return p.screen().contents();
        }
        p.screen_mut().set_scrollback(0);
        let text = p.screen().contents();
        p.screen_mut().set_scrollback(offset);
        text
    }

    /// The live screen's text with up to `max_rows` rows of scrollback above
    /// it, so text taller than the screen can be read whole.
    pub fn recent_text(&self, max_rows: usize) -> String {
        let Ok(mut p) = self.parser.lock() else {
            return String::new();
        };
        let offset = p.screen().scrollback();
        p.screen_mut().set_scrollback(usize::MAX);
        let mut pos = p.screen().scrollback().min(max_rows);
        let (rows, cols) = p.screen().size();
        let (rows, cols) = (u16::from(rows) as usize, u16::from(cols));
        let mut out = String::new();
        let take = |p: &Parser, n: usize, out: &mut String| {
            let s = p.screen();
            for (r, text) in s.rows(0, cols).enumerate().take(n) {
                out.push_str(text.trim_end());
                if !s.row_wrapped(r as u16) {
                    out.push('\n');
                }
            }
        };
        // Pages from the oldest rows down; each takes only rows above the next.
        while pos > 0 {
            p.screen_mut().set_scrollback(pos);
            let n = pos.min(rows);
            take(&p, n, &mut out);
            pos -= n;
        }
        p.screen_mut().set_scrollback(0);
        take(&p, rows, &mut out);
        p.screen_mut().set_scrollback(offset);
        out
    }

    /// The last `n` non-blank lines of the live screen.
    pub fn tail_text(&self, n: usize) -> String {
        let contents = self.live_screen_text();
        let lines: Vec<&str> = contents.lines().filter(|l| !l.trim().is_empty()).collect();
        lines[lines.len().saturating_sub(n)..].join("\n")
    }

    pub fn scrollback(&self) -> usize {
        self.parser.lock().map(|p| p.screen().scrollback()).unwrap_or(0)
    }

    pub fn set_scrollback(&self, rows: usize) {
        if let Ok(mut p) = self.parser.lock() {
            p.screen_mut().set_scrollback(rows);
        }
    }

    pub fn kill(&mut self) {
        if !self.exited {
            let _ = self.killer.kill();
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(target_os = "linux")]
fn foreground_name(pid: i32) -> Option<String> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let args: Vec<String> = raw
        .split(|b| *b == 0)
        .filter(|a| !a.is_empty())
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    program_name(&args).or_else(|| {
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .ok()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
    })
}

#[cfg(not(target_os = "linux"))]
fn foreground_name(_pid: i32) -> Option<String> {
    None
}

const INTERPRETERS: &[&str] = &["node", "bun", "deno", "python", "python3", "sh", "bash", "dash", "zsh"];

fn basename(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or(s)
}

/// The program a command line runs: argv[0], or for interpreters the script
/// (`node /x/claude.js` -> `claude`, `python3 -m aider` -> `aider`).
pub fn program_name(args: &[String]) -> Option<String> {
    let first = basename(args.first()?);
    if !INTERPRETERS.contains(&first) {
        return Some(first.to_string());
    }
    match args[1..].iter().find(|a| !a.starts_with('-')) {
        Some(script) => {
            let b = basename(script);
            let stem = b.split('.').next().unwrap_or(b);
            Some(if stem == "cli" || stem == "index" || stem == "main" {
                // e.g. node .../claude-code/cli.js -> look at the folder name
                let dir = script.trim_end_matches(b).trim_end_matches('/');
                basename(dir).trim_start_matches('@').to_string()
            } else {
                stem.to_string()
            })
        }
        None => Some(first.to_string()),
    }
}

#[cfg(test)]
mod name_tests {
    use super::program_name;

    fn v(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    #[test]
    fn program_names() {
        assert_eq!(program_name(&v("/home/u/.local/bin/claude --foo")).unwrap(), "claude");
        assert_eq!(program_name(&v("node /x/bin/codex.js")).unwrap(), "codex");
        assert_eq!(program_name(&v("python3 -m aider")).unwrap(), "aider");
        assert_eq!(program_name(&v("/bin/sh /tmp/fakeagent")).unwrap(), "fakeagent");
        assert_eq!(program_name(&v("-zsh")).unwrap(), "-zsh");
        assert_eq!(program_name(&v("zsh -l")).unwrap(), "zsh");
        assert_eq!(
            program_name(&v("node /lib/node_modules/claude-code/cli.js")).unwrap(),
            "claude-code"
        );
        assert!(program_name(&[]).is_none());
    }
}

/// Parse an OSC 7 `file://host/path` URL into a local directory.
pub fn parse_osc7(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(b) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let p = PathBuf::from(String::from_utf8(out).ok()?);
    p.is_absolute().then_some(p)
}

#[cfg(test)]
mod osc7_tests {
    use super::parse_osc7;
    use std::path::PathBuf;

    #[test]
    fn parses_osc7() {
        assert_eq!(
            parse_osc7("file://host/home/u/my%20dir"),
            Some(PathBuf::from("/home/u/my dir"))
        );
        assert_eq!(parse_osc7("file:///tmp"), Some(PathBuf::from("/tmp")));
        assert_eq!(parse_osc7("file://h/a%2"), Some(PathBuf::from("/a%2")));
        assert_eq!(parse_osc7("http://x/y"), None);
        assert_eq!(parse_osc7("file://hostonly"), None);
    }
}
