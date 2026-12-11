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
    /// Send a message to another tab: aiparty send "<tab>" "<message>"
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
        /// [<tab>] <message> — the message is the last argument; a tab title
        /// with spaces may be given quoted or as several words.
        #[arg(required = true, num_args = 1..)]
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
                (false, n) if n >= 2 => {
                    let body = args.pop().unwrap_or_default();
                    // `aiparty send my tab "hi"`: the words before the message
                    // name the tab.
                    let to = args
                        .join(" ")
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    (to, body)
                }
                (true, _) => return Err("with --all, give only the message".into()),
                (false, _) => return Err("usage: aiparty send \"<tab>\" \"<message>\"".into()),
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
        let key = std::env::var(ipc::ENV_BRIDGE_KEY).unwrap_or_else(|_| "?".into());
        println!("{}", messaging::briefing(&ws, "(see `aiparty whoami`)", &key));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn send(all: bool, args: &[&str]) -> Result<Op, String> {
        to_op(Command::Send {
            all,
            no_enter: false,
            args: args.iter().map(|s| s.to_string()).collect(),
        })
    }

    fn targets(op: Result<Op, String>) -> (Vec<String>, String) {
        match op {
            Ok(Op::Send { to, body, .. }) => (to, body),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn send_takes_tab_titles_with_spaces() {
        assert_eq!(targets(send(false, &["2", "hi"])), (vec!["2".into()], "hi".into()));
        assert_eq!(
            targets(send(false, &["my tab", "hi"])),
            (vec!["my tab".into()], "hi".into())
        );
        // Unquoted: every word before the message names the tab.
        assert_eq!(
            targets(send(false, &["my", "tab", "hi there"])),
            (vec!["my tab".into()], "hi there".into())
        );
        assert_eq!(
            targets(send(false, &["my tab, web", "hi"])),
            (vec!["my tab".into(), "web".into()], "hi".into())
        );
        assert!(send(false, &["hi"]).is_err());
        assert!(send(true, &["web", "hi"]).is_err());
        assert_eq!(targets(send(true, &["hi"])), (vec![], "hi".into()));
    }
}
