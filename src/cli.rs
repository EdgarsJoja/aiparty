//! `aiparty <subcommand>`: client commands used from inside a tab (by agents
//! or by you) to talk to the other tabs of the workspace.

use std::io::Read;

use clap::Subcommand;

use crate::ipc::{self, Op};
use crate::messaging;

#[derive(Subcommand, Debug)]
pub enum Command {
    /// List the tabs in this workspace.
    Tabs {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Send a message to another tab: aiparty send <tab> "<message>"
    ///
    /// <tab> is a number, a title or a unique title prefix; several tabs can be
    /// given comma-separated. Use `-` as the message to read it from stdin.
    /// The message is typed into the tab once it is idle.
    Send {
        /// Send to every other tab in the workspace (then only give the message).
        #[arg(long)]
        all: bool,
        /// Paste the message without pressing Enter.
        #[arg(long)]
        no_enter: bool,
        /// [<tab>] <message>
        #[arg(required = true, num_args = 1..=2)]
        args: Vec<String>,
    },
    /// Show the end of another tab's screen.
    Read {
        tab: String,
        #[arg(long, default_value_t = 40)]
        lines: usize,
    },
    /// Show recent messages in this workspace.
    Messages {
        #[arg(long, default_value_t = 20)]
        last: usize,
    },
    /// Notes shared by all tabs of the workspace.
    #[command(subcommand)]
    Note(NoteCommand),
    /// Wait until a tab is idle (or needs input, or exited).
    Wait {
        tab: String,
        #[arg(long, default_value_t = 600)]
        timeout: u64,
    },
    /// Show which tab and workspace you are in.
    Whoami,
    /// Print the instructions given to agents about working with other tabs.
    AgentHelp,
}

#[derive(Subcommand, Debug)]
pub enum NoteCommand {
    /// Set a note (`-` reads the value from stdin).
    Set { key: String, value: String },
    /// Print a note.
    Get { key: String },
    /// List all notes.
    List,
    /// Delete a note.
    Rm { key: String },
}

fn stdin_if_dash(v: String) -> Result<String, String> {
    if v == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s).map_err(|e| e.to_string())?;
        Ok(s.trim_end().to_string())
    } else {
        Ok(v)
    }
}

fn to_op(cmd: Command) -> Result<Op, String> {
    Ok(match cmd {
        Command::Tabs { .. } => Op::Tabs,
        Command::Whoami => Op::WhoAmI,
        Command::Read { tab, lines } => Op::Read { tab, lines },
        Command::Messages { last } => Op::Messages { last },
        Command::Wait { tab, timeout } => Op::Wait {
            tab,
            timeout_s: timeout,
        },
        Command::Note(NoteCommand::Set { key, value }) => Op::NoteSet {
            key,
            value: stdin_if_dash(value)?,
        },
        Command::Note(NoteCommand::Get { key }) => Op::NoteGet { key },
        Command::Note(NoteCommand::List) => Op::NoteList,
        Command::Note(NoteCommand::Rm { key }) => Op::NoteRm { key },
        Command::Send {
            all,
            no_enter,
            mut args,
        } => {
            let (to, body) = match (all, args.len()) {
                (true, 1) => (vec![], args.remove(0)),
                (false, 2) => {
                    let body = args.remove(1);
                    let to = args[0]
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    (to, body)
                }
                (true, _) => return Err("with --all, give only the message".into()),
                (false, _) => return Err("usage: aiparty send <tab> \"<message>\"".into()),
            };
            Op::Send {
                to,
                all,
                body: stdin_if_dash(body)?,
                enter: !no_enter,
            }
        }
        Command::AgentHelp => unreachable!(),
    })
}

/// Run a client command; returns the process exit code.
pub fn run(cmd: Command) -> i32 {
    if let Command::AgentHelp = cmd {
        let ws = std::env::var(ipc::ENV_WORKSPACE).unwrap_or_else(|_| "?".into());
        println!("{}", messaging::briefing(&ws, "(see `aiparty whoami`)"));
        return 0;
    }
    let json = matches!(cmd, Command::Tabs { json: true });
    let result = to_op(cmd).and_then(ipc::call);
    match result {
        Ok(r) if r.ok => {
            match (json, r.data) {
                (true, Some(d)) => println!("{}", serde_json::to_string_pretty(&d).unwrap_or_default()),
                _ => {
                    if !r.text.is_empty() {
                        println!("{}", r.text)
                    }
                }
            }
            0
        }
        Ok(r) => {
            eprintln!("aiparty: {}", r.text);
            1
        }
        Err(e) => {
            eprintln!("aiparty: {e}");
            2
        }
    }
}
