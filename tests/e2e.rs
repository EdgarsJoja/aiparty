//! End-to-end tests: run the real binary in a pseudo-terminal, send keys,
//! and inspect the rendered screen. Config/state go to a temp directory.
#![cfg(unix)]

use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, PtySize, native_pty_system};

const ROWS: u16 = 32;
const COLS: u16 = 120;

struct Harness {
    parser: Arc<Mutex<vt100::Parser>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Box<dyn Child + Send + Sync>,
    dir: PathBuf,
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("aiparty-e2e-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

impl Harness {
    fn start(dir: &PathBuf, args: &[&str]) -> Harness {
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
        cmd.cwd(dir);
        cmd.env("XDG_CONFIG_HOME", dir.join("cfg"));
        cmd.env("XDG_DATA_HOME", dir.join("data"));
        cmd.env("XDG_STATE_HOME", dir.join("state"));
        cmd.env("SHELL", "/bin/sh");
        cmd.env("TERM", "xterm-256color");
        let child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);
        let parser = Arc::new(Mutex::new(vt100::Parser::new(
            NonZeroU16::new(ROWS).unwrap(),
            NonZeroU16::new(COLS).unwrap(),
            0,
        )));
        let writer = Arc::new(Mutex::new(pair.master.take_writer().unwrap()));
        let mut reader = pair.master.try_clone_reader().unwrap();
        {
            let parser = parser.clone();
            let writer = writer.clone();
            std::thread::spawn(move || {
                let _master = pair.master; // keep the pty open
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
            dir: dir.clone(),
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

    fn config(&self) -> String {
        std::fs::read_to_string(self.dir.join("cfg/aiparty/config.toml")).unwrap_or_default()
    }

    fn quit(mut self) {
        self.send(b"\x1bq"); // Alt+Q
        if self.screen().contains("Quit aiparty?") {
            self.send(b"y");
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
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
    assert!(h.config().contains("desktop = false"), "{}", h.config());

    // Appearance -> next theme.
    h.send(b"\t");
    h.send(DOWN);
    h.send(ENTER);
    h.wait_for("Border style", 3);
    h.send(RIGHT);
    assert!(
        h.config().contains("theme = \"catppuccin-macchiato\""),
        "{}",
        h.config()
    );

    // Keybindings: rebind "Previous tab" to Alt+H, then reset it.
    h.send(b"\t");
    h.send(DOWN);
    h.send(DOWN);
    h.send(ENTER);
    h.wait_for("Previous tab", 3);
    h.send(ENTER);
    h.wait_for("press a key", 3);
    h.send(b"\x1bh");
    assert!(h.config().contains("prev_tab = \"alt+h\""), "{}", h.config());
    h.send(b"\x1b[3~"); // Delete resets
    assert!(!h.config().contains("prev_tab"), "{}", h.config());
    h.send(ESC);
    h.wait_gone("Keybindings", 3);

    // Palette switches theme.
    h.send(b"\x1bp");
    h.wait_for("Command palette", 3);
    h.text("theme dracula");
    h.send(ENTER);
    assert!(h.config().contains("theme = \"dracula\""), "{}", h.config());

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
    // Alt+N jumps to it.
    h.send(b"\x1bn");
    h.wait_for("Proceed with edit?", 3);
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

    // Down twice -> [ Browse… ], Enter opens the picker at the current root.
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
    h.quit();
}
