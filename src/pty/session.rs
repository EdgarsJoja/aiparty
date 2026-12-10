//! One child process in a pseudo-terminal, with a vt100 parser fed by a
//! background reader thread.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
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
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    pub parser: Arc<Mutex<Parser>>,
    /// Milliseconds since `epoch` of the last output chunk.
    last_output_ms: Arc<AtomicU64>,
    /// Set by the reader when an output event is in flight; cleared by the app.
    pending: Arc<AtomicBool>,
    epoch: Instant,
    pub exited: bool,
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
        let mut reader = pair.master.try_clone_reader().map_err(|e| eyre!("pty reader: {e}"))?;
        let writer = Arc::new(Mutex::new(
            pair.master.take_writer().map_err(|e| eyre!("pty writer: {e}"))?,
        ));

        let callbacks = TermCallbacks {
            title: String::new(),
            replies: vec![],
            bell: false,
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
        let last_output_ms = Arc::new(AtomicU64::new(0));
        let pending = Arc::new(AtomicBool::new(false));

        {
            let parser = parser.clone();
            let writer = writer.clone();
            let last = last_output_ms.clone();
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
                                if let Ok(mut w) = writer.lock() {
                                    let _ = w.write_all(&replies);
                                    let _ = w.flush();
                                }
                            }
                            last.store(epoch.elapsed().as_millis() as u64, Ordering::Relaxed);
                            if !pending.swap(true, Ordering::AcqRel) && tx.send(AppEvent::PtyOutput(id)).is_err() {
                                break;
                            }
                        }
                    }
                }
            })?;
        }

        thread::Builder::new().name(format!("pty-wait-{id}")).spawn(move || {
            let code = match child.wait() {
                Ok(status) => status.exit_code() as i32,
                Err(_) => -1,
            };
            let _ = tx.send(AppEvent::PtyExit(id, code));
        })?;

        Ok(PtySession {
            master: pair.master,
            writer,
            killer,
            parser,
            last_output_ms,
            pending,
            epoch,
            exited: false,
        })
    }

    pub fn write(&self, bytes: &[u8]) {
        if self.exited || bytes.is_empty() {
            return;
        }
        if let Ok(mut w) = self.writer.lock() {
            if let Err(e) = w.write_all(bytes).and_then(|_| w.flush()) {
                tracing::debug!("pty write failed: {e}");
            }
        }
    }

    pub fn resize(&self, rows: u16, cols: u16) {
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
        match self.last_output_ms.load(Ordering::Relaxed) {
            0 => None,
            ms => Some(self.epoch + std::time::Duration::from_millis(ms)),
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

    /// The last `n` non-blank lines of the visible screen.
    pub fn tail_text(&self, n: usize) -> String {
        let Ok(p) = self.parser.lock() else {
            return String::new();
        };
        let contents = p.screen().contents();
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
