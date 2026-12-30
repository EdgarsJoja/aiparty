//! End-to-end tests: run the real binary in a pseudo-terminal, send keys,
//! and inspect the rendered screen. Config/state go to a temp directory.
#![cfg(unix)]

use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

const ROWS: u16 = 32;
const COLS: u16 = 120;
/// The screen row of the tab bar: the last one of the logo header.
const TAB_ROW: u16 = 2;

struct Harness {
    parser: Arc<Mutex<vt100::Parser>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Box<dyn Child + Send + Sync>,
    master: Arc<Mutex<Box<dyn MasterPty + Send>>>,
    dir: PathBuf,
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("aiparty-e2e-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

impl Harness {
    fn start(dir: &std::path::Path, args: &[&str]) -> Harness {
        Harness::start_in(dir, dir, args)
    }

    /// Like `start`, but launched from `cwd` (config/state still under `dir`).
    fn start_in(dir: &std::path::Path, cwd: &std::path::Path, args: &[&str]) -> Harness {
        Harness::start_with(dir, cwd, args, &[])
    }

    /// Like `start_in`, with extra environment variables.
    fn start_with(dir: &std::path::Path, cwd: &std::path::Path, args: &[&str], env: &[(&str, &str)]) -> Harness {
        // A config file: not a first run (that opens on the welcome screen).
        let cfg = dir.join("cfg/aiparty/config.toml");
        if !cfg.exists() && !env.iter().any(|(k, _)| *k == "AIPARTY_E2E_FIRST_RUN") {
            std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
            std::fs::write(&cfg, "").unwrap();
        }
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: ROWS,
                cols: COLS,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_aiparty"));
        cmd.args(args);
        cmd.cwd(cwd);
        cmd.env("XDG_CONFIG_HOME", dir.join("cfg"));
        cmd.env("XDG_DATA_HOME", dir.join("data"));
        cmd.env("XDG_STATE_HOME", dir.join("state"));
        cmd.env("SHELL", "/bin/sh");
        cmd.env("TERM", "xterm-256color");
        for (k, v) in env {
            cmd.env(k, v);
        }
        let child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);
        let parser = Arc::new(Mutex::new(vt100::Parser::new(
            NonZeroU16::new(ROWS).unwrap(),
            NonZeroU16::new(COLS).unwrap(),
            0,
        )));
        let writer = Arc::new(Mutex::new(pair.master.take_writer().unwrap()));
        let mut reader = pair.master.try_clone_reader().unwrap();
        let master = Arc::new(Mutex::new(pair.master));
        {
            let parser = parser.clone();
            let writer = writer.clone();
            let master = master.clone();
            std::thread::spawn(move || {
                let _master = master; // keep the pty open
                let mut buf = [0u8; 8192];
                while let Ok(n) = reader.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let chunk = &buf[..n];
                    // Answer device-attribute queries so startup isn't delayed.
                    if chunk.windows(3).any(|w| w == b"\x1b[c") {
                        let _ = writer.lock().unwrap().write_all(b"\x1b[?62c");
                    }
                    parser.lock().unwrap().process(chunk);
                }
            });
        }
        let h = Harness {
            parser,
            writer,
            child,
            master,
            dir: dir.to_path_buf(),
        };
        h.wait_for("NORMAL", 10);
        h
    }

    fn send(&self, bytes: &[u8]) {
        let mut w = self.writer.lock().unwrap();
        w.write_all(bytes).unwrap();
        w.flush().unwrap();
        drop(w);
        std::thread::sleep(Duration::from_millis(150));
    }

    fn text(&self, s: &str) {
        self.send(s.as_bytes());
    }

    /// Resize the terminal aiparty runs in.
    fn resize(&self, rows: u16, cols: u16) {
        self.master
            .lock()
            .unwrap()
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        self.parser
            .lock()
            .unwrap()
            .set_size(NonZeroU16::new(rows).unwrap(), NonZeroU16::new(cols).unwrap());
        std::thread::sleep(Duration::from_millis(150));
    }

    fn screen(&self) -> String {
        self.parser.lock().unwrap().screen().contents()
    }

    fn wait_for(&self, needle: &str, secs: u64) {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            if self.screen().contains(needle) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("timed out waiting for {needle:?}; screen:\n{}", self.screen());
    }

    fn wait_gone(&self, needle: &str, secs: u64) {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            if !self.screen().contains(needle) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("{needle:?} still on screen:\n{}", self.screen());
    }

    /// Save the screen, cell by cell, as JSON (rendered to PNG by scripts/render_screenshots.py).
    fn dump_cells(&self, path: &std::path::Path) {
        let parser = self.parser.lock().unwrap();
        let screen = parser.screen();
        let color = |c: vt100::Color| match c {
            vt100::Color::Default => serde_json::Value::Null,
            vt100::Color::Idx(i) => serde_json::json!(i),
            vt100::Color::Rgb(r, g, b) => serde_json::json!(format!("#{r:02x}{g:02x}{b:02x}")),
        };
        let rows: Vec<Vec<serde_json::Value>> = (0..ROWS)
            .map(|r| {
                (0..COLS)
                    .map(|c| match screen.cell(r, c) {
                        Some(cell) => serde_json::json!({
                            "ch": if cell.is_wide_continuation() { "" } else { cell.contents() },
                            "wide": cell.is_wide(),
                            "fg": color(cell.fgcolor()),
                            "bg": color(cell.bgcolor()),
                            "bold": cell.bold(),
                            "italic": cell.italic(),
                            "underline": cell.underline(),
                            "inverse": cell.inverse(),
                        }),
                        None => serde_json::json!({"ch": " "}),
                    })
                    .collect()
            })
            .collect();
        let doc = serde_json::json!({ "rows": ROWS, "cols": COLS, "cells": rows });
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, serde_json::to_string(&doc).unwrap()).unwrap();
    }

    fn config(&self) -> String {
        std::fs::read_to_string(self.dir.join("cfg/aiparty/config.toml")).unwrap_or_default()
    }

    /// Wait until the saved config satisfies `ok` (aiparty writes it asynchronously).
    fn wait_config(&self, what: &str, ok: impl Fn(&str) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if ok(&self.config()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("config never had {what}:\n{}", self.config());
    }

    fn quit(mut self) {
        self.send(b"\x1bq"); // Alt+Q
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut confirmed = false;
        while Instant::now() < deadline {
            // The question may take a moment to show on a busy machine.
            if !confirmed && self.screen().contains("Quit aiparty?") {
                confirmed = true;
                self.send(b"y");
            }
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        panic!("aiparty did not quit");
    }
}

const ALT_RIGHT: &[u8] = b"\x1b[1;3C";
const ALT_LEFT: &[u8] = b"\x1b[1;3D";
const ESC: &[u8] = b"\x1b";
const ENTER: &[u8] = b"\r";
const DOWN: &[u8] = b"\x1b[B";
const PAGE_UP: &[u8] = b"\x1b[5~";
const PAGE_DOWN: &[u8] = b"\x1b[6~";
const RIGHT: &[u8] = b"\x1b[C";

#[test]
fn tabs_workspaces_and_persistence() {
    let dir = temp_dir("tabs");
    let h = Harness::start(&dir, &[]);
    h.wait_for(" default ", 5);

    // The shell runs and echoes output.
    h.text("echo hel''lo-aiparty\r");
    h.wait_for("hello-aiparty", 5);

    // New tab via the profile picker.
    h.send(b"\x1bt"); // Alt+T
    h.wait_for("New tab", 3);
    h.text("shell");
    h.send(ENTER);
    h.wait_gone("New tab", 3);
    h.wait_for(" 2 ", 3);
    h.wait_gone("hello-aiparty", 3); // second tab is a fresh shell

    // Alt+Left/Right switch tabs.
    h.send(ALT_LEFT);
    h.wait_for("hello-aiparty", 3);
    h.send(ALT_RIGHT);
    h.wait_gone("hello-aiparty", 3);

    // Rename the tab.
    h.send(b"\x1br"); // Alt+R
    h.wait_for("Rename tab", 3);
    h.send(b"\x15"); // Ctrl+U clears
    h.text("builder");
    h.send(ENTER);
    h.wait_for(" builder ", 3);

    // Workspace manager -> new workspace.
    h.send(b"\x1bm"); // Alt+M
    h.wait_for("Workspaces", 3);
    h.text("n");
    h.wait_for("New workspace", 3);
    h.text("proj2");
    h.send(ENTER);
    h.wait_gone("New workspace", 3);
    h.wait_for(" proj2 ", 3);
    h.wait_for("2/2", 3);

    // Alt+Up goes back to the first workspace.
    h.send(b"\x1b[1;3A");
    h.wait_for("1/2", 3);
    h.wait_for(" builder ", 3);

    // Manager filter + help overlay.
    h.send(b"\x1bm");
    h.text("/proj");
    h.wait_for("proj2", 3);
    h.send(ESC);
    h.send(ESC);
    h.wait_gone("Preview", 3);
    h.send(b"\x1b?");
    h.wait_for("Keyboard shortcuts", 3);
    h.send(ESC);
    h.wait_gone("Keyboard shortcuts", 3);

    h.quit();

    // State was saved and restores on the next start.
    let state = std::fs::read_to_string(dir.join("data/aiparty/state.json")).unwrap();
    assert!(state.contains("proj2") && state.contains("builder"), "{state}");
    let h = Harness::start(&dir, &[]);
    h.wait_for(" builder ", 5);
    h.send(b"\x1bm");
    h.wait_for("proj2", 3);
    h.send(ESC);
    h.wait_gone("Preview", 3);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tab_bar_shows_working_time_and_other_workspaces() {
    let dir = temp_dir("tabbar");
    let h = Harness::start(&dir, &[]);
    h.wait_for(" default ", 5);
    let top = |h: &Harness| h.screen().lines().nth(TAB_ROW as usize).unwrap_or_default().to_string();

    // A tab that keeps working shows for how long (from 10 s on).
    h.text("while :; do echo tick; sleep 0.3; done\r");
    let deadline = Instant::now() + Duration::from_secs(15);
    let timed = |l: &str| {
        l.split_once(" shell ")
            .is_some_and(|(_, rest)| rest.trim_start().starts_with(|c: char| c.is_ascii_digit()) && rest.contains("s "))
    };
    while !timed(&top(&h)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(timed(&top(&h)), "{}", h.screen());
    h.send(b"\x03");

    // A second workspace whose tab wants you (here: rings the bell) while
    // you're elsewhere is named at the right of the tab bar.
    h.send(b"\x1bm");
    h.wait_for("Workspaces", 3);
    h.text("n");
    h.wait_for("New workspace", 3);
    h.text("proj2");
    h.send(ENTER);
    h.wait_gone("New workspace", 3);
    h.wait_for("2/2", 3);
    h.text("sleep 2; echo late-$((3*4)); printf '\\a'\r");
    h.send(b"\x1b[1;3A"); // Alt+Up
    h.wait_for("1/2", 3);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !top(&h).contains("! proj2  1/2") && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(top(&h).contains("! proj2  1/2"), "{}", h.screen());

    // Seen: the name goes away.
    h.send(b"\x1b[1;3B"); // Alt+Down
    h.wait_for("late-12", 3);
    h.send(b"\x1b[1;3A");
    h.wait_for("1/2", 3);
    assert!(!top(&h).contains("proj2"), "{}", h.screen());

    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tabs_message_each_other() {
    let dir = temp_dir("messaging");
    let h = Harness::start(&dir, &[]);
    h.wait_for(" default ", 5);

    // A second shell tab, then back to the first.
    h.send(b"\x1bt");
    h.wait_for("New tab", 3);
    h.text("shell");
    h.send(ENTER);
    h.wait_gone("New tab", 3);
    h.send(ALT_LEFT);

    // The CLI is on PATH inside tabs and sees the workspace.
    h.text("aiparty tabs\r");
    h.wait_for("← you", 5);
    h.wait_for("workspace \"default\"", 3);

    // Send a command to tab 2; it runs there once tab 2 is idle.
    // ($((…)) only expands in the receiving shell, so "hi-42" proves delivery.)
    h.text("aiparty send 2 'echo hi-$((40+2))'\r");
    h.wait_for("queued", 3);
    h.send(ALT_RIGHT);
    h.wait_for("hi-42", 10);

    // Shared notes.
    h.text("aiparty note set spec use-v2-api\r");
    h.wait_for("saved note", 3);
    h.send(ALT_LEFT);
    h.text("clear; aiparty note get spec\r");
    h.wait_for("use-v2-api", 3);

    // Workspace override: agent messages need approval.
    h.send(b"\x1bm");
    h.wait_for("Workspaces", 3);
    h.text("e");
    h.wait_for("Edit workspace", 3);
    h.send(DOWN);
    h.send(DOWN);
    h.send(DOWN);
    h.text(" ");
    h.wait_for("always", 3);
    h.send(ENTER);
    h.wait_gone("Edit workspace", 3);
    h.send(ESC);
    h.wait_gone("Preview", 3);

    h.text("aiparty send 2 'echo ok-$((6*7))'\r");
    h.wait_for("waiting for the user's approval", 3);
    h.wait_for("1 to approve", 3);
    h.wait_for("✉1", 3);
    h.send(b"\x1bb"); // Alt+B
    h.wait_for("Message board", 3);
    h.wait_for("1 to approve", 3);
    h.text("a");
    h.send(ESC);
    h.wait_gone("Message board", 3);
    h.send(ALT_RIGHT);
    h.wait_for("ok-42", 10);

    // `aiparty wait` returns once the other tab is idle.
    h.send(ALT_LEFT);
    h.text("clear; aiparty wait 2 && echo waited-$((1+1))\r");
    h.wait_for("waited-2", 10);

    // The compose dialog (user messages never need approval).
    h.send(b"\x1bx"); // Alt+X
    h.wait_for("Send to tabs", 3);
    h.text("echo composed-$((3+4))");
    h.send(ENTER);
    h.wait_gone("Send to tabs", 3);
    h.send(ALT_RIGHT);
    h.wait_for("composed-7", 10);

    h.quit();
    let state = std::fs::read_to_string(dir.join("data/aiparty/state.json")).unwrap();
    assert!(
        state.contains("use-v2-api") && state.contains("\"approval\": true"),
        "{state}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn message_board_scrolls_long_messages() {
    let dir = temp_dir("board-scroll");
    let h = Harness::start(&dir, &[]);
    h.wait_for(" default ", 5);
    h.send(b"\x1bt");
    h.wait_for("New tab", 3);
    h.text("shell");
    h.send(ENTER);
    h.wait_gone("New tab", 3);
    h.send(ALT_LEFT);

    // Markers are built by the shell, so they only show up in the board.
    // First a message with many lines, then one line that only overflows by wrapping.
    h.text("aiparty send 2 \"$(echo ': top'-mark; seq -f ': line %g' 60; echo ': end'-mark)\"; clear\r");
    h.wait_gone("seq -f", 5);
    h.send(b"\x1bb"); // Alt+B
    h.wait_for("Message board", 3);
    h.wait_for(": line 3", 3);
    h.wait_for("Message · 1–", 3);
    assert!(!h.screen().contains(": end-mark"), "{}", h.screen());

    h.send(PAGE_DOWN);
    h.wait_gone("Message · 1–", 3);
    // Going past the end stops there: one PgUp leaves it again.
    for _ in 0..12 {
        h.send(PAGE_DOWN);
    }
    h.wait_for(": end-mark", 3);
    h.send(PAGE_UP);
    h.wait_gone(": end-mark", 3);
    for _ in 0..12 {
        h.send(PAGE_UP);
    }
    h.wait_for("Message · 1–", 3);
    h.send(b"\x1b[1;2B"); // Shift+Down
    h.wait_for("Message · 2–", 3);
    h.send(b"\x1b[1;2A"); // Shift+Up
    h.wait_for("Message · 1–", 3);

    // A message that arrives meanwhile doesn't replace the one being read.
    h.send(ESC);
    h.wait_gone("Message board", 3);
    h.text("(sleep 3; aiparty send 2 \": $(printf 'word %.0s' $(seq 400)) wrap\"-end) >/dev/null & clear\r");
    h.send(b"\x1bb");
    h.wait_for("Messages (1)", 3);
    for _ in 0..12 {
        h.send(PAGE_DOWN);
    }
    h.wait_for(": end-mark", 3);
    h.wait_for("Messages (2)", 10);
    assert!(h.screen().contains(": end-mark"), "{}", h.screen());

    // Selecting the new one starts at its top.
    h.send(b"\x1b[A");
    h.wait_for("Message · 1–", 3);
    assert!(!h.screen().contains("wrap-end"), "{}", h.screen());
    for _ in 0..12 {
        h.send(PAGE_DOWN);
    }
    h.wait_for("wrap-end", 3);

    // Growing and shrinking the terminal keeps the pane filled.
    h.resize(50, COLS);
    h.wait_for("wrap-end", 3);
    h.resize(ROWS, COLS);
    h.wait_for("word word", 3);

    h.send(ESC);
    h.wait_gone("Message board", 3);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn agent_started_from_shell_is_detected() {
    let dir = temp_dir("detect");
    // A fake "agent": prints every line it reads.
    let agent = dir.join("fakeagent");
    std::fs::write(
        &agent,
        "#!/bin/sh\nwhile IFS= read -r line; do echo \"got: $line\"; done\n",
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(dir.join("cfg/aiparty")).unwrap();
    std::fs::write(
        dir.join("cfg/aiparty/config.toml"),
        format!(
            "[[profile]]\nname = \"shell\"\ncommand = \"\"\n\n[[profile]]\nname = \"fake\"\ncommand = \"{}\"\nicon = \"F\"\nbriefing = \"first-message\"\n",
            agent.display()
        ),
    )
    .unwrap();
    let h = Harness::start(&dir, &[]);
    h.wait_for(" default ", 5);
    h.send(b"\x1bt");
    h.wait_for("New tab", 3);
    h.text("shell");
    h.send(ENTER);
    h.wait_gone("New tab", 3);
    h.send(ALT_LEFT);

    // Start the agent by hand in the shell tab: it is recognised and briefed.
    h.text("./fakeagent\r");
    h.wait_for("shell → fake", 5);
    // (A line near the end: the first ones may have scrolled away.)
    h.wait_for("got: - aiparty messages", 10);

    // Messages to it now carry the header.
    h.send(ALT_RIGHT);
    h.text("aiparty send 1 ping-1\r");
    h.wait_for("queued", 3);
    h.send(ALT_LEFT);
    h.wait_for("got: [aiparty] Message from", 10);
    h.wait_for("got: ping-1", 3);

    // After the agent exits, the tab is a plain shell again.
    h.send(b"\x04"); // Ctrl+D ends the agent
    h.wait_gone("shell → fake", 5);
    h.send(ALT_RIGHT);
    h.text("aiparty send 1 'echo back-$((2+3))'\r");
    h.send(ALT_LEFT);
    h.wait_for("back-5", 10);
    assert!(!h.screen().contains("got: echo back"), "{}", h.screen());

    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn workspaces_start_lazily_and_launch_dir_picks_one() {
    let dir = temp_dir("lazy");
    let (a, b) = (dir.join("a"), dir.join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::create_dir_all(dir.join("cfg/aiparty")).unwrap();
    // A shell that leaves a marker in its directory when it starts.
    std::fs::write(
        dir.join("cfg/aiparty/config.toml"),
        "[[profile]]\nname = \"marker\"\ncommand = \"/bin/sh\"\nargs = [\"-c\", \"touch started; exec /bin/sh\"]\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("data/aiparty")).unwrap();
    let ws = |name: &str, d: &PathBuf| {
        format!(
            r#"{{"name":"{name}","root_dir":"{d}","active_tab":0,"tabs":[{{"title":"t-{name}","profile":"marker","cwd":"{d}"}}]}}"#,
            d = d.display()
        )
    };
    std::fs::write(
        dir.join("data/aiparty/state.json"),
        format!(
            r#"{{"active_workspace":0,"workspaces":[{},{}]}}"#,
            ws("alpha", &a),
            ws("beta", &b)
        ),
    )
    .unwrap();

    // Launched in b: beta opens (not the saved alpha), and only its tab starts.
    let h = Harness::start_in(&dir, &b, &[]);
    h.wait_for(" beta ", 5);
    h.wait_for("2/2", 3);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !b.join("started").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(b.join("started").exists());
    std::thread::sleep(Duration::from_millis(300));
    assert!(!a.join("started").exists(), "alpha started before it was opened");

    // Opening alpha starts its tab.
    h.send(b"\x1b[1;3A"); // Alt+Up
    h.wait_for("1/2", 3);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !a.join("started").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(a.join("started").exists(), "alpha did not start when opened");
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stopped_workspace_keeps_tabs_and_stays_stopped() {
    let dir = temp_dir("stop");
    let a = dir.join("a");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(dir.join("cfg/aiparty")).unwrap();
    // A shell that writes its pid to its directory when it starts.
    std::fs::write(
        dir.join("cfg/aiparty/config.toml"),
        "[[profile]]\nname = \"marker\"\ncommand = \"/bin/sh\"\nargs = [\"-c\", \"echo $$ > pid; exec /bin/sh\"]\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("data/aiparty")).unwrap();
    std::fs::write(
        dir.join("data/aiparty/state.json"),
        format!(
            r#"{{"active_workspace":0,"workspaces":[{{"name":"alpha","root_dir":"{d}","active_tab":0,"tabs":[{{"title":"t-alpha","profile":"marker","cwd":"{d}"}}]}}]}}"#,
            d = a.display()
        ),
    )
    .unwrap();
    let wait_pid = || {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(p) = std::fs::read_to_string(a.join("pid"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
            {
                return p;
            }
            assert!(Instant::now() < deadline, "tab did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let alive = |pid: u32| std::path::Path::new(&format!("/proc/{pid}")).exists();

    let h = Harness::start(&dir, &[]);
    let pid = wait_pid();
    assert!(alive(pid));

    // Manager -> s -> confirm stops the process; the tab stays.
    h.send(b"\x1bm"); // Alt+M
    h.wait_for("Workspaces", 3);
    h.text("s");
    h.wait_for("Stop workspace", 3);
    h.text("y");
    h.wait_for("stopped", 3);
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(pid), "process still running after stop");
    h.send(ESC);
    h.wait_for("Enter start", 3);
    h.wait_for("t-alpha", 3);

    // It does not start on its own.
    std::fs::remove_file(a.join("pid")).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(!a.join("pid").exists(), "stopped tab restarted by itself");

    // Enter starts it.
    h.send(ENTER);
    let pid = wait_pid();
    assert!(alive(pid));
    h.wait_gone("Enter start", 3);

    // Stopped state survives a restart of aiparty.
    h.send(b"\x1bm");
    h.wait_for("Workspaces", 3);
    h.text("s");
    h.wait_for("Stop workspace", 3);
    h.text("y");
    h.send(ESC);
    h.wait_for("Enter start", 3);
    h.quit();
    std::fs::remove_file(a.join("pid")).unwrap();
    let h = Harness::start(&dir, &[]);
    h.wait_for("Enter start", 5);
    std::thread::sleep(Duration::from_millis(500));
    assert!(!a.join("pid").exists(), "stopped tab started after relaunch");

    // `s` on a stopped workspace starts it again.
    h.send(b"\x1bm");
    h.wait_for("Workspaces", 3);
    h.text("s");
    wait_pid();
    h.send(ESC);
    h.wait_gone("Workspaces", 3);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stop_tab_kills_only_the_current_tab() {
    let dir = temp_dir("stop-tab");
    std::fs::create_dir_all(dir.join("data/aiparty")).unwrap();
    let d = dir.display();
    let tab = |t: &str| format!(r#"{{"title":"{t}","profile":"shell","cwd":"{d}"}}"#);
    std::fs::write(
        dir.join("data/aiparty/state.json"),
        format!(
            r#"{{"active_workspace":0,"workspaces":[{{"name":"alpha","root_dir":"{d}","active_tab":0,"tabs":[{},{}]}}]}}"#,
            tab("first-tab"),
            tab("second-tab")
        ),
    )
    .unwrap();
    let pid_of = |h: &Harness, file: &str| {
        h.text(&format!("echo $$ > {file}.tmp; mv {file}.tmp {file}\r"));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(s) = std::fs::read_to_string(dir.join(file)) {
                return s.trim().to_string();
            }
            assert!(Instant::now() < deadline, "no pid; screen:\n{}", h.screen());
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let alive = |pid: &str| std::path::Path::new("/proc").join(pid).exists();

    let h = Harness::start(&dir, &[]);
    let first = pid_of(&h, "first");
    h.send(ALT_RIGHT);
    let second = pid_of(&h, "second");
    h.send(ALT_LEFT);

    // Declining keeps the process.
    h.send(b"\x1bk"); // Alt+K
    h.wait_for("Stop 'first-tab'?", 3);
    h.text("n");
    h.wait_gone("Stop 'first-tab'?", 3);
    assert!(alive(&first));

    h.send(b"\x1bk");
    h.wait_for("Stop 'first-tab'?", 3);
    h.text("y");
    h.wait_for("Enter start", 3);
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(&first) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(&first), "process still running after stop");
    assert!(alive(&second), "the other tab was stopped too");
    h.wait_for("first-tab", 3);

    // Nothing left to stop, and Enter starts it again.
    h.send(b"\x1bk");
    h.wait_for("Nothing to stop", 3);
    h.send(ENTER);
    h.wait_gone("Enter start", 3);
    assert_ne!(pid_of(&h, "again"), first);

    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn overview_shows_every_tab_and_opens_one() {
    let dir = temp_dir("overview");
    std::fs::create_dir_all(dir.join("data/aiparty")).unwrap();
    let d = dir.display();
    let tab = |t: &str| format!(r#"{{"title":"{t}","profile":"shell","cwd":"{d}"}}"#);
    std::fs::write(
        dir.join("data/aiparty/state.json"),
        format!(
            r#"{{"active_workspace":0,"workspaces":[{{"name":"alpha","root_dir":"{d}","active_tab":0,"tabs":[{},{}]}},{{"name":"beta","root_dir":"{d}","active_tab":0,"tabs":[{}]}}]}}"#,
            tab("first-tab"),
            tab("second-tab"),
            tab("third-tab")
        ),
    )
    .unwrap();
    let h = Harness::start(&dir, &[]);
    h.wait_for(" alpha ", 5);
    h.text("echo thumb-$((6*7))\r");
    h.wait_for("thumb-42", 3);

    // Every tab of every workspace; beta's tabs haven't started.
    h.send(b"\x1bo"); // Alt+O
    h.wait_for("Overview", 3);
    for t in ["first-tab", "second-tab", "third-tab", "not started"] {
        h.wait_for(t, 3);
    }
    // The thumbnail shows the tab's latest output.
    h.wait_for("│thumb-42", 3);

    // `w`: only the current workspace.
    h.text("w");
    h.wait_gone("third-tab", 3);
    h.text("w");
    h.wait_for("third-tab", 3);

    // Move to the second tab and open it.
    h.send(RIGHT);
    h.send(ENTER);
    h.wait_gone("Overview", 3);
    let title_row = h
        .screen()
        .lines()
        .nth(TAB_ROW as usize + 1)
        .unwrap_or_default()
        .to_string();
    assert!(title_row.contains("second-tab"), "{}", h.screen());
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tab_remembers_its_directory() {
    let dir = temp_dir("cwd");
    let h = Harness::start(&dir, &[]);
    h.wait_for(" default ", 5);
    h.text("mkdir -p sub/deeper && cd sub/deeper\r");
    // The status bar follows the shell.
    h.wait_for("sub/deeper │", 5);
    // The new-tab dialog suggests it.
    h.send(b"\x1bt");
    h.wait_for("New tab", 3);
    assert!(h.screen().contains("sub/deeper"), "{}", h.screen());
    h.send(ESC);
    h.wait_gone("New tab", 3);
    h.text("cd ..\r"); // quit right after: the last cd must still be saved
    h.quit();
    let state = std::fs::read_to_string(dir.join("data/aiparty/state.json")).unwrap();
    assert!(state.contains("sub\"") && !state.contains("deeper"), "{state}");

    // Restored tabs start where they were.
    let h = Harness::start(&dir, &[]);
    h.text("pwd\r");
    h.wait_for("/sub", 5);
    assert!(
        h.screen()
            .lines()
            .any(|l| l.trim_start_matches('│').trim_end_matches(['│', ' ']).ends_with("/sub")),
        "{}",
        h.screen()
    );
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn change_agent_and_sandbox_bridge() {
    let dir = temp_dir("bridge");
    // A fake sandboxed agent: no aiparty CLI, it just prints the lines it gets.
    let agent = dir.join("boxagent");
    std::fs::write(
        &agent,
        "#!/bin/sh\nstty -echo\nprintf 'bridge-key=%s\\n' \"$AIPARTY_BRIDGE_KEY\"\nwhile IFS= read -r line; do printf '%s\\n' \"$line\"; done\n",
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(dir.join("cfg/aiparty")).unwrap();
    std::fs::write(
        dir.join("cfg/aiparty/config.toml"),
        format!(
            "[[profile]]\nname = \"shell\"\ncommand = \"\"\n\n[[profile]]\nname = \"boxed\"\ncommand = \"{}\"\nsandboxed = true\n",
            agent.display()
        ),
    )
    .unwrap();
    let h = Harness::start(&dir, &[]);
    h.wait_for(" default ", 5);

    // Alt+A switches the running shell tab to the sandboxed agent.
    h.send(b"\x1ba");
    h.wait_for("Change agent", 3);
    h.text("boxed");
    h.send(ENTER);
    h.wait_for("Restart 'shell' as boxed?", 3);
    h.text("y");
    h.wait_gone("Change agent", 3);
    h.wait_for("│ boxed ", 5);
    let key = bridge_key(&h);
    let k = |t: &str| keyed(t, &key);
    // It is briefed with the block syntax (whose examples must not run).
    h.wait_for("Results arrive as messages", 10);

    // A second (shell) tab.
    h.send(b"\x1bt");
    h.wait_for("New tab", 3);
    h.text("shell");
    h.send(ENTER);
    h.wait_gone("New tab", 3);
    h.send(ALT_LEFT);

    // A block without the tab's key (a file or web page the agent shows) is
    // ignored; one with it is run by tab 2, exactly once.
    h.text("[[aiparty send 2]]\recho unkeyed-$((3*3))\r[[/aiparty]]\r");
    h.text(&k("[[aiparty send 2]]\recho sandbox-$((5*5))\r[[/aiparty]]\r"));
    h.send(ALT_RIGHT);
    h.wait_for("sandbox-25", 10);
    std::thread::sleep(Duration::from_millis(2500));
    let n = h.screen().lines().filter(|l| l.contains("sandbox-25")).count();
    assert_eq!(n, 1, "{}", h.screen());
    assert!(!h.screen().contains("unkeyed-9"), "{}", h.screen());

    // A query block gets its result typed back into the agent.
    h.send(ALT_LEFT);
    h.text(&k("[[aiparty tabs]]\r"));
    h.wait_for("[aiparty] Result of \"tabs\"", 10);
    h.wait_for("workspace \"default\"", 3);

    // A read runs once: the same block again (a redraw or a repeat) doesn't run,
    // a tagged repeat does. Blocks on the other tab's screen come back quoted,
    // so they don't run here.
    let results = |h: &Harness| h.screen().matches("Result of \"read 2 3").count();
    let wait_results = |h: &Harness, n: usize| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while results(h) < n && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    std::thread::sleep(Duration::from_millis(1500));
    h.text(&k("[[aiparty read 2 3]]\r"));
    wait_results(&h, 1);
    assert_eq!(results(&h), 1, "{}", h.screen());
    std::thread::sleep(Duration::from_millis(3500));
    h.text(&k("[[aiparty read 2 3]]\r"));
    std::thread::sleep(Duration::from_millis(5000));
    assert_eq!(results(&h), 1, "{}", h.screen());
    h.text(&k("[[aiparty read 2 3 #2]]\r"));
    wait_results(&h, 2);
    assert_eq!(results(&h), 2, "{}", h.screen());
    assert!(h.screen().contains("Result of \"read 2 3 #2\""), "{}", h.screen());

    // `send all` written on one line reaches the other tab. (Wait for the
    // Enter after the last result first, or the lines run together.)
    std::thread::sleep(Duration::from_millis(1500));
    h.text(&k("[[aiparty send all]] echo inline-$((6*7)) [[/aiparty]]\r"));
    h.send(ALT_RIGHT);
    h.wait_for("inline-42", 10);

    // A block taller than the screen still runs: it is read from scrollback.
    h.send(ALT_LEFT);
    let mut tall = k("[[aiparty send 2]]\r");
    for i in 0..ROWS * 2 {
        tall.push_str(&format!(": filler {i}\r"));
    }
    tall.push_str("echo tall-$((7*7))\r[[/aiparty]]\r");
    h.text(&tall);
    h.send(ALT_RIGHT);
    h.wait_for("tall-49", 15);

    h.quit();
    let state = std::fs::read_to_string(dir.join("data/aiparty/state.json")).unwrap();
    assert!(state.contains("\"profile\": \"boxed\""), "{state}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Write a fake agent (a python3 script) and a config with a `shell` profile
/// and `name` running it. None if there is no python3.
/// The bridge key a test agent printed as `bridge-key=<key>`.
fn bridge_key(h: &Harness) -> String {
    h.wait_for("bridge-key=", 10);
    let screen = h.screen();
    let at = screen.find("bridge-key=").unwrap() + "bridge-key=".len();
    let key: String = screen[at..].chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    assert_eq!(key.len(), 8, "{screen}");
    key
}

/// `[[aiparty …]]` markers as the tab with `key` must write them.
fn keyed(text: &str, key: &str) -> String {
    text.replace("[[aiparty ", &format!("[[aiparty:{key} "))
}

fn python_agent(dir: &std::path::Path, name: &str, script: &str, extra: &str) -> Option<()> {
    let ok = std::process::Command::new("python3")
        .arg("-c")
        .arg("")
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("skipped: python3 is not available");
        return None;
    }
    let agent = dir.join(name);
    std::fs::write(&agent, format!("#!/usr/bin/env python3\n{script}")).unwrap();
    std::fs::set_permissions(&agent, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(dir.join("cfg/aiparty")).unwrap();
    std::fs::write(
        dir.join("cfg/aiparty/config.toml"),
        format!(
            "[[profile]]\nname = \"shell\"\ncommand = \"\"\n\n[[profile]]\nname = \"{name}\"\ncommand = \"{}\"\nbriefing = \"none\"\n{extra}",
            agent.display()
        ),
    )
    .unwrap();
    Some(())
}

/// Switch the first tab to `agent` (Alt+A) and open a shell as tab 2 (shown).
fn agent_and_shell(h: &Harness, agent: &str, ready: &str) {
    h.wait_for(" default ", 5);
    h.send(b"\x1ba");
    h.wait_for("Change agent", 3);
    h.text(agent);
    h.send(ENTER);
    h.wait_for(&format!("Restart 'shell' as {agent}?"), 3);
    h.text("y");
    h.wait_gone("Change agent", 3);
    h.wait_for(ready, 5);
    h.send(b"\x1bt");
    h.wait_for("New tab", 3);
    h.text("shell");
    h.send(ENTER);
    h.wait_gone("New tab", 3);
}

/// A raw-mode TUI agent with bracketed paste that loses the first Enter it
/// gets after text, and prints each line it receives.
const LOSSY_AGENT: &str = r#"
import os, sys, tty
tty.setraw(0)
out = lambda b: os.write(1, b.replace(b"\n", b"\r\n"))
out(b"\x1b[?2004hlossy ready\n")
buf, line, paste, dropped = b"", b"", False, False
while True:
    d = os.read(0, 4096)
    if not d:
        break
    buf += d
    while buf:
        if buf[:1] == b"\x1b" and len(buf) < 6:
            break
        if buf.startswith(b"\x1b[200~") or buf.startswith(b"\x1b[201~"):
            paste, buf = buf[4:5] == b"0", buf[6:]
            continue
        c, buf = buf[:1], buf[1:]
        if c == b"\r" and not paste:
            if line and not dropped:
                dropped = True
                continue
            out(b"got: " + line.replace(b"\r", b" | ") + b"\n")
            line = b""
        elif c == b"\x03":
            sys.exit(0)
        else:
            line += c
"#;

#[test]
fn lost_enter_is_pressed_again_and_drafts_are_spared() {
    let dir = temp_dir("lossy");
    if python_agent(&dir, "lossy", LOSSY_AGENT, "").is_none() {
        return;
    }
    let h = Harness::start(&dir, &[]);
    agent_and_shell(&h, "lossy", "lossy ready");

    // The agent drops the first Enter: aiparty sees nothing happen and presses
    // it again, so the message is still submitted, once.
    h.text("aiparty send 1 ping-$((3*3))\r");
    h.wait_for("queued", 3);
    h.send(ALT_LEFT);
    h.wait_for("ping-9", 10);
    assert!(h.screen().contains("got: [aiparty] Message from"), "{}", h.screen());
    assert_eq!(h.screen().matches("ping-9").count(), 1, "{}", h.screen());
    h.send(ALT_RIGHT);
    h.text("clear; aiparty messages\r");
    h.wait_for("[delivered]", 5);

    // Text the user typed into the agent (not submitted) is never sent along
    // with a message: the message waits until the user submits it.
    h.send(ALT_LEFT);
    h.text("my-draft");
    h.send(ALT_RIGHT);
    h.text("clear; aiparty send 1 ping-$((4*4))\r");
    h.wait_for("unsent text", 3);
    h.send(ALT_LEFT);
    std::thread::sleep(Duration::from_millis(4000));
    assert!(!h.screen().contains("ping-16"), "{}", h.screen());
    h.send(ENTER);
    h.wait_for("got: my-draft", 3);
    h.wait_for("ping-16", 10);
    assert!(!h.screen().contains("my-draft | "), "{}", h.screen());

    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

/// An agent that prints the lines it gets, wrapped to the terminal's width
/// like agent TUIs do, and redraws them all when the terminal is resized.
const REWRAP_AGENT: &str = r#"
import os, signal, sys, termios, textwrap
a = termios.tcgetattr(0)
a[3] &= ~termios.ECHO
termios.tcsetattr(0, termios.TCSANOW, a)
lines = ["rewrap ready bridge-key=" + os.environ.get("AIPARTY_BRIDGE_KEY", "")]
def draw(*_):
    w = os.get_terminal_size(1).columns - 2
    out = "\x1b[2J\x1b[H"
    for l in lines:
        out += "\n".join(textwrap.wrap(l, w, subsequent_indent="  ") or [""]) + "\n"
    sys.stdout.write(out)
    sys.stdout.flush()
signal.signal(signal.SIGWINCH, draw)
draw()
for l in sys.stdin:
    lines.append(l.rstrip("\n"))
    draw()
"#;

#[test]
fn resize_does_not_run_bridge_blocks_again() {
    let dir = temp_dir("rewrap");
    if python_agent(&dir, "rewrap", REWRAP_AGENT, "sandboxed = true\n").is_none() {
        return;
    }
    let h = Harness::start(&dir, &[]);
    agent_and_shell(&h, "rewrap", "rewrap ready");

    // One line at this width; after the resize it wraps differently.
    h.send(ALT_LEFT);
    let key = bridge_key(&h);
    h.text(&keyed(
        "[[aiparty send 2]] echo resized-$((6*6)) one two three four five six seven eight nine ten [[/aiparty]]\r",
        &key,
    ));
    h.send(ALT_RIGHT);
    h.wait_for("resized-36 one", 10);
    let runs = |h: &Harness| h.screen().matches("resized-36 one").count();
    assert_eq!(runs(&h), 1, "{}", h.screen());

    h.send(ALT_LEFT);
    for (rows, cols) in [(ROWS, 70), (ROWS, 50), (ROWS, COLS)] {
        h.resize(rows, cols);
        std::thread::sleep(Duration::from_millis(1500));
    }
    h.wait_for(&keyed("[[aiparty send 2]]", &key), 3);
    h.send(ALT_RIGHT);
    std::thread::sleep(Duration::from_millis(3000));
    assert_eq!(runs(&h), 1, "{}", h.screen());

    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn custom_agent_is_briefed_without_setup() {
    let dir = temp_dir("custom");
    // An unknown agent command, not marked sandboxed (like a container wrapper).
    let agent = dir.join("myagent");
    std::fs::write(
        &agent,
        "#!/bin/sh\nstty -echo\nprintf 'bridge-key=%s\\n' \"$AIPARTY_BRIDGE_KEY\"\nwhile IFS= read -r line; do printf '%s\\n' \"$line\"; done\n",
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(dir.join("cfg/aiparty")).unwrap();
    std::fs::write(
        dir.join("cfg/aiparty/config.toml"),
        format!(
            "[[profile]]\nname = \"shell\"\ncommand = \"\"\n\n[[profile]]\nname = \"custom\"\ncommand = \"{}\"\n",
            agent.display()
        ),
    )
    .unwrap();
    let h = Harness::start(&dir, &[]);
    h.wait_for(" default ", 5);
    let open = |profile: &str| {
        h.send(b"\x1bt");
        h.wait_for("New tab", 3);
        h.text(profile);
        h.send(ENTER);
        h.wait_gone("New tab", 3);
    };
    open("custom"); // tab 2
    let key = bridge_key(&h);
    // Briefed automatically, including the fallback block syntax with its key.
    h.wait_for(&keyed("[[aiparty send <tab>]]", &key), 10);
    h.wait_for("command isn't available", 3);
    open("shell"); // tab 3
    h.send(ALT_LEFT);

    // Blocks work without the sandboxed flag.
    h.text(&keyed("[[aiparty send 3]]\recho plain-$((6*6))\r[[/aiparty]]\r", &key));
    h.send(ALT_RIGHT);
    h.wait_for("plain-36", 10);

    // "Brief this agent" from the palette sends the briefing again.
    h.send(ALT_LEFT);
    h.send(b"\x1bp");
    h.wait_for("Command palette", 3);
    h.text("Brief this agent");
    h.send(ENTER);
    h.wait_for("Briefing queued", 3);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let screen = h.screen();
        let last = screen
            .lines()
            .map(|l| l.trim_matches(|c: char| c == '│' || c.is_whitespace()))
            .filter(|l| !l.is_empty() && !l.starts_with('╰'))
            .rev()
            .nth(1) // skip the status bar
            .unwrap_or("")
            .to_string();
        if last.contains("Acknowledge it in one short sentence") {
            break;
        }
        assert!(Instant::now() < deadline, "briefing not re-sent:\n{screen}");
        std::thread::sleep(Duration::from_millis(100));
    }
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn light_theme_themes_terminal_colours() {
    let dir = temp_dir("light");
    std::fs::create_dir_all(dir.join("cfg/aiparty")).unwrap();
    std::fs::write(dir.join("cfg/aiparty/config.toml"), "theme = \"github-light\"\n").unwrap();
    let h = Harness::start(&dir, &[]);
    h.text("printf '\\033[37mWHITE-TEXT\\033[0m\\n'\r");
    h.wait_for("│WHITE-TEXT", 5);
    // Find the printed word (not the typed command) and check its colour.
    let (fg, bg) = {
        let p = h.parser.lock().unwrap();
        let screen = p.screen();
        let rows: Vec<String> = screen.rows(0, COLS).collect();
        let row = rows
            .iter()
            .position(|r| r.trim_start_matches('│').starts_with("WHITE-TEXT"))
            .unwrap() as u16;
        let col = rows[row as usize].find("WHITE").unwrap() as u16;
        let col = rows[row as usize][..col as usize].chars().count() as u16;
        let cell = screen.cell(row, col).unwrap();
        (cell.fgcolor(), cell.bgcolor())
    };
    // aiparty draws it with the theme's palette (RGB), on the theme's white background,
    // instead of passing colour 7 through to the host terminal.
    let lum = |c: vt100::Color| match c {
        vt100::Color::Rgb(r, g, b) => (r as u32 + g as u32 + b as u32) / 3,
        other => panic!("expected an RGB colour, got {other:?}"),
    };
    assert!(lum(bg) > 200, "background should be light: {bg:?}");
    assert!(lum(fg) < 150, "\"white\" text should be a readable grey: {fg:?}");
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn settings_themes_and_palette() {
    let dir = temp_dir("settings");
    let h = Harness::start(&dir, &[]);

    // Settings: Notifications -> toggle desktop off.
    // Alt+, still works as a secondary binding.
    h.send(b"\x1b,");
    h.wait_for("Agent profiles", 3);
    h.send(ESC);
    h.wait_gone("Agent profiles", 3);
    h.send(b"\x1bs"); // Alt+S
    h.wait_for("Agent profiles", 3);
    h.send(DOWN);
    h.send(ENTER);
    h.wait_for("Desktop notifications", 3);
    h.text(" ");
    h.wait_config("desktop = false", |c| c.contains("desktop = false"));

    // Messaging -> require approval on.
    h.send(b"\t");
    h.send(DOWN);
    h.send(ENTER);
    h.wait_for("Require my approval for messages", 3);
    h.send(DOWN);
    h.text(" ");
    h.wait_config("require_approval = true", |c| c.contains("require_approval = true"));

    // Appearance -> next theme.
    h.send(b"\t");
    h.send(DOWN);
    h.send(ENTER);
    h.wait_for("Border style", 3);
    h.send(RIGHT);
    h.wait_config("theme = \"catppuccin-macchiato\"", |c| {
        c.contains("theme = \"catppuccin-macchiato\"")
    });

    // Keybindings: rebind "Previous tab" to Alt+H, then reset it.
    h.send(b"\t");
    h.send(DOWN);
    h.send(DOWN);
    h.send(DOWN);
    h.send(ENTER);
    h.wait_for("Previous tab", 3);
    h.send(ENTER);
    h.wait_for("press a key", 3);
    h.send(b"\x1bh");
    h.wait_config("prev_tab = \"alt+h\"", |c| c.contains("prev_tab = \"alt+h\""));
    h.send(b"\x1b[3~"); // Delete resets
    h.wait_config("no prev_tab", |c| !c.contains("prev_tab"));
    h.send(ESC);
    h.wait_gone("Keybindings", 3);

    // Palette switches theme.
    h.send(b"\x1bp");
    h.wait_for("Command palette", 3);
    h.text("theme dracula");
    h.send(ENTER);
    h.wait_config("theme = \"dracula\"", |c| c.contains("theme = \"dracula\""));

    // Test notification shows a toast.
    h.send(b"\x1bp");
    h.text("send test");
    h.send(ENTER);
    h.wait_for("aiparty test notification", 3);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn background_agent_needing_input_raises_toast_and_badge() {
    let dir = temp_dir("notify");
    let cfg_dir = dir.join("cfg/aiparty");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("config.toml"),
        r#"
[notifications]
desktop = false
bell = false
cooldown_secs = 0

[[profile]]
name = "shell"
command = ""

[[profile]]
name = "fake-agent"
command = "/bin/sh"
args = ["-c", "sleep 2; echo 'Proceed with edit? (y/n)'; sleep 60"]
icon = "*"
idle_patterns = ['\(y/n\)']
briefing = "none"
"#,
    )
    .unwrap();
    let h = Harness::start(&dir, &[]);

    h.send(b"\x1bt");
    h.wait_for("fake-agent", 3);
    h.text("fake");
    h.send(ENTER);
    h.wait_gone("New tab", 3);
    // Switch away so the agent is in the background.
    h.send(ALT_LEFT);
    h.wait_for("fake-agent is waiting for input", 8);
    // The header says so.
    h.wait_for("! fake-agent waiting", 5);
    // Alt+N jumps to it.
    h.send(b"\x1bn");
    h.wait_for("Proceed with edit?", 3);
    // So does a click on the header's line.
    h.send(ALT_LEFT);
    h.wait_gone("Proceed with edit?", 3);
    h.send(&mouse(0, 14, 1, true));
    h.send(&mouse(0, 14, 1, false));
    h.wait_for("Proceed with edit?", 3);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_agent_whose_sub_agents_work_is_not_finished() {
    let dir = temp_dir("busy");
    let cfg_dir = dir.join("cfg/aiparty");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::create_dir_all(dir.join("claude/sessions")).unwrap();
    // Works, goes quiet while it says it is busy, and only then is done.
    std::fs::write(
        dir.join("agent.sh"),
        r#"
say() { echo "{\"pid\": $$, \"status\": \"$1\"}" > "$CLAUDE_CONFIG_DIR/sessions/$$.json"; }
say busy
for i in 1 2 3 4 5 6; do echo "step $i"; sleep 0.5; done
sleep 12
say idle
sleep 60
"#,
    )
    .unwrap();
    std::fs::write(
        cfg_dir.join("config.toml"),
        format!(
            r#"
[notifications]
desktop = false
bell = false
finished_min_secs = 2

[[profile]]
name = "shell"
command = ""

[[profile]]
name = "fake-agent"
command = "/bin/sh"
args = ["{}"]
icon = "*"
briefing = "none"
"#,
            dir.join("agent.sh").display()
        ),
    )
    .unwrap();
    let claude = dir.join("claude");
    let h = Harness::start_with(&dir, &dir, &[], &[("CLAUDE_CONFIG_DIR", claude.to_str().unwrap())]);
    h.send(b"\x1bt");
    h.wait_for("fake-agent", 3);
    h.text("fake");
    h.send(ENTER);
    h.wait_gone("New tab", 3);
    h.wait_for("step 6", 8);
    // It goes quiet on screen: that isn't its end yet.
    std::thread::sleep(Duration::from_millis(2500));
    h.send(ALT_LEFT);
    h.wait_gone("step 6", 3);
    // Quiet for longer than a finished agent has to be.
    std::thread::sleep(Duration::from_millis(7500));
    assert!(!h.screen().contains("fake-agent finished"), "{}", h.screen());
    h.wait_for("fake-agent finished", 8);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_question_after_new_work_is_told() {
    let dir = temp_dir("question");
    let cfg_dir = dir.join("cfg/aiparty");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::create_dir_all(dir.join("claude/sessions")).unwrap();
    // Rings, goes on by itself, then asks something no pattern matches.
    std::fs::write(
        dir.join("agent.sh"),
        r#"
say() { echo "{\"pid\": $$, \"status\": \"$1\"}" > "$CLAUDE_CONFIG_DIR/sessions/$$.json"; }
say idle
sleep 3
printf 'hello\a\n'
sleep 9
say busy
for i in 1 2 3 4 5 6; do echo "step $i"; sleep 0.5; done
say waiting
echo 'Tea or coffee?'
sleep 60
"#,
    )
    .unwrap();
    std::fs::write(
        cfg_dir.join("config.toml"),
        format!(
            r#"
[notifications]
desktop = false
bell = false
cooldown_secs = 0

[[profile]]
name = "shell"
command = ""

[[profile]]
name = "fake-agent"
command = "/bin/sh"
args = ["{}"]
icon = "*"
briefing = "none"
"#,
            dir.join("agent.sh").display()
        ),
    )
    .unwrap();
    let claude = dir.join("claude");
    let env = [("CLAUDE_CONFIG_DIR", claude.to_str().unwrap())];
    let h = Harness::start_with(&dir, &dir, &[], &env);
    h.send(b"\x1bt");
    h.wait_for("fake-agent", 3);
    h.text("fake");
    h.send(ENTER);
    h.wait_gone("New tab", 3);
    h.send(ALT_LEFT);
    h.wait_for("fake-agent needs attention", 12);
    h.wait_for("fake-agent is waiting for input", 15);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn edit_workspace_with_folder_picker() {
    let dir = temp_dir("edit").canonicalize().unwrap();
    std::fs::create_dir_all(dir.join("a/b")).unwrap();
    let h = Harness::start(&dir, &[]);

    // Manager -> e opens the edit form with the current values.
    h.send(b"\x1bm");
    h.wait_for("Workspaces", 3);
    h.text("e");
    h.wait_for("Edit workspace", 3);
    h.send(b"\x15"); // Ctrl+U clears the name
    h.text("renamed");

    // Down twice -> Browse…, Enter opens the picker at the current root.
    h.send(DOWN);
    h.send(DOWN);
    h.send(ENTER);
    h.wait_for("Choose folder", 3);
    h.wait_for("Use this folder", 3);
    h.text("a"); // filter, best match is selected
    h.send(ENTER); // open a/
    h.wait_for("b/", 3);
    h.send(b"\x1b[C"); // nothing selected yet: Right is ignored on "Use this folder"
    h.send(DOWN);
    h.send(DOWN); // ..  ->  b/
    h.send(ENTER); // open b/
    h.wait_for("(no subfolders)", 3);
    h.send(ENTER); // "Use this folder"
    h.wait_gone("Choose folder", 3);
    h.wait_for("/a/b", 3);
    h.send(ENTER); // save
    h.wait_gone("Edit workspace", 3);
    h.wait_for("renamed", 3);
    h.send(ESC);
    h.wait_for(" renamed ", 3);

    // New tab: Ctrl+O, type a path by hand, Enter goes there, Enter picks it.
    h.send(b"\x1bt");
    h.wait_for("New tab", 3);
    h.send(b"\x0f"); // Ctrl+O
    h.wait_for("Choose folder", 3);
    h.text(&format!("{}/a", dir.display()));
    h.wait_for("Go to", 3);
    h.send(ENTER);
    h.wait_for("b/", 3);
    h.send(ENTER);
    h.wait_gone("Choose folder", 3);
    h.send(ENTER); // open the shell tab there
    h.wait_gone("New tab", 3);
    h.text("pwd\r");
    h.wait_for(&format!("{}/a", dir.display()), 5);

    h.quit();
    let state = std::fs::read_to_string(dir.join("data/aiparty/state.json")).unwrap();
    let root = format!("{}/a/b", dir.display());
    assert!(state.contains("\"renamed\""), "{state}");
    // root_dir and the first tab's cwd both moved to a/b
    assert_eq!(state.matches(&format!("\"{root}\"")).count(), 2, "{state}");
    // the tab opened via the typed path lives in a/
    assert!(state.contains(&format!("\"{}/a\"", dir.display())), "{state}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A stand-in agent for the screenshots: prints a canned, coloured transcript.
const DEMO_AGENT: &str = r#"#!/bin/sh
b=$(printf '\033[1m'); d=$(printf '\033[2m'); r=$(printf '\033[0m')
g=$(printf '\033[32m'); red=$(printf '\033[31m'); c=$(printf '\033[36m'); y=$(printf '\033[33m'); m=$(printf '\033[35m')
say() { printf '%s\n' "$*"; }
case "$1" in
work)
  say "${m}${b}✦ coder${r} ${d}· demo agent${r}"
  say ""
  say "${b}> add pagination to GET /users${r}"
  say ""
  say "${c}●${r} Read ${b}src/routes/users.rs${r} ${d}(182 lines)${r}"
  say "${c}●${r} Read ${b}src/db/queries.rs${r} ${d}(240 lines)${r}"
  say "${c}●${r} Edit ${b}src/routes/users.rs${r}  ${g}+38${r} ${red}-7${r}"
  say "    ${d}│${r} ${g}+ pub struct Page { pub cursor: Option<Uuid>, pub limit: u32 }${r}"
  say "    ${d}│${r} ${g}+ let limit = page.limit.clamp(1, 100);${r}"
  say "    ${d}│${r} ${red}- let rows = sqlx::query_as!(User, \"SELECT * FROM users\")${r}"
  say "    ${d}│${r} ${g}+ let rows = queries::users_after(&db, page.cursor, limit).await?;${r}"
  say "${c}●${r} Edit ${b}src/db/queries.rs${r}  ${g}+21${r}"
  say "${c}●${r} Run ${b}cargo test users::${r}"
  say "    ${g}test users::lists_first_page ... ok${r}"
  say "    ${g}test users::follows_cursor ... ok${r}"
  say "    ${g}test users::clamps_limit ... ok${r}"
  say "    ${red}test users::rejects_bad_cursor ... FAILED${r}"
  say ""
  say "${y}●${r} One test fails: a malformed cursor returns 500 instead of 400. Fixing the error mapping…"
  say ""
  i=0
  while :; do
    for s in ⠋ ⠙ ⠹ ⠸ ⠼ ⠴ ⠦ ⠧ ⠇ ⠏; do
      printf '\r%s %s' "${m}${s}${r}" "${d}Working… $((i / 10))s · esc to interrupt${r}"
      i=$((i + 1)); sleep 0.1
    done
  done ;;
ask)
  say "${m}${b}✦ reviewer${r} ${d}· demo agent${r}"
  say ""
  say "${b}> review the auth middleware change${r}"
  say ""
  say "${c}●${r} Read ${b}src/middleware/auth.rs${r}"
  say "${c}●${r} The token expiry is compared in local time. Proposed fix:"
  say ""
  say "  ${d}src/middleware/auth.rs${r}"
  say "  ${red}- if claims.exp < Local::now().timestamp() {${r}"
  say "  ${g}+ if claims.exp < Utc::now().timestamp() {${r}"
  say ""
  printf '%s' "${y}?${r} Apply this edit? (y/N) "
  read -r _ ; exec sh ;;
*)
  say "${m}${b}✦ planner${r} ${d}· demo agent${r}"
  say ""
  say "${b}> plan the v2 users API${r}"
  say ""
  say "${c}●${r} Plan written to ${b}PLAN.md${r}:"
  say "   1. cursor pagination for GET /users        ${d}→ coder${r}"
  say "   2. switch user ids to uuid (migration)      ${d}→ coder${r}"
  say "   3. review auth middleware                   ${d}→ reviewer${r}"
  say "   4. update the OpenAPI spec                  ${d}→ docs workspace${r}"
  say ""
  say "${g}✓${r} Sent tasks 1–3 to the other tabs with ${b}aiparty send${r}."
  say ""
  stty -echo
  while :; do
    printf '%s' "${b}>${r} "
    IFS= read -r line || exit 0
    case "$line" in
      "[aiparty] Message from"*)
        from=${line#"[aiparty] Message from "}; from=${from%% (*}
        printf '\r%s\n' "${c}✉${r} ${d}message from${r} ${b}${from}${r}" ;;
      "") printf '\r' ;;
      *) printf '\r  %s\n\n%s\n\n' "$line" "${g}●${r} Noted: step 2 is done, moving on to step 4." ;;
    esac
  done ;;
esac
"#;

fn write_demo(dir: &std::path::Path, theme: &str) -> PathBuf {
    let home = dir.join("home");
    for p in ["backend-api", "web-app", "docs"] {
        std::fs::create_dir_all(home.join("src").join(p)).unwrap();
    }
    // On PATH (see `screenshots`), so dialogs show a plain command name.
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    let agent = dir.join("bin/demo-agent");
    std::fs::write(&agent, DEMO_AGENT).unwrap();
    std::fs::set_permissions(&agent, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let profile = |name: &str, mode: &str| {
        format!(
            "[[profile]]\nname = \"{name}\"\ncommand = \"demo-agent\"\nargs = [\"{mode}\"]\nbriefing = \"none\"\n\n"
        )
    };
    std::fs::create_dir_all(dir.join("cfg/aiparty")).unwrap();
    std::fs::write(
        dir.join("cfg/aiparty/config.toml"),
        format!(
            "theme = \"{theme}\"\n\n{}{}{}[[profile]]\nname = \"shell\"\ncommand = \"\"\n",
            profile("planner", "plan"),
            profile("coder", "work"),
            profile("reviewer", "ask"),
        ),
    )
    .unwrap();
    let ws = |name: &str, tabs: &[&str]| {
        let d = home.join("src").join(name);
        let tabs: Vec<String> = tabs
            .iter()
            .map(|p| format!(r#"{{"title":"{p}","profile":"{p}","cwd":"{}"}}"#, d.display()))
            .collect();
        format!(
            r#"{{"name":"{name}","root_dir":"{}","active_tab":0,"created_at":{},"tabs":[{}]}}"#,
            d.display(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                - 3 * 86400,
            tabs.join(",")
        )
    };
    std::fs::create_dir_all(dir.join("data/aiparty")).unwrap();
    std::fs::write(
        dir.join("data/aiparty/state.json"),
        format!(
            r#"{{"active_workspace":0,"workspaces":[{},{},{}]}}"#,
            ws("backend-api", &["planner", "coder", "reviewer", "shell"]),
            ws("web-app", &["coder", "shell"]),
            ws("docs", &["planner"]),
        ),
    )
    .unwrap();
    home
}

/// Regenerate the README screenshots: `make screenshots`.
#[test]
#[ignore]
fn screenshots() {
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screenshots");
    let settle = || std::thread::sleep(Duration::from_millis(2500));

    let dir = temp_dir("shots");
    let home = write_demo(&dir, "catppuccin-mocha");
    let cwd = home.join("src/backend-api");
    let path = format!(
        "{}:{}",
        dir.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let h = Harness::start_with(&dir, &cwd, &[], &[("HOME", home.to_str().unwrap()), ("PATH", &path)]);
    h.wait_for(" backend-api ", 5);
    // Open web-app once so its tabs run, then come back.
    h.send(b"\x1b[1;3B"); // Alt+Down
    h.wait_for(" web-app ", 3);
    h.send(b"\x1b[1;3A"); // Alt+Up
    h.wait_for(" backend-api ", 3);
    h.send(b"\x1b2"); // Alt+2: coder
    settle();
    h.dump_cells(&out.join("main.json"));

    h.send(b"\x1bm");
    h.wait_for("Preview", 3);
    std::thread::sleep(Duration::from_millis(300));
    h.dump_cells(&out.join("workspaces.json"));
    h.send(ESC);
    h.wait_gone("Preview", 3);

    // The shell tab talks to the others.
    h.send(b"\x1b4"); // Alt+4: shell
    std::thread::sleep(Duration::from_millis(300));
    h.text("clear; aiparty note set schema 'users.id is a uuid now'\r");
    h.text("aiparty send planner 'migration 0007 is merged, ids are uuids'\r");
    h.text("aiparty send coder 'heads up: user ids are uuids now, see note schema'\r");
    h.text("aiparty tabs\r");
    settle();
    h.dump_cells(&out.join("cli.json"));
    h.send(b"\x1bb");
    h.wait_for("Messages", 3);
    std::thread::sleep(Duration::from_millis(300));
    h.dump_cells(&out.join("messages.json"));
    h.send(ESC);

    h.send(b"\x1b1"); // planner got the message
    h.send(b"\x1bp");
    h.text("theme");
    std::thread::sleep(Duration::from_millis(300));
    h.dump_cells(&out.join("palette.json"));
    h.send(ESC);

    h.send(b"\x1bt");
    h.wait_for("New tab", 3);
    std::thread::sleep(Duration::from_millis(300));
    h.dump_cells(&out.join("new-tab.json"));
    h.send(ESC);

    h.send(b"\x1bo");
    h.wait_for("Overview", 3);
    std::thread::sleep(Duration::from_millis(300));
    h.dump_cells(&out.join("overview.json"));
    h.send(ESC);

    // Split view: planner, coder and reviewer side by side.
    h.send(b"\x1b1");
    h.send(b"\x1bv");
    h.send(b"\x1bv");
    h.wait_for(" 3 ", 3);
    settle();
    h.dump_cells(&out.join("split.json"));

    // Search the planner's screen for the message it got.
    h.send(b"\x1bf");
    h.text("uuid");
    std::thread::sleep(Duration::from_millis(500));
    h.dump_cells(&out.join("search.json"));
    h.send(ESC);
    h.send(ESC);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);

    // The same session in a light theme.
    let dir = temp_dir("shots-light");
    let home = write_demo(&dir, "github-light");
    let cwd = home.join("src/backend-api");
    let path = format!(
        "{}:{}",
        dir.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let h = Harness::start_with(&dir, &cwd, &[], &[("HOME", home.to_str().unwrap()), ("PATH", &path)]);
    h.wait_for(" backend-api ", 5);
    h.send(b"\x1b3"); // reviewer
    settle();
    h.dump_cells(&out.join("light.json"));
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore]
fn dump_screens() {
    let dir = temp_dir("dump");
    let h = Harness::start(&dir, &[]);
    h.text("echo hello; ls /\r");
    h.send(b"\x1bt");
    h.text("sh");
    h.send(ENTER);
    std::thread::sleep(Duration::from_millis(500));
    println!("=== MAIN\n{}", h.screen());
    h.send(b"\x1bt");
    println!("=== NEWTAB\n{}", h.screen());
    h.send(ESC);
    h.send(b"\x1bm");
    std::thread::sleep(Duration::from_millis(300));
    println!("=== MANAGER\n{}", h.screen());
    h.text("n");
    println!("=== NEWWS\n{}", h.screen());
    h.send(ESC);
    h.send(ESC);
    h.send(b"\x1bm");
    h.text("e");
    println!("=== EDITWS\n{}", h.screen());
    h.send(DOWN);
    h.send(DOWN);
    h.send(ENTER);
    println!("=== PICKER\n{}", h.screen());
    h.send(ESC);
    h.send(ESC);
    h.send(ESC);
    h.send(b"\x1bs");
    h.send(DOWN);
    h.send(ENTER);
    println!("=== SETTINGS\n{}", h.screen());
    h.send(ESC);
    h.send(b"\x1bp");
    h.text("th");
    println!("=== PALETTE\n{}", h.screen());
    h.send(ESC);
    h.send(b"\x1b?");
    println!("=== HELP\n{}", h.screen());
    h.send(ESC);
    h.send(b"\x1bw");
    println!("=== CONFIRM\n{}", h.screen());
    h.send(ESC);
    h.send(b"\x1bs");
    h.send(DOWN);
    h.send(DOWN);
    h.send(ENTER);
    println!("=== MESSAGING SETTINGS\n{}", h.screen());
    h.send(ESC);
    h.text("aiparty note set plan 'split API and UI work'; aiparty send 1 'echo from-two'\r");
    std::thread::sleep(Duration::from_millis(3000));
    h.send(b"\x1bx");
    h.text("please review the diff");
    println!("=== COMPOSE\n{}", h.screen());
    h.send(ESC);
    h.send(b"\x1bb");
    println!("=== BOARD\n{}", h.screen());
    h.send(b"\t");
    println!("=== BOARD NOTES\n{}", h.screen());
    h.send(ESC);
    h.text("aiparty tabs\r");
    println!("=== CLI TABS\n{}", h.screen());
    h.quit();
}

#[test]
fn copy_mode_and_mouse_copy_only_the_text() {
    let dir = temp_dir("copy");
    // A fake clipboard tool that saves what it is given.
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let clip = dir.join("clip.txt");
    let tool = bin.join("wl-copy");
    std::fs::write(&tool, format!("#!/bin/sh\ncat > '{}'\n", clip.display())).unwrap();
    std::fs::set_permissions(&tool, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let h = Harness::start_with(&dir, &dir, &[], &[("PATH", &path), ("WAYLAND_DISPLAY", "test")]);
    h.wait_for(" default ", 5);
    h.text("clear; printf 'alpha one\\nbeta two\\ngamma three\\n'\r");
    h.wait_for("gamma three", 5);
    let clipboard = |want: &str| {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if std::fs::read_to_string(&clip).is_ok_and(|s| s == want) {
                let _ = std::fs::remove_file(&clip);
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("clipboard {:?}, want {want:?}", std::fs::read_to_string(&clip));
    };

    // Keyboard: the cursor starts on the prompt; whole lines "beta" and "gamma".
    h.send(b"\x1bc"); // Alt+C
    h.wait_for("COPY", 3);
    h.text("k");
    h.text("k");
    h.text("V");
    h.text("j");
    h.text("y");
    clipboard("beta two\ngamma three");
    h.wait_gone("COPY", 3);

    // Keyboard, characters: the word "two".
    h.send(b"\x1bc");
    h.text("kk0w");
    h.text("v");
    h.text("$");
    h.send(ENTER);
    clipboard("two");

    // Keyboard, Shift+arrows: from the "t" of "beta" down to the "a" of
    // "gamma"; a plain arrow first drops an earlier Shift selection.
    h.send(b"\x1bc");
    h.text("kk0");
    h.send(b"\x1b[1;2C"); // Shift+Right
    h.send(RIGHT);
    h.send(b"\x1b[1;2B"); // Shift+Down
    h.send(b"\x1b[1;2D"); // Shift+Left
    let bar = h.screen().lines().last().unwrap_or_default().to_string();
    assert!(bar.contains("COPY") && bar.contains("Ctrl+Shift+C/y copy"), "{bar}");
    h.send(b"\x03"); // Ctrl+Shift+C, as terminals without the kitty protocol send it
    clipboard("ta two\nga");

    // Mouse: drag from "alpha" to the end of "beta two", past the border.
    let screen = h.screen();
    let row = |needle: &str| screen.lines().position(|l| l.contains(needle)).unwrap() + 1;
    let (a, b) = (row("alpha one"), row("beta two"));
    h.text(&format!(
        "\x1b[<0;2;{a}M\x1b[<32;60;{b}M\x1b[<32;{COLS};{b}M\x1b[<0;{COLS};{b}m"
    ));
    clipboard("alpha one\nbeta two");
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A state.json with one workspace "w" of shell tabs with these titles.
fn shell_tabs(dir: &std::path::Path, titles: &[&str]) {
    std::fs::create_dir_all(dir.join("data/aiparty")).unwrap();
    let d = dir.display();
    let tabs: Vec<String> = titles
        .iter()
        .map(|t| format!(r#"{{"title":"{t}","custom_title":true,"profile":"shell","cwd":"{d}"}}"#))
        .collect();
    std::fs::write(
        dir.join("data/aiparty/state.json"),
        format!(
            r#"{{"active_workspace":0,"workspaces":[{{"name":"w","root_dir":"{d}","active_tab":0,"tabs":[{}]}}]}}"#,
            tabs.join(",")
        ),
    )
    .unwrap();
}

/// SGR mouse report: button `b` pressed (`M`) or released (`m`) at the
/// 0-based cell (x, y).
fn mouse(b: u8, x: u16, y: u16, press: bool) -> Vec<u8> {
    format!("\x1b[<{b};{};{}{}", x + 1, y + 1, if press { 'M' } else { 'm' }).into_bytes()
}

#[test]
fn split_view_shows_tabs_side_by_side() {
    let dir = temp_dir("split");
    shell_tabs(&dir, &["left-tab", "right-tab", "third-tab"]);
    let h = Harness::start(&dir, &[]);
    h.wait_for("left-tab", 5);
    h.send(b"\x1bv"); // Alt+V
    h.wait_for(" 2 ❯ right-tab", 3);
    assert!(h.screen().contains(" 1 ❯ left-tab"), "{}", h.screen());
    // Each pane's terminal is half as wide.
    h.text("stty size\r");
    h.wait_for("26 58", 5);

    // Alt+J: the other pane gets the keys.
    h.send(b"\x1bj");
    h.text("echo right-$((20+1))\r");
    h.wait_for("right-21", 3);
    // A click in the left pane focuses it again.
    h.send(&mouse(0, 10, 10, true));
    h.send(&mouse(0, 10, 10, false));
    h.text("echo left-$((30+3))\r");
    h.wait_for("left-33", 3);
    let row = h
        .screen()
        .lines()
        .find(|l| l.contains("left-33"))
        .unwrap_or_default()
        .to_string();
    assert!(
        row.find("left-33").unwrap() < 58,
        "typed into the left pane:\n{}",
        h.screen()
    );

    // Zoom shows only the focused pane, full width.
    h.send(b"\x1bz");
    h.wait_for("zoomed: 1 of 2 panes", 3);
    assert!(!h.screen().contains("right-tab ─"), "{}", h.screen());
    h.send(b"\x1bz");
    h.wait_gone("zoomed", 3);

    // The split view is saved with the session.
    h.quit();
    let h = Harness::start(&dir, &[]);
    h.wait_for(" 2 ❯ right-tab", 5);
    // Alt+Shift+V takes the focused tab out; one left ends the split.
    h.send(b"\x1bV");
    h.wait_gone(" 2 ❯ right-tab", 3);
    h.send(b"\x1bj");
    h.wait_for("No split view", 3);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn search_finds_text_in_scrollback() {
    let dir = temp_dir("search");
    let h = Harness::start(&dir, &[]);
    // (`clear` also clears the scrollback: only the output is searched.)
    h.text("clear; for i in $(seq 1 60); do echo line-$i; done; echo needle-one; seq 1 60; echo needle-two\r");
    h.wait_for("needle-two", 5);
    h.send(b"\x1bf"); // Alt+F
    h.wait_for("SEARCH", 3);
    h.text("needle-");
    // Alt+F searches upward: the newest match first.
    h.wait_for("2/2", 3);
    h.send(ENTER);
    h.text("n");
    h.wait_for("1/2", 3);
    // The older match scrolled into view, the newer one out of it.
    assert!(h.screen().contains("needle-one"), "{}", h.screen());
    assert!(!h.screen().contains("needle-two"), "{}", h.screen());
    h.text("N");
    h.wait_for("2/2", 3);
    h.text("/");
    h.text("nothing-like-this");
    h.wait_for("no matches", 3);
    h.send(ESC);
    h.send(ESC);
    h.send(ESC);
    h.wait_for("NORMAL", 3);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn first_run_shows_welcome_and_starts_an_agent() {
    let dir = temp_dir("welcome");
    let h = Harness::start_with(&dir, &dir, &[], &[("AIPARTY_E2E_FIRST_RUN", "1")]);
    h.wait_for("Welcome to aiparty", 5);
    assert!(h.screen().contains("1  ❯ shell"), "{}", h.screen());
    h.text("1");
    h.wait_gone("Welcome to aiparty", 3);
    h.text("echo started-$((40+2))\r");
    h.wait_for("started-42", 3);
    // Closing the last tab shows the start screen again, without the welcome.
    h.send(b"\x1bw");
    h.text("y");
    h.wait_for("No tabs in default", 3);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tab_bar_mouse_and_toast_counts() {
    let dir = temp_dir("tabmouse");
    shell_tabs(&dir, &["alpha", "bravo", "charlie"]);
    let h = Harness::start(&dir, &[]);
    h.wait_for("charlie", 5);
    let x_of = |h: &Harness, name: &str| {
        let bar = h.screen().lines().nth(TAB_ROW as usize).unwrap_or_default().to_string();
        bar.chars()
            .collect::<String>()
            .find(name)
            .map(|b| bar[..b].chars().count() as u16)
            .unwrap()
    };
    // Click a tab: it becomes the active one.
    let x = x_of(&h, "charlie");
    h.send(&mouse(0, x, TAB_ROW, true));
    h.send(&mouse(0, x, TAB_ROW, false));
    h.wait_for("╭ ❯ charlie", 3);
    // Drag it to the front.
    let to = x_of(&h, "alpha");
    h.send(&mouse(0, x, TAB_ROW, true));
    h.send(&mouse(32, to, TAB_ROW, true));
    h.send(&mouse(0, to, TAB_ROW, false));
    std::thread::sleep(Duration::from_millis(200));
    let bar = h.screen().lines().nth(TAB_ROW as usize).unwrap_or_default().to_string();
    let (c, a) = (bar.find("charlie").unwrap(), bar.find("alpha").unwrap());
    assert!(c < a, "charlie moved first: {bar}");
    // Keyboard reordering still works: Alt+Shift+→ moves it back.
    h.send(b"\x1b[1;4C");
    let bar = h.screen().lines().nth(TAB_ROW as usize).unwrap_or_default().to_string();
    assert!(bar.find("alpha").unwrap() < bar.find("charlie").unwrap(), "{bar}");
    // Middle-click closes (after confirming: the shell runs).
    let x = x_of(&h, "bravo");
    h.send(&mouse(1, x, TAB_ROW, true));
    h.wait_for("Close 'bravo'?", 3);
    h.text("y");
    h.wait_gone("bravo", 3);

    // The same toast twice is counted, not shown twice.
    h.send(b"\x1bj");
    h.send(b"\x1bj");
    h.wait_for("No split view  ×2", 3);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

/// An agent that answers questions with `aiparty reply` ("slow…" after 3 s)
/// and prints everything else it is told.
const ANSWERING_AGENT: &str = r##"
import re, subprocess, sys, termios, time
a = termios.tcgetattr(0)
a[3] &= ~termios.ECHO
termios.tcsetattr(0, termios.TCSANOW, a)
print("answerer ready", flush=True)
for line in sys.stdin:
    m = re.match(r"\[aiparty\] Question #(\d+)", line)
    if m:
        q = sys.stdin.readline().strip()
        print("asked:", q, flush=True)
        if q.startswith("slow"):
            time.sleep(3)
        r = subprocess.run(["aiparty", "reply", m[1], "echo re-$((6*7)) " + q], capture_output=True, text=True)
        print("reply:", r.stdout, r.stderr, flush=True)
    else:
        print("told:", line.strip(), flush=True)
"##;

#[test]
fn ask_waits_for_the_answer() {
    let dir = temp_dir("ask");
    if python_agent(&dir, "answerer", ANSWERING_AGENT, "").is_none() {
        return;
    }
    let h = Harness::start(&dir, &[]);
    agent_and_shell(&h, "answerer", "answerer ready");

    // The answer is the command's output, as text.
    h.text("clear; echo \"<$(aiparty ask 1 'which port')>\"\r");
    h.wait_for("<echo re-$((6*7)) which port>", 15);
    // Nobody would answer in a shell, and a question is answered once.
    h.text("clear; aiparty reply 1 again; aiparty ask 2 hi\r");
    h.wait_for("nobody asked you a question #1", 5);
    h.wait_for("can't ask your own tab", 5);

    // An answer that comes too late for a shell is never typed into it
    // (it would run), whether the command timed out or was killed.
    h.text("clear; aiparty ask 1 'slow one' --timeout 1\r");
    h.wait_for("arrives as a message", 10);
    h.wait_for("A question from shell was answered", 15);
    h.text("clear; timeout 2 aiparty ask 1 'slow two'; aiparty messages\r");
    h.wait_for("question: slow two", 10);
    let deadline = Instant::now() + Duration::from_secs(15);
    while !h.screen().contains("answer to #5") {
        assert!(Instant::now() < deadline, "{}", h.screen());
        h.text("clear; aiparty messages\r");
        std::thread::sleep(Duration::from_millis(400));
    }
    // Long enough for a message to be typed in, if one were queued.
    std::thread::sleep(Duration::from_secs(3));
    assert!(!h.screen().contains("re-42"), "{}", h.screen());

    // Tasks: the agent is told of one for it once it can start.
    h.text("clear; aiparty task add first; aiparty task add second --after 1 --for 1\r");
    h.wait_for("waits for #1", 5);
    h.text("clear; aiparty task claim 2; aiparty task claim; aiparty task done 1 finished\r");
    h.wait_for("is meant for answerer", 5);
    h.wait_for("can start now: #2", 5);
    h.send(ALT_LEFT);
    h.wait_for("told: Task #2 is for you: second", 15);
    h.send(b"\x1be"); // Alt+E
    h.wait_for("Task board", 3);
    h.wait_for("Tasks (1 open)", 3);
    h.text("n");
    h.text("from the user");
    h.send(ENTER);
    h.wait_for("Tasks (2 open)", 3);
    h.send(ESC);
    h.wait_gone("Task board", 3);

    // A role given in the rename dialog reaches the agent.
    h.send(b"\x1br");
    h.wait_for("Rename tab", 3);
    h.send(b"\t");
    h.text("reviewer");
    h.send(ENTER);
    h.wait_for("told: Your role in this workspace is now: reviewer", 15);
    h.quit();

    // Tasks and roles are saved.
    let h = Harness::start(&dir, &[]);
    h.send(ALT_RIGHT);
    h.text("clear; aiparty tabs; aiparty task list\r");
    h.wait_for("[reviewer]", 5);
    h.wait_for("#2 [for answerer] second", 5);
    h.wait_for("#3 [open] from the user", 5);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Reviews what it is asked to: asks for changes while the diff has "bad" in it.
const REVIEWING_AGENT: &str = r##"
import re, subprocess, sys, termios
a = termios.tcgetattr(0)
a[3] &= ~termios.ECHO
termios.tcsetattr(0, termios.TCSANOW, a)
print("reviewer ready", flush=True)
run = lambda *a: subprocess.run(["aiparty", "review", *a], capture_output=True, text=True).stdout
for line in sys.stdin:
    m = re.search(r"Task #(\d+) needs your quality review", line)
    if m:
        bad = "+bad" in run("show", m[1])
        print(run("changes", m[1], "a.txt:1 is bad") if bad else run("pass", m[1]), flush=True)
"##;

/// The same without the aiparty command, and careless about its blocks: it goes
/// on writing on the line of the first one.
const BOXED_REVIEWING_AGENT: &str = r##"
import os, re, sys, termios
a = termios.tcgetattr(0)
a[3] &= ~termios.ECHO
termios.tcsetattr(0, termios.TCSANOW, a)
print("reviewer ready", flush=True)
key = "[[aiparty:" + os.environ["AIPARTY_BRIDGE_KEY"] + " "
for line in sys.stdin:
    print("got", len(line), flush=True)
    if m := re.search(r"block: (review show \d+ #\d+)", line):
        tag = m[1].split("show ")[1]
        print(key + m[1] + "]] First, let me pull the work.", flush=True)
    elif "+bad" in line:
        print(key + "review changes " + tag + "]]\na.txt:1 is bad\n[[/aiparty]]", flush=True)
    elif "+good" in line:
        print(key + "review pass " + tag + "]]\nmuch better\n[[/aiparty]]", flush=True)
"##;

#[test]
fn a_task_is_done_once_its_reviewer_passes_it() {
    review_rounds("review", REVIEWING_AGENT, "", "[done by feat] fix");
}

#[test]
fn sandboxed_agents_review_too() {
    review_rounds("boxreview", BOXED_REVIEWING_AGENT, "sandboxed = true\n", "much better");
}

fn review_rounds(name: &str, agent: &str, extra: &str, end: &str) {
    let dir = temp_dir(name);
    let repo = dir.join("proj");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").args(args).current_dir(&repo).output();
        out.is_ok_and(|o| o.status.success())
    };
    if !git(&["init", "-q", "-b", "trunk"]) || python_agent(&dir, "reviewer", agent, extra).is_none() {
        return;
    }
    for (k, v) in [
        ("user.name", "t"),
        ("user.email", "t@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        git(&["config", k, v]);
    }
    assert!(git(&["commit", "-q", "--allow-empty", "-m", "start"]));

    let h = Harness::start_in(&dir, &repo, &[]);
    agent_and_shell(&h, "reviewer", "reviewer ready");
    // Tab completes the role.
    h.send(ALT_LEFT);
    h.send(b"\x1br");
    h.wait_for("Rename tab", 3);
    h.send(b"\t");
    h.wait_for("Known: planner tester implementer quality security judge", 3);
    h.text("qu\t");
    h.wait_for("gets the instructions for this role", 3);
    h.send(ENTER);
    h.wait_gone("Rename tab", 3);

    h.send(b"\x1bt");
    h.wait_for("New tab", 3);
    h.text("shell");
    h.send(b"\x1b[Z");
    h.send(b"\x1b[Z");
    h.wait_for("▌ New branch", 3);
    h.text("feat");
    h.send(ENTER);
    h.wait_gone("New tab", 3);
    std::thread::sleep(Duration::from_millis(500));
    h.text("clear; aiparty task add fix --review quality; aiparty task claim\r");
    h.wait_for("task #1 is yours", 10);
    h.text("clear; echo bad > a.txt; aiparty task done 1\r");
    h.wait_for("uncommitted change(s)", 5);
    h.text("clear; git add -A; git commit -qm one; aiparty task done 1 'did it'\r");
    h.wait_for("in review at commit", 5);
    let shows = |what: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !h.screen().contains(what) {
            assert!(Instant::now() < deadline, "no {what}\n{}", h.screen());
            h.text("clear; aiparty task show 1\r");
            std::thread::sleep(Duration::from_millis(400));
        }
    };
    shows("a.txt:1 is bad");
    h.text("clear; echo good > a.txt; git commit -qam two; aiparty task done 1 again\r");
    h.wait_for("in review at commit", 5);
    shows("[done by feat] fix");
    shows(end);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Plays every part of a workflow. Its first try doesn't pass the checks.
const WORKFLOW_AGENT: &str = r##"
import os, re, subprocess, sys, termios
a = termios.tcgetattr(0)
a[3] &= ~termios.ECHO
termios.tcsetattr(0, termios.TCSANOW, a)
print("robot ready", flush=True)
def run(*a):
    r = subprocess.run(a, capture_output=True, text=True)
    print(r.stdout[:300], r.stderr[:300], flush=True)
def work(n, name):
    open(name, "w").write("x")
    run("git", "add", "-A")
    run("git", "commit", "-qm", name)
    run("aiparty", "task", "done", n, "wrote " + name)
for line in sys.stdin:
    print("got", len(line), flush=True)
    if m := re.search(r"Task #(\d+) is for you: (.*)", line):
        run("aiparty", "task", "claim", m[1])
        if m[2].startswith("Compare"):
            run("aiparty", "task", "done", m[1], "the first")
        else:
            work(m[1], "first.txt")
    elif m := re.search(r"Task #(\d+) .* isn't done yet: its checks", line):
        work(m[1], "made.txt")
    elif m := re.search(r"Task #(\d+) needs your (\w+) review", line):
        run("aiparty", "review", "pass", m[1])
    elif "solutions are in" in line:
        print("told:", line.strip(), flush=True)
"##;

#[test]
fn workflows_start_from_the_palette_and_run_by_themselves() {
    let dir = temp_dir("workflow");
    let repo = dir.join("proj");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").args(args).current_dir(&repo).output();
        out.map(|o| (o.status.success(), String::from_utf8_lossy(&o.stdout).to_string()))
            .unwrap_or_default()
    };
    if !git(&["init", "-q", "-b", "trunk"]).0 || python_agent(&dir, "robot", WORKFLOW_AGENT, "").is_none() {
        return;
    }
    for (k, v) in [
        ("user.name", "t"),
        ("user.email", "t@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        git(&["config", k, v]);
    }
    assert!(git(&["commit", "-q", "--allow-empty", "-m", "start"]).0);
    let h = Harness::start_in(&dir, &repo, &[]);
    h.wait_for(" default ", 5);
    let open = || {
        h.send(b"\x1bp");
        h.wait_for("Command palette", 3);
        h.text("workflow");
        h.wait_for("Start workflow (build", 3);
        h.send(ENTER);
        h.wait_for("What should be done?", 3);
    };

    open();
    h.wait_for("implementer → review by quality + security", 3);
    h.wait_for("From trunk in", 3);
    h.send(ENTER);
    h.send(ENTER);
    h.wait_for("say what should be done", 3);
    h.text("Make it work");
    h.wait_for("make-it-work", 3);
    h.text("\t\t\t\t");
    h.text("test -f made.txt");
    h.send(ENTER);
    h.wait_gone("What should be done?", 3);
    // The checks fail once, then both reviewers pass it.
    h.send(b"\x1be");
    h.wait_for("Task board", 5);
    h.wait_for("Make it work  done by make-it-work", 40);
    h.wait_for("checks `test -f made.txt`: passed", 15); // under toasts at first
    h.wait_for("sent back 1 time(s)", 3);
    h.wait_for("review by security: passed", 3);
    h.send(ESC);
    h.wait_gone("Task board", 3);

    // Merging closes the reviewers' tabs too.
    h.wait_for("make-it-work", 3);
    h.send(b"\x1bw");
    h.wait_for("also closes the 2 other tab(s)", 3);
    h.send(DOWN);
    h.send(ENTER);
    let until = |what: &str, ok: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(40);
        while !ok() {
            assert!(Instant::now() < deadline, "{what}\n{}", h.screen());
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    until("merged and cleaned up", &|| {
        repo.join("made.txt").exists() && git(&["worktree", "list"]).1.lines().count() == 1
    });
    h.text("clear; aiparty tabs | wc -l | sed s/^/tabs=/\r");
    h.wait_for("tabs=2", 5); // the workspace, and the shell

    // Two solutions side by side, then a comparison.
    open();
    h.send(b"\x1b[B\x1b[B\x1b[B\x1b[B");
    h.wait_for("2 × implementer → judge", 3);
    h.send(ENTER);
    h.text("Try it");
    h.send(ENTER);
    h.wait_gone("What should be done?", 3);
    until("two worktrees", &|| git(&["branch"]).1.contains("try-it-v2"));
    h.send(b"\x1be");
    h.wait_for("Compare the solutions: Try it  done by judge", 40);
    h.send(ESC);
    h.wait_gone("Task board", 3);
    h.send(ALT_LEFT); // from the first solution, over the shell, to the judge
    h.send(ALT_LEFT);
    h.wait_for("told: The solutions are in the tabs \"try-it-v1\" and \"try-it-v2\"", 5);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn workflows_run_in_a_folder_without_git() {
    let dir = temp_dir("nogit");
    let proj = dir.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    if python_agent(&dir, "robot", WORKFLOW_AGENT, "").is_none() {
        return;
    }
    let h = Harness::start_in(&dir, &proj, &[]);
    h.wait_for(" default ", 5);
    h.send(b"\x1bp");
    h.wait_for("Command palette", 3);
    h.text("workflow");
    h.wait_for("Start workflow (build", 3);
    h.send(ENTER);
    h.wait_for("Files change in place", 3);
    // Two solutions can't share a folder.
    h.send(b"\x1b[B\x1b[B\x1b[B\x1b[B");
    h.send(ENTER);
    h.text("Make it work");
    h.send(ENTER);
    h.wait_for("Bake-off needs a git repository", 3);
    h.send(b"\x1b[A");
    h.send(b"\x1b[A\x1b[A\x1b[A\x1b[A");
    h.wait_for("implementer → review by quality + security", 3);
    h.text("\t\t\t\t\t");
    h.text("test -f made.txt");
    // Back in the list: another role instead of security, made on the way.
    h.text("\t\t");
    h.text("r");
    h.wait_for("Which roles take part?", 3);
    h.text("m");
    h.wait_for("Roles (6)", 3);
    h.text("n");
    h.text("docs");
    h.send(ENTER);
    h.wait_for("Instructions for docs", 3);
    h.text("Check the docs.");
    h.send(ENTER);
    h.send(b"\x13"); // Ctrl+S
    h.wait_for("docs  yours", 3);
    h.send(ESC);
    h.wait_gone("Roles (7)", 3);
    h.send(DOWN); // from quality to security
    h.text(" ");
    h.send(b"\x1b[B\x1b[B");
    h.text(" ");
    h.send(ENTER);
    h.wait_for("implementer → review by quality + docs", 3);
    h.send(ENTER);
    h.send(ENTER);
    h.wait_gone("What should be done?", 3);
    h.send(b"\x1be");
    h.wait_for("Make it work  done by implementer", 40);
    h.wait_for("sent back 1 time(s)", 15); // under toasts at first
    h.wait_for("review by docs: passed", 3);
    let brief = std::fs::read_to_string(dir.join("cfg/aiparty/roles/docs.md")).unwrap();
    assert!(brief.starts_with("Check the docs.\nYou review changes"), "{brief}");
    assert!(proj.join("made.txt").exists() && !proj.join(".git").exists());
    h.send(ESC);
    h.wait_gone("Task board", 3);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn claims_warn_and_worktree_tabs_merge() {
    let dir = temp_dir("worktree");
    let repo = dir.join("proj");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").args(args).current_dir(&repo).output();
        out.map(|o| (o.status.success(), String::from_utf8_lossy(&o.stdout).to_string()))
            .unwrap_or_default()
    };
    if !git(&["init", "-q", "-b", "trunk"]).0 {
        return; // no git here
    }
    for (k, v) in [
        ("user.name", "t"),
        ("user.email", "t@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        git(&["config", k, v]);
    }
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&["add", "."]);
    assert!(git(&["commit", "-q", "-m", "a"]).0);

    let h = Harness::start_in(&dir, &repo, &[]);
    h.wait_for(" default ", 5);
    h.text("aiparty claim a.txt --for fixing\r");
    h.wait_for("claimed ", 5);

    // A second tab in the same folder is warned.
    h.send(b"\x1bt");
    h.wait_for("New tab", 3);
    h.text("shell");
    h.send(ENTER);
    h.wait_gone("New tab", 3);
    h.text("aiparty claim '*.txt'\r");
    h.wait_for("WARNING: tab \"shell\" works on", 5);
    h.text("clear; aiparty unclaim --all; aiparty claims\r");
    h.wait_for("(for: fixing", 5);

    // A tab on its own branch.
    let open = |branch: &str| {
        h.send(b"\x1bt");
        h.wait_for("New tab", 3);
        h.text("shell");
        // Backwards from the list: role, then branch.
        h.send(b"\x1b[Z");
        h.send(b"\x1b[Z");
        h.wait_for("▌ New branch", 3);
        h.text(branch);
        h.send(ENTER);
        h.wait_gone("New tab", 3);
        // The new tab is shown: its shell is in the worktree.
        std::thread::sleep(Duration::from_millis(500));
        h.text("clear; aiparty tabs | grep -o 'branch .*you'\r");
        h.wait_for(&format!("branch {branch})  ← you"), 10);
    };
    let worktrees = || git(&["worktree", "list"]).1.lines().count();
    open("feat/x");
    assert_eq!(worktrees(), 2);
    h.text("clear; echo two > a.txt; echo n > new.txt; aiparty diff 3\r");
    h.wait_for("+two", 5);
    h.wait_for("not in the diff", 5);
    // Another tab sees the same work, and its own folder is untouched.
    h.send(ALT_LEFT);
    h.text("clear; aiparty diff feat/x --stat; aiparty diff 1\r");
    h.wait_for("1 file changed", 5);
    h.wait_for("(no changes)", 5);
    h.send(ALT_RIGHT);

    // Uncommitted work isn't merged and the tab stays; committed work is.
    h.send(b"\x1bw"); // Alt+W
    h.wait_for("has 2 uncommitted changes", 3);
    h.send(DOWN);
    h.wait_for("Merge feat/x into trunk", 3);
    h.send(ENTER);
    h.wait_for("Not merged, the tab stays", 5);
    h.text("clear; git add -A; git commit -q -m two; echo committed-$((1+1))\r");
    h.wait_for("committed-2", 5);
    h.send(b"\x1bw");
    h.wait_for("has 1 unmerged commit", 3);
    h.send(DOWN);
    h.send(ENTER);
    h.wait_for("Merged feat/x", 5);
    let until = |what: &str, ok: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !ok() {
            assert!(Instant::now() < deadline, "{what}\n{}", h.screen());
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "two\n");
    until("worktree and branch removed", &|| {
        worktrees() == 1 && !git(&["branch"]).1.contains("feat")
    });

    // Deleting unmerged work asks once more.
    open("junk");
    h.text("clear; echo x > x.txt; echo made-$((1+1))\r");
    h.wait_for("made-2", 5);
    h.send(b"\x1bw");
    h.wait_for("has 1 uncommitted change.", 3);
    h.send(DOWN);
    h.send(DOWN);
    h.send(ENTER);
    h.wait_for("This loses 1", 3);
    h.text("n");
    assert_eq!(worktrees(), 2);
    h.send(ENTER);
    h.wait_for("This loses 1", 3);
    h.text("y");
    h.wait_gone("Close 'junk'", 3);
    until("worktree and branch deleted", &|| {
        worktrees() == 1 && !git(&["branch"]).1.contains("junk")
    });
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A stand-in for Claude Code: writes its session file, keeps its conversation
/// in a file, and prints it again on `--resume`. "block" prints an aiparty block.
const FAKE_CLAUDE: &str = r#"
import json, os, sys, uuid
base = os.environ["CLAUDE_CONFIG_DIR"]
os.makedirs(base + "/sessions", exist_ok=True)
resume = sys.argv[sys.argv.index("--resume") + 1] if "--resume" in sys.argv else None
sid = resume or "c-" + uuid.uuid4().hex[:6]
log = f"{base}/{sid}.log"
if resume and not os.path.exists(log):
    print("No conversation found")
    sys.exit(1)
with open(f"{base}/sessions/{os.getpid()}.json", "w") as f:
    json.dump({"pid": os.getpid(), "sessionId": sid, "cwd": os.getcwd()}, f)
key = os.environ["AIPARTY_BRIDGE_KEY"]
if resume:
    print(open(log).read(), flush=True)
print(("resumed " if resume else "began ") + sid + " key=" + key + ";", flush=True)
for line in sys.stdin:
    if line.strip() == "block":
        text = f"[[aiparty:{key} note set ran]]\nyes\n[[/aiparty]]\n"
        open(log, "a").write(text)
        print(text, flush=True)
"#;

#[test]
fn conversation_continues_after_a_restart() {
    let dir = temp_dir("resume");
    let Some(()) = python_agent(&dir, "claude", FAKE_CLAUDE, "") else {
        return;
    };
    let home = dir.join("claude-home");
    let env = [("CLAUDE_CONFIG_DIR", home.to_str().unwrap())];
    let h = Harness::start_with(&dir, &dir, &[], &env);
    agent_and_shell(&h, "claude", "began c-");
    let greeting = |h: &Harness, word: &str| {
        h.send(ALT_LEFT);
        h.wait_for(word, 5);
        let screen = h.screen();
        let at = screen.rfind(word).unwrap() + word.len();
        screen[at..].split(';').next().unwrap().to_string()
    };
    // The id and the bridge key.
    let first = greeting(&h, "began ");
    h.text("block\r");
    h.send(ALT_RIGHT);
    let note_is = |h: &Harness, want: &str| {
        h.text("clear; aiparty note get ran; echo done-$?\r");
        h.wait_for(want, 5);
    };
    std::thread::sleep(Duration::from_millis(1500));
    note_is(&h, "done-0");
    h.text("clear; aiparty note rm ran\r");
    note_is(&h, "done-1");
    h.quit();

    // Same conversation, same key, and the old block doesn't run again.
    let h = Harness::start_with(&dir, &dir, &[], &env);
    h.wait_for("claude", 5);
    assert_eq!(greeting(&h, "resumed "), first);
    std::thread::sleep(Duration::from_millis(1500));
    h.send(ALT_RIGHT);
    note_is(&h, "done-1");
    // Asked for a new one: another conversation, another key.
    h.send(ALT_LEFT);
    h.send(b"\x1bp");
    h.text("new conversation");
    h.send(ENTER);
    h.wait_for("began c-", 5);
    h.send(ALT_RIGHT);
    let second = greeting(&h, "began ");
    assert_ne!(second, first);
    std::thread::sleep(Duration::from_millis(1500));
    h.quit();

    // It was never used, so it can't be continued: a new one starts.
    let h = Harness::start_with(&dir, &dir, &[], &env);
    h.wait_for("started a new conversation", 8);
    // Its tab is the one shown.
    h.wait_for("began c-", 5);
    assert!(!h.screen().contains(&second), "{}", h.screen());
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn diff_comments_reach_the_agent() {
    let dir = temp_dir("diff");
    let Some(()) = python_agent(&dir, "lossy", LOSSY_AGENT, "") else {
        return;
    };
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git").args(args).current_dir(&repo).output();
        assert!(ok.unwrap().status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
        "-qm",
        "x",
    ]);
    std::fs::write(repo.join("a.txt"), "one\nTWO\n").unwrap();
    std::fs::write(repo.join("new file.txt"), "fresh\n").unwrap();

    let h = Harness::start_in(&dir, &repo, &[]);
    agent_and_shell(&h, "lossy", "lossy ready");
    h.send(ALT_LEFT);
    h.wait_for("lossy ready", 5);
    h.send(b"\x1bg");
    h.wait_for("Changes · lossy", 3);
    h.wait_for("new file.txt", 5);
    // The added line, below the removed one.
    h.text("ljjj");
    h.text("c");
    h.text("too loud");
    h.send(ENTER);
    h.wait_for("✎ too loud", 3);
    // Closing asks about it; send it from there.
    h.send(ESC);
    h.wait_for("1 comment not sent", 3);
    h.text("s");
    h.wait_gone("Changes · lossy", 3);
    h.wait_for("a.txt:2: too loud", 15);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Asks twice, taking single keys, and says what it got. Blinks a bullet
/// while it waits, like Claude Code.
const ASKING_AGENT: &str = r#"
import os, select, time, tty
tty.setraw(0)
out = lambda s: os.write(1, s.replace("\n", "\r\n").encode())
time.sleep(1.5)
for n in (1, 2):
    out(f"\x1b[2J\x1b[HStep {n}: go on? (y/n)")
    on = False
    while not select.select([0], [], [], 0.6)[0]:
        on = not on
        out("\x1b7\x1b[5;1H" + ("●" if on else " ") + " editing\x1b8")
    key = os.read(0, 1).decode()
    out(f"\nstep {n} got {key!r}\n")
    time.sleep(0.6)
out("all answered")
time.sleep(60)
"#;

#[test]
fn inbox_answers_only_the_prompt_on_screen() {
    let dir = temp_dir("inbox");
    let Some(()) = python_agent(
        &dir,
        "asker",
        ASKING_AGENT,
        "idle_patterns = ['\\(y/n\\)\\s+●?\\s*editing']\n",
    ) else {
        return;
    };
    let h = Harness::start(&dir, &[]);
    h.send(b"\x1by");
    h.wait_for("No agent is waiting", 3);
    h.send(ESC);
    h.wait_gone("No agent is waiting", 3);
    agent_and_shell(&h, "asker", " asker ");
    h.send(b"\x1by");
    h.wait_for("Step 1: go on?", 8);
    h.wait_for("1 agent ", 3);
    std::thread::sleep(Duration::from_millis(700));
    // The wait isn't started over by every blink.
    assert!(!h.screen().contains("No agent"), "{}", h.screen());
    // Pressed three times, it still answers only the first question.
    h.text("yyy");
    h.wait_for("Step 2: go on?", 5);
    std::thread::sleep(Duration::from_millis(1200));
    assert!(h.screen().contains("Step 2: go on?"), "{}", h.screen());
    h.text("n");
    // Answered: nothing waits any more, and the inbox stays open.
    h.wait_for("No agent is waiting", 5);
    h.send(ESC);
    h.send(ALT_LEFT);
    h.wait_for("step 2 got 'n'", 5);
    h.wait_for("all answered", 5);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_huge_wait_timeout_is_harmless() {
    let dir = temp_dir("wait-max");
    shell_tabs(&dir, &["busy", "waiter"]);
    let h = Harness::start(&dir, &[]);
    h.text("while :; do echo tick; sleep 0.2; done\r");
    h.wait_for("tick", 5);
    std::thread::sleep(Duration::from_millis(1500));
    h.wait_for("working", 5);
    h.send(ALT_RIGHT);
    h.text(&format!("aiparty wait 1 --timeout {}\r", u64::MAX));
    std::thread::sleep(Duration::from_millis(1000));
    // aiparty still runs, and the command still waits.
    h.send(b"\x03");
    h.text("echo alive-$((6*7))\r");
    h.wait_for("alive-42", 5);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_program_that_reads_nothing_does_not_freeze_aiparty() {
    let dir = temp_dir("deaf");
    shell_tabs(&dir, &["deaf", "sender"]);
    let h = Harness::start(&dir, &[]);
    h.text("stty raw -echo; echo deaf-$((6*7)); sleep 300\r");
    h.wait_for("deaf-42", 5);
    h.send(ALT_RIGHT);
    // Far more than the kernel buffers for a terminal.
    h.text("head -c 300000 /dev/zero | tr '\\0' a | aiparty send 1 -\r");
    h.wait_for("queued", 5);
    std::thread::sleep(Duration::from_millis(4000));
    h.text("clear; echo alive-$((6*7))\r");
    h.wait_for("alive-42", 5);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Asks once for a single key, then prints the lines it gets.
const ONE_KEY_AGENT: &str = r#"
import sys, termios, tty
a = termios.tcgetattr(0)
print("Go on? (y/n)", flush=True)
tty.setcbreak(0)
k = sys.stdin.read(1)
termios.tcsetattr(0, termios.TCSANOW, a)
print("\033[2J\033[Hanswered " + k, flush=True)
for l in sys.stdin:
    print("got: " + l.strip(), flush=True)
"#;

#[test]
fn answering_a_prompt_is_not_a_draft() {
    let dir = temp_dir("onekey");
    if python_agent(&dir, "onekey", ONE_KEY_AGENT, "").is_none() {
        return;
    }
    let h = Harness::start(&dir, &[]);
    agent_and_shell(&h, "onekey", "Go on?");
    h.send(ALT_LEFT);
    std::thread::sleep(Duration::from_millis(1000));
    h.text("y");
    h.wait_for("answered y", 5);
    h.send(ALT_RIGHT);
    h.text("aiparty send 1 ping-$((3*3))\r");
    h.wait_for("queued", 5);
    h.send(ALT_LEFT);
    h.wait_for("ping-9", 10);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_output_can_be_cut_short() {
    let dir = temp_dir("pipe");
    shell_tabs(&dir, &["one"]);
    let h = Harness::start(&dir, &[]);
    // The reader is gone before anything is written.
    h.text("(sleep 0.5; aiparty tabs; echo code-$? >&2) | true\r");
    h.wait_for("code-0", 8);
    assert!(!h.screen().contains("panicked"), "{}", h.screen());
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Asks for a single key twice in a row, then prints the lines it gets.
const TWO_KEYS_AGENT: &str = r#"
import sys, termios, tty
a = termios.tcgetattr(0)
tty.setcbreak(0)
for i in "12":
    print("Go on " + i + "? (y/n)", flush=True)
    print("answered " + i + " " + sys.stdin.read(1), flush=True)
termios.tcsetattr(0, termios.TCSANOW, a)
print("\033[2J\033[Hall answered", flush=True)
for l in sys.stdin:
    print("got: " + l.strip(), flush=True)
"#;

#[test]
fn answering_prompts_in_a_row_is_not_a_draft() {
    let dir = temp_dir("twokeys");
    if python_agent(&dir, "twokeys", TWO_KEYS_AGENT, "").is_none() {
        return;
    }
    let h = Harness::start(&dir, &[]);
    agent_and_shell(&h, "twokeys", "Go on 1?");
    h.send(ALT_LEFT);
    std::thread::sleep(Duration::from_millis(1000));
    h.text("y");
    h.wait_for("Go on 2?", 5);
    std::thread::sleep(Duration::from_millis(1000));
    h.text("n");
    h.wait_for("all answered", 5);
    h.send(ALT_RIGHT);
    h.text("aiparty send 1 ping-$((3*3))\r");
    h.wait_for("queued", 5);
    h.send(ALT_LEFT);
    h.wait_for("ping-9", 10);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn text_typed_at_a_prompt_is_a_draft() {
    let dir = temp_dir("typed");
    // It blinks a bullet while it waits, as agents do.
    let script = "import threading, time\ndef blink():\n    for i in range(16):\n        print('\\0337\\033[1;1H' + '● '[i % 2] + '\\0338', end='', flush=True)\n        time.sleep(0.35)\nprint('  editing\\nGo on? (y/n)', flush=True)\nthreading.Thread(target=blink, daemon=True).start()\nwhile True:\n    l = input()\n    print('\\033[2J\\033[Hgot: ' + l, flush=True)\n";
    if python_agent(&dir, "typist", script, "").is_none() {
        return;
    }
    let h = Harness::start(&dir, &[]);
    agent_and_shell(&h, "typist", "Go on?");
    h.send(ALT_LEFT);
    std::thread::sleep(Duration::from_millis(1000));
    // Slowly, so that each key finds the prompt with the ones before it.
    for c in ["n", "o", "t"] {
        h.text(c);
        std::thread::sleep(Duration::from_millis(700));
    }
    h.send(ALT_RIGHT);
    h.text("aiparty send 1 ping-$((3*3))\r");
    h.wait_for("unsent text", 5);
    h.send(ALT_LEFT);
    h.send(ENTER);
    h.wait_for("got: not", 5);
    h.wait_for("ping-9", 10);
    assert!(!h.screen().contains("not["), "{}", h.screen());
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Asks the very same thing twice, on a cleared screen, without an echo.
const SAME_PROMPT_AGENT: &str = r#"
import sys, termios, tty
a = termios.tcgetattr(0)
tty.setcbreak(0)
for i in range(2):
    print("\033[2J\033[HOverwrite? (y/n)", flush=True)
    sys.stdin.read(1)
termios.tcsetattr(0, termios.TCSANOW, a)
print("\033[2J\033[Hall answered", flush=True)
for l in sys.stdin:
    print("got: " + l.strip(), flush=True)
"#;

#[test]
fn answering_the_same_prompt_twice_is_not_a_draft() {
    let dir = temp_dir("sameprompt");
    if python_agent(&dir, "repeater", SAME_PROMPT_AGENT, "").is_none() {
        return;
    }
    let h = Harness::start(&dir, &[]);
    agent_and_shell(&h, "repeater", "Overwrite?");
    h.send(ALT_LEFT);
    for _ in 0..2 {
        std::thread::sleep(Duration::from_millis(1000));
        h.text("y");
    }
    h.wait_for("all answered", 5);
    h.send(ALT_RIGHT);
    h.text("aiparty send 1 ping-$((3*3))\r");
    h.wait_for("queued", 5);
    h.send(ALT_LEFT);
    h.wait_for("ping-9", 10);
    h.quit();
    let _ = std::fs::remove_dir_all(&dir);
}
