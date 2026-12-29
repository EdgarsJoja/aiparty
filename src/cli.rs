//! `aiparty <subcommand>`: client commands used from inside a tab (by agents
//! or by you) to talk to the other tabs of the workspace.

use std::io::Read;

use clap::Subcommand;

use crate::ipc::{self, Op, ReviewOp, TaskOp};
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
    /// Ask another agent something and wait for its answer: aiparty ask "<tab>" "<question>"
    ///
    /// Prints the answer. If none comes in time, it arrives as a message later.
    Ask {
        tab: String,
        /// `-` reads it from stdin.
        question: String,
        /// Seconds. The default stays below the 2 minutes many agents give a command.
        #[arg(long, default_value_t = 110)]
        timeout: u64,
    },
    /// Answer a question another tab asked: aiparty reply <number> "<answer>"
    Reply {
        #[arg(value_parser = crate::collab::parse_id)]
        id: u64,
        /// `-` reads it from stdin.
        answer: String,
    },
    /// The workspace's shared task board.
    #[command(subcommand)]
    Task(TaskCommand),
    /// Review a task that was handed in: see the work, then pass it or ask for changes.
    #[command(subcommand)]
    Review(ReviewCommand),
    /// Tell the other tabs which files you are working on.
    ///
    /// This is a hint, not a lock: it warns when another tab claimed the same
    /// files. Claims end when the tab's process does.
    Claim {
        /// Files, folders or patterns (*, ? and **; quote them).
        #[arg(required = true)]
        paths: Vec<String>,
        /// What for.
        #[arg(long = "for", default_value = "")]
        reason: String,
    },
    /// Give up claims on files.
    Unclaim {
        #[arg(required_unless_present = "all")]
        paths: Vec<String>,
        /// Give up all of this tab's claims.
        #[arg(long, conflicts_with = "paths")]
        all: bool,
    },
    /// List the files tabs have claimed.
    Claims {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show another tab's changes: its worktree's work, or its folder's uncommitted changes.
    Diff {
        tab: String,
        /// Only list the files and how much changed.
        #[arg(long)]
        stat: bool,
    },
    /// Show or set this tab's role, e.g. "reviewer, doesn't edit" ("" clears it).
    ///
    /// Some roles come with instructions: implementer, quality, security, tester,
    /// judge, planner, and your own in ~/.config/aiparty/roles/<name>.md. More can be
    /// added after a colon: "security: only the parser".
    Role { role: Option<String> },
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

#[derive(Subcommand, Debug)]
pub enum ReviewCommand {
    /// Show the task, where the work is, and its diff.
    Show {
        #[arg(value_parser = crate::collab::parse_id)]
        id: u64,
    },
    /// The work is fine.
    Pass {
        #[arg(value_parser = crate::collab::parse_id)]
        id: u64,
        /// Remarks that need no action (`-` reads from stdin).
        #[arg(default_value = "")]
        note: String,
    },
    /// Something has to change first.
    Changes {
        #[arg(value_parser = crate::collab::parse_id)]
        id: u64,
        /// What and why (`-` reads from stdin).
        findings: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum TaskCommand {
    /// Add a task.
    Add {
        title: String,
        /// More about it (`-` reads from stdin).
        #[arg(long, short, default_value = "")]
        details: String,
        /// Tasks that must be done first, e.g. 1,2
        #[arg(long, value_delimiter = ',', value_parser = crate::collab::parse_id)]
        after: Vec<u64>,
        /// The tab that should do it (it is told once the task can start).
        #[arg(long = "for")]
        to: Option<String>,
        /// Roles that review the work before the task is done, e.g. quality,security
        #[arg(long, default_value = "")]
        review: String,
    },
    /// List the tasks.
    List {
        /// Older finished ones too.
        #[arg(long)]
        all: bool,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show a task with its details and result.
    Show {
        #[arg(value_parser = crate::collab::parse_id)]
        id: u64,
    },
    /// Take a task (without a number: the next free one).
    Claim {
        #[arg(value_parser = crate::collab::parse_id)]
        id: Option<u64>,
    },
    /// Finish a task, or hand it in if it gets reviewed (`-` reads the result from stdin).
    Done {
        #[arg(value_parser = crate::collab::parse_id)]
        id: u64,
        #[arg(default_value = "")]
        result: String,
    },
    /// Give a task back.
    Release {
        #[arg(value_parser = crate::collab::parse_id)]
        id: u64,
    },
    /// Delete a task.
    Rm {
        #[arg(value_parser = crate::collab::parse_id)]
        id: u64,
    },
    /// Delete all finished tasks.
    Clear,
}

fn to_task_op(cmd: TaskCommand) -> Result<TaskOp, String> {
    Ok(match cmd {
        TaskCommand::Add {
            title,
            details,
            after,
            to,
            review,
        } => TaskOp::Add {
            title,
            details: stdin_if_dash(details)?,
            after,
            to,
            reviews: crate::roles::parse_list(&review)?,
        },
        TaskCommand::List { all, .. } => TaskOp::List { all },
        TaskCommand::Show { id } => TaskOp::Show { id },
        TaskCommand::Claim { id } => TaskOp::Claim { id },
        TaskCommand::Done { id, result } => TaskOp::Done {
            id,
            result: stdin_if_dash(result)?,
        },
        TaskCommand::Release { id } => TaskOp::Release { id },
        TaskCommand::Rm { id } => TaskOp::Rm { id },
        TaskCommand::Clear => TaskOp::Clear,
    })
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
        Command::Ask { tab, question, timeout } => Op::Ask {
            tab,
            body: stdin_if_dash(question)?,
            timeout_s: timeout,
        },
        Command::Reply { id, answer } => Op::Reply {
            id,
            body: stdin_if_dash(answer)?,
        },
        Command::Task(t) => Op::Task { task: to_task_op(t)? },
        Command::Review(r) => Op::Review {
            review: match r {
                ReviewCommand::Show { id } => ReviewOp::Show { id },
                ReviewCommand::Pass { id, note } => ReviewOp::Pass {
                    id,
                    text: stdin_if_dash(note)?,
                },
                ReviewCommand::Changes { id, findings } => ReviewOp::Changes {
                    id,
                    text: stdin_if_dash(findings)?,
                },
            },
        },
        Command::Claim { paths, reason } => Op::Claim {
            paths,
            reason,
            cwd: std::env::current_dir().ok(),
        },
        Command::Unclaim { paths, .. } => Op::Unclaim {
            paths,
            cwd: std::env::current_dir().ok(),
        },
        Command::Claims { .. } => Op::Claims,
        Command::Diff { tab, stat } => Op::Diff { tab, stat },
        Command::Role { role } => Op::Role { set: role },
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

/// Print a line; returns the exit code. Whoever reads it may stop early
/// (`aiparty diff web | head`), which is no error.
fn print(text: &str) -> i32 {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    match writeln!(out, "{text}").and_then(|_| out.flush()) {
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => {
            eprintln!("aiparty: {e}");
            2
        }
        _ => 0,
    }
}

/// Run a client command; returns the process exit code.
pub fn run(cmd: Command) -> i32 {
    if let Command::AgentHelp = cmd {
        let ws = std::env::var(ipc::ENV_WORKSPACE).unwrap_or_else(|_| "?".into());
        let key = std::env::var(ipc::ENV_BRIDGE_KEY).unwrap_or_else(|_| "?".into());
        return print(&messaging::briefing(&ws, "(see `aiparty whoami`)", "", &key));
    }
    let json = matches!(
        cmd,
        Command::Tabs { json: true }
            | Command::Claims { json: true }
            | Command::Task(TaskCommand::List { json: true, .. })
    );
    let result = to_op(cmd).and_then(ipc::call);
    match result {
        Ok(r) if r.ok => match (json, r.data) {
            (true, Some(d)) => print(&serde_json::to_string_pretty(&d).unwrap_or_default()),
            _ if r.text.is_empty() => 0,
            _ => print(&r.text),
        },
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
