#![allow(clippy::collapsible_if)]

mod action;
mod app;
mod checks;
mod claude_sessions;
mod cli;
mod clipboard;
mod collab;
mod config;
mod diff;
mod event;
mod fuzzy;
mod git;
mod ipc;
mod keymap;
mod messaging;
mod model;
mod notify;
mod persistence;
mod pty;
mod roles;
mod theme;
mod ui;
mod workflow;
mod worktree;

use std::io::{Write, stdout};
use std::sync::Mutex;

use clap::Parser;
use color_eyre::eyre::Result;
use ratatui::crossterm::{
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, KeyboardEnhancementFlags,
        PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::supports_keyboard_enhancement,
};

/// aiparty — a keyboard-driven TUI for running many CLI AI agents side by side.
#[derive(Parser, Debug)]
#[command(version, about)]
pub struct Cli {
    /// Open (or create) the workspace with this name on start.
    #[arg(short, long)]
    pub workspace: Option<String>,
    /// Create a new workspace with this name (in the current directory) on start.
    #[arg(long = "new")]
    pub new_workspace: Option<String>,
    /// Ignore the saved session and start fresh.
    #[arg(long)]
    pub no_restore: bool,
    /// Client commands, used from inside a tab to talk to other tabs.
    #[command(subcommand)]
    pub command: Option<cli::Command>,
}

fn init_logging() {
    let Some(dir) = config::state_dir() else { return };
    let _ = std::fs::create_dir_all(&dir);
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("aiparty.log"))
    else {
        return;
    };
    let _ = tracing_subscriber::fmt()
        .with_writer(Mutex::new(file))
        .with_ansi(false)
        .try_init();
}

fn main() -> Result<()> {
    color_eyre::install()?;
    let mut cli = Cli::parse();
    if let Some(cmd) = cli.command.take() {
        std::process::exit(cli::run(cmd));
    }
    init_logging();

    // No config yet: aiparty was never run here; it opens on its welcome screen.
    let first_run = config::config_dir().is_some_and(|d| !d.join("config.toml").exists());
    let (cfg, config_path, config_warning) = config::load_or_create();
    let (state, state_warning) = if cli.no_restore || !cfg.general.restore_session {
        (None, None)
    } else {
        persistence::load()
    };

    let mut terminal = ratatui::init();
    let kitty = supports_keyboard_enhancement().unwrap_or(false);
    let mut out = stdout();
    let _ = execute!(out, EnableBracketedPaste, EnableMouseCapture);
    if kitty {
        let _ = execute!(
            out,
            PushKeyboardEnhancementFlags(
                KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
            )
        );
    }

    // Make sure a panic leaves the terminal usable (ratatui::init restores raw
    // mode / alt screen; we also pop the keyboard flags).
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let mut o = stdout();
        let _ = execute!(
            o,
            PopKeyboardEnhancementFlags,
            DisableBracketedPaste,
            DisableMouseCapture
        );
        prev_hook(info);
    }));

    let result = app::App::new(cfg, config_path, state, &cli, &terminal, first_run).and_then(|mut app| {
        if let Some(w) = &config_warning {
            app.notifier.toast_for(
                "config.toml has an error (see the log)",
                w,
                notify::Level::Error,
                std::time::Duration::from_secs(20),
            );
        }
        if let Some(w) = &state_warning {
            app.notifier.toast_for(
                "The saved session can't be read (see the log)",
                w,
                notify::Level::Error,
                std::time::Duration::from_secs(20),
            );
        }
        app.run(&mut terminal)
    });

    if kitty {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(out, DisableBracketedPaste, DisableMouseCapture);
    let _ = out.flush();
    ratatui::restore();
    result
}
