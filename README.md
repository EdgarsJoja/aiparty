<img src="assets/aiparty.svg" width="112" alt="aiparty logo: a terminal cursor in a party hat">

# aiparty

A keyboard-driven terminal UI for running many CLI AI agents (Claude Code, Codex, Gemini, Aider, shells) side by side.
Each **tab** is a real terminal (PTY) and tabs are grouped into **workspaces**.

![aiparty: four agents in one workspace, one working, one waiting for approval](docs/screenshots/main.png)

## Install

```sh
make install                         # optimized build → ~/.local/bin/aiparty, plus icon and app menu entry
sudo make install PREFIX=/usr/local  # or system-wide
cargo install --path . --locked      # or via cargo → ~/.cargo/bin/aiparty
make uninstall                       # remove (same PREFIX as install)
```

## Run

```sh
aiparty                  # restore last session (or start a "default" workspace)
aiparty -w api           # open/create workspace "api"
aiparty --new x          # create workspace "x" in the current directory (renamed if "x" exists)
aiparty --no-restore     # start fresh (the saved session is replaced on quit)
```

## Screenshots

**Overview** (Alt+O): every tab of every workspace at a glance, each card showing the latest lines of its screen,
its status and how long it has been working. Tab jumps to the next agent that needs you.

![Overview](docs/screenshots/overview.png)

**Split view** (Alt+V): two to four tabs side by side, each terminal sized to its pane. Alt+J moves between panes
(or click one), Alt+Z zooms the focused pane, Alt+Shift+V takes a tab out of the view. In the overview, Space marks
cards and Enter opens the marked ones side by side.

![Split view](docs/screenshots/split.png)

**Search** (Alt+F, or `/` and `?` in copy mode): search the screen and scrollback as you type, `n` / `N` for the
next / previous match. Lowercase searches ignore case.

![Search in the scrollback](docs/screenshots/search.png)

**Workspaces** (Alt+M): every project gets its own set of tabs, with a live preview. A restored workspace starts its
agents the first time you open it, and launching aiparty in a folder where one of your tabs works opens that tab's
workspace.

![Workspace manager](docs/screenshots/workspaces.png)

**Tabs talking to each other**: `aiparty send`, `aiparty note` and `aiparty tabs` work from any tab, and messages
are delivered once the target is idle.

![aiparty CLI inside a tab](docs/screenshots/cli.png)

**Message board** (Alt+B): queued and delivered messages, approvals and shared notes.

![Message board](docs/screenshots/messages.png)

**Command palette** (Alt+P) and the **New tab** dialog (Alt+T):

![Command palette](docs/screenshots/palette.png)

![New tab dialog](docs/screenshots/new-tab.png)

**Themes**: two dozen built-in light and dark themes, which also recolour the agents' own output.

![Light theme](docs/screenshots/light.png)

The screenshots come from a scripted session of the real binary (`make screenshots`).

## Keys (all configurable)

| Key | Action |
|---|---|
| Alt+← / Alt+→ | previous / next tab |
| Alt+Shift+← / → | move tab |
| Alt+1…9 | go to tab N |
| Alt+↑ / Alt+↓ | previous / next workspace |
| Alt+T / Alt+W / Alt+R | new / close / rename tab (and set its role) |
| Alt+K | stop this tab's process (the tab stays; Enter starts it again) |
| Alt+M | workspace manager (`n` new, `e` edit name + root folder, `d` delete, `s` stop/start its processes, `/` filter) |
| Alt+O | overview: live thumbnails of every tab (Enter opens, Tab / Shift+Tab jump to the next / previous tab needing you, Space marks tabs to open side by side, `z` zoom, `x` message, `g` changes, `r` restart, `d` close, `w` this workspace / all, `s` sort by urgency, `/` filter) |
| Alt+V / Alt+Shift+V | split view: show another tab beside this one / take this one out |
| Alt+J / Alt+Z | split view: focus the next pane / zoom the focused one |
| Alt+P | command palette (actions, workspaces, tabs, themes) |
| Alt+N | jump to the next tab that needs input |
| Alt+Y | approval inbox: answer every waiting agent from one screen |
| Alt+B | message board (messages between tabs, approvals, shared notes; PgUp / PgDn or Shift+↑ / ↓ scroll a long message) |
| Alt+E | task board (shared tasks, claimed files) |
| Alt+G | changes of this tab: a diff viewer, with comments you can send to its agent |
| Alt+L | notification log (past toasts and agent alerts, incl. ones held back by DND) |
| Alt+X | send a message to other tabs |
| Alt+A | change the agent of this tab (restarts it in its current folder) |
| Alt+S | settings (Alt+, also works if your terminal passes it through) |
| Alt+D | do-not-disturb |
| Alt+PgUp / PgDn | scrollback (Esc to leave) |
| Alt+C | copy mode: select text with the keyboard (`/` `?` search, `n` / `N` next / previous match) |
| Alt+F | search the screen and scrollback (upward, newest match first) |
| Alt+Esc or Alt+I | passthrough mode (every key goes to the agent) |
| Alt+? (or Alt+/) | help |
| Alt+Q | quit (session is saved) |

**Mouse:** click a tab to open it, drag it to move it (Alt+Shift+← / → do the same from the keyboard), middle-click
to close it, scroll the wheel over the tab bar to switch tabs. Click the workspace name for the workspace manager. In
a pane, drag to select and copy, and scroll back with the wheel (over any pane of a split view). A click on a toast
opens the tab it is about (Alt+N does too). Shift + drag uses your terminal's own selection.

The first time aiparty runs, and in any workspace without tabs, a start screen lists the agent profiles: press 1–9
to start one in the workspace folder, or Enter for the first agent installed (programs not found on `PATH` are
marked).

The status bar shows the current tab's folder, its git branch and changed files (`⎇ main ±3 ↑1`), what the tab is
doing and for how long, and the keys that work right now: in a split view, in scrollback, in copy mode and search, on
the start screen, and in every dialog (the same keys as the dialog's own footer). Dialogs never cover it, and on a
narrow screen the tab details give way before the two most important keys do.

An exited or stopped tab restarts when you press Enter in it. *Restart tab*, *Restart tab with a new conversation*, *New
workspace*, *Edit workspace* and *Brief this agent* have no default key; run them from the palette or bind them in
Settings → Keybindings.

**Conversations continue.** aiparty remembers which conversation each Claude Code tab shows (also after `/clear`) and
continues it when the tab starts again: after quitting aiparty, stopping the tab or restarting it. Use *Restart tab with
a new conversation* to begin a new one. If a conversation can't be continued, because it was deleted or never used, a new
one starts and a toast says so. A continued tab starts in the folder the conversation belongs to. Other agents start a
new conversation, and so does an agent you started by hand in a shell tab.

If Alt doesn't work on macOS, enable "Option sends Esc+" in your terminal. The kitty keyboard protocol is used when
the terminal supports it.

## Choosing folders

Each tab remembers the folder you `cd` into: restarting the tab, restoring the session and the New tab dialog all
use it (on Linux this works with any shell; elsewhere the shell needs to report its folder with OSC 7).

Every folder field (workspace root, new-tab working directory) can be typed by hand (Tab completes) or picked
interactively: press **Ctrl+O** or the **Browse…** button. In the picker, Enter/→ opens a folder, ←/Backspace goes
up, typing filters (start with `.` to see hidden folders), and typing a path starting with `/` or `~` jumps there.
Choose **✓ Use this folder** to confirm. Workspaces are edited from the manager with `e`; when the root changes, tabs
that used the old root can follow it (effective when they restart).

## Tabs talking to each other

Tabs in the same workspace can share information, even when they run different agents in different folders.
Every tab gets an `aiparty` command (aiparty's own folder is put first on the tab's `PATH`):

```sh
aiparty tabs                       # number, title, agent, folder, status of every tab
aiparty send api "the schema changed, see note schema"   # by number, title or title prefix
aiparty send 2,3 "…"  /  aiparty send --all "…"  /  git diff | aiparty send web -
aiparty read web --lines 40        # end of another tab's screen
aiparty note set schema "users.id is a uuid now"   # notes shared by the workspace (saved)
aiparty note get schema  /  aiparty note list  /  aiparty note rm schema
aiparty wait api                   # block until that tab is idle, needs input or exits (--timeout, default 600 s)
aiparty messages                   # recent messages (--last N)
aiparty whoami                     # this tab and workspace

aiparty ask api "which port?"      # ask another agent and print its answer (--timeout, default 110 s)
aiparty reply 12 "8080"            # answer question #12
aiparty task add "write the client" --after 1 --for web     # the shared task board (saved)
aiparty task list  /  claim [3]  /  done 3 "<result>"  /  show 3  /  release 3  /  rm 3  /  clear
aiparty task add "parse URLs" --review quality,security     # only done once tabs with these roles pass it
aiparty review show 3  /  pass 3 "<note>"  /  changes 3 "<findings>"
aiparty claim src/ui "tests/*.rs" --for "new header"        # say which files you are editing
aiparty claims  /  aiparty unclaim src/ui  /  aiparty unclaim --all
aiparty diff web --stat            # another tab's changes
aiparty role "reviewer, doesn't edit"                       # what this tab is for
```

Also: `aiparty tabs --json`, `aiparty send --no-enter …` (type it without pressing Enter) and `aiparty note set key -`
(value from stdin).

A message is **typed into the target tab once it is idle** (no output, no approval prompt, and you haven't typed in it
for 2 s). It also waits while you have text typed in that tab that you haven't submitted, so it never gets sent along
with your draft. aiparty checks that Enter was taken (pressing it again if not), and if a message can't be delivered,
the sender is told. Agents see it as `[aiparty] Message from tab "api" (claude, ~/src/api) — reply with: aiparty send "api" …`.
For plain shells the header is left out, so `aiparty send 2 "make test"` simply runs the command.

**Questions.** `aiparty ask` waits for the other agent to run `aiparty reply`, and prints the answer. An answer that
comes after the timeout, or after the asking command was killed, arrives as a message instead. (In a shell tab it is
only shown on the message board: typed in, the shell would run it.) Asking a shell tab, or a tab that is itself waiting
for your answer, is refused. Questions and answers need your approval whenever messages do.

**Tasks** (Alt+E). A task can be claimed by one tab only, and not before the tasks it comes `--after` are done.
`aiparty task claim` without a number takes the next free one. An agent is told about a task meant for it (`--for`) as
soon as it can start, and whoever added a task is told when it is done. Closing a tab frees its unfinished tasks. In the
task board you can add tasks (`n`), mark them done (`x`), free them (`u`) and delete them (`d`).

**Reviews.** A task added with `--review quality,security` (or `v` in the task board) is not done when its owner says so.
Only a tab with its own git worktree can take it, and `aiparty task done` hands in the branch's commits. A tab with each
of those roles is then asked to review them, also one you open later. Once every verdict is in, the owner gets all
findings in one message and tries again, or the task is done and you are notified. Commits made during a review make its
verdicts invalid. After three rounds of changes aiparty stops and asks you: in the task board, `r` lets the owner go on
and `x` accepts the work as it is. Merging stays with you, and the close dialog warns if the branch has work that wasn't
reviewed. See [docs/workflows.md](docs/workflows.md) for ways to use this.

**Workflows.** *Start workflow* in the command palette (Alt+P, type `workflow`) sets all of this up. Choose a workflow, say
what should be done, choose which roles take part and which agents to use, and press Enter. aiparty makes a worktree, opens the tabs with
their roles and gives out the tasks. *Build and review*, *Quick review*, *Plan first*, *Test first* and *Bake-off* are built
in, and you can add your own in the config. *Checks* is a command, such as `cargo test`, that must pass before a reviewer
is asked. Only you can set it: it runs in the worktree, outside any agent. Merging or deleting the worktree closes the
workflow's tabs too. In a folder without git history the
agents work in the folder itself, and reviewers get no diff. To start one with a key, bind `start_workflow` in Settings.

**File claims** are hints, not locks: `aiparty claim` warns when another tab claimed overlapping files, and never stops
anyone from editing. They end when the tab's process does.

**Roles.** Give a tab a role in the new-tab or rename dialog (Alt+R, Tab), or with `aiparty role`. Other agents see it in
`aiparty tabs`, and the tab's own agent is told. Some roles come with instructions for the agent: `implementer`,
`quality`, `security`, `tester`, `judge` and `planner` (Tab completes them). Read, change and add
roles in Settings → Roles; they are kept in `~/.config/aiparty/roles/<name>.md`. Anything after a colon is extra: `security: only the parser`.

**Tabs with their own git worktree.** Fill in *New branch* in the new-tab dialog (Alt+T) and the tab opens in a new git
worktree on that branch, so agents don't overwrite each other's edits. It starts from the last commit of the chosen
folder: uncommitted changes there are not taken along. Worktrees are kept in `~/.local/share/aiparty/worktrees`. When
you close the tab you choose: keep the worktree, merge the branch into the one checked out in the original folder and
delete the worktree, or delete it without merging (asked again if work would be lost). A merge that would conflict, or
a worktree with uncommitted changes, is refused and the tab stays. Deleting a workspace keeps its worktrees.
`aiparty diff <tab>` shows everything such a tab did since it branched off; for other tabs, the uncommitted changes of
their folder.

**Reviewing a tab's work** (Alt+G, `g` in the overview, or `v` when closing a worktree tab). Files are on the left, the
diff on the right (one at a time on a narrow screen; ← → or Tab switch). `n` / `N` go to the next / previous hunk, also
into the next file, and `/` filters the files. `c` comments on the selected line; comments collect until `s` sends them
to the tab's agent as one message, which waits until the agent is idle. `r` reloads the diff and keeps your comments. As
with `aiparty diff`, a worktree tab shows everything since it branched off, other tabs the uncommitted changes of their
folder, which may include the work of other tabs there.

**Agents learn about this automatically.** When a tab starts, aiparty briefs the agent: Claude Code gets the briefing
through `--append-system-prompt`, while Codex, Gemini, Aider and similar agents get it as their first message once
they're idle. Each profile can change this (Settings → Agent profiles → briefing mode / args / header), and
`aiparty agent-help` prints the briefing for agents that missed it.

Agents you start **by hand in a shell tab** (type `claude` or `codex` at the prompt) are recognised too: aiparty
checks the tab's foreground program about once a second, and when it matches an agent profile's command the tab
behaves like that agent while it runs. The agent gets the briefing as its first message, incoming messages get the
header, and its approval prompts are recognised. The status bar shows `shell → claude`. When the agent exits, the
tab goes back to being a shell. You can turn this off with *Detect agents started from a shell* (Settings →
Messaging). Linux only for now.

**Approval.** Turn on *Require my approval for messages* (Settings → Messaging) to hold agent-sent messages until you
approve them in the message board (Alt+B, `a` approve, `A` approve all, `x` reject, `c` write a message). Each
workspace can override this (manager → `e` → *Approve agent messages*: as in Settings / always / never). Messages you
send yourself (Alt+X) are never held. Tabs with pending messages show `✉N` in the tab bar, and the status bar shows
`N to approve`.

Everything goes through a private Unix socket (`$XDG_RUNTIME_DIR/aiparty/<pid>.sock`, mode 0600); a tab can only
see and message tabs of its own workspace.

### Sandboxed agents (containers)

An agent running in a container (for example a podman wrapper) can't run `aiparty` and can't reach its socket. This
works without any setup: every agent profile (any profile with a command) is briefed, and the briefing explains a
fallback. If the `aiparty` command isn't available, the agent writes blocks in its reply, and aiparty reads them off
the screen. Marking a profile **Sandboxed** (Settings → Agent profiles) only makes the briefing blocks-only and
shorter. For a tab that was already running before it was briefed, run **Brief this agent about aiparty** from the
command palette (Alt+P). Agent profiles without their own needs-input pattern use the default ones, which cover
approval and folder-trust prompts, so a briefing is never typed into such a prompt.

```
[[aiparty:k7m2qx9a send 2]]
please regenerate the API client
[[/aiparty]]

[[aiparty:KEY tabs]]   [[aiparty:KEY read web 40]]   [[aiparty:KEY note get spec]]   [[aiparty:KEY note list]]
[[aiparty:KEY messages]]   [[aiparty:KEY whoami]]   [[aiparty:KEY note rm spec]]   [[aiparty:KEY note set spec]] … [[/aiparty]]
[[aiparty:KEY task list]]   [[aiparty:KEY task show 3]]   [[aiparty:KEY task claim 3]]   [[aiparty:KEY task release 3]]
[[aiparty:KEY review show 3]]   [[aiparty:KEY review pass 3]]   [[aiparty:KEY review changes 3]] … [[/aiparty]]
[[aiparty:KEY claim src/ui]]   [[aiparty:KEY unclaim src/ui]]   [[aiparty:KEY claims]]
[[aiparty:KEY ask web]] … [[/aiparty]]   [[aiparty:KEY reply 12]] … [[/aiparty]]
[[aiparty:KEY task add]] title, then details [[/aiparty]]   [[aiparty:KEY task done 3]] result [[/aiparty]]
[[aiparty:KEY send all]] … [[/aiparty]]     [[aiparty:KEY send 2,3]] … [[/aiparty]]
```

`KEY` is a random key that each tab gets when it starts. The briefing tells the agent its key, and it is also in
`$AIPARTY_BRIDGE_KEY`. Blocks without the tab's own key are ignored. This means a block that only appears in
something the agent shows, such as a file, a web page or a diff, never runs. Each block runs once. Answers to queries (`tabs`, `read`, `note get`…) are typed back into the agent as a message
starting with `[aiparty] Result of …`, and errors as `[aiparty] Error in …`. A block that only sends gets no answer.
Messages *to* a sandboxed agent tell it to reply with a block; other agents are told to use `aiparty send`, with the
block as a fallback. Approval and
workspace scoping work exactly as they do for the CLI. Nothing inside the container needs to change.

If you *can* change the container, the full CLI also works there: mount `$AIPARTY_SOCKET` at the same path, pass
`AIPARTY_SOCKET`, `AIPARTY_TAB` and `AIPARTY_WORKSPACE`, and mount the `aiparty` binary. It needs a glibc image, or
build a static one with `--target x86_64-unknown-linux-musl`.

## Notifications

aiparty watches every tab and notifies you when an agent **needs input** (an approval prompt matching the profile's
regex, or the agent rings the bell), **finishes** a long run, or **crashes**. Channels: desktop notification, terminal
bell + OSC 9/777, in-app toast, plus a badge on the tab and the workspace. When a tab you aren't looking at starts
needing you, the terminal frame flashes, and the terminal's title says how many tabs wait (`(2!) aiparty · api`); both
can be turned off in Settings → Appearance. The same toast raised again is counted (`×3`) instead of repeated, and
toasts that don't fit are summed up as "+N more". There's a cooldown per tab, and DND
(Alt+D) silences everything except badges. The line beside the logo names the next tab that needs you and since when (Alt+N or a
click opens it; waiting and crashed tabs go first), or else who has been working longest. By default the tab you are looking at doesn't notify.

"Finished" means it worked for at least 30 s and then stayed quiet for 5 s. You are not told while work goes on: when
Claude Code says it is still busy (e.g. its sub-agents run in the background), a message is about to be typed in, or the
tab handed its task in or gave its review. You hear of the task itself when it is done, or when it needs you. Prompts are
told at once. All of this can be toggled in **Settings → Notifications**, and each agent profile can
opt out with `notify = false`.

**Approval inbox** (Alt+Y). Lists every agent that waits for you, in all workspaces, longest wait first, with the live
screen of the selected one. Digits, `y`, `n`, the arrows and Enter go to that agent, and `x` sends it Esc (Esc itself
closes the inbox). Once it is answered, the next one is shown. Tab / Shift+Tab change agent and `o` opens its tab. A key
is sent only while the agent still shows the prompt you see, and a prompt that just appeared takes no keys for half a
second, so a second key press never answers the next question.

## Config

`~/.config/aiparty/config.toml` (written with defaults on first run, and edited by the Settings screen):

```toml
theme = "catppuccin-mocha"

[notifications]
desktop = true
on_needs_input = true
cooldown_secs = 30

[keys]
next_tab = "alt+l alt+right"      # space-separated list of chords

[[profile]]
name = "claude"
command = "claude"
icon = "✻"
idle_patterns = ['Do you want to|\(y/n\)']
notify = true
```

Other tables are `[general]` (default shell and folder, session restore, scrollback), `[appearance]` (border style,
ASCII icons, `show_logo`, status bar, popup dimming, `flash_attention`, `terminal_title`) and `[messaging]`; profiles also take `args`, `env`, `briefing`, `briefing_args`, `resume_args`,
`message_header` and `sandboxed`. Everything is editable in the Settings screen (Alt+S), which is the easiest way to
discover the options.

**Themes** (24): dark: catppuccin-mocha/macchiato/frappe, tokyo-night, tokyo-night-storm, gruvbox-dark, nord,
dracula, one-dark, solarized-dark, rose-pine, rose-pine-moon, kanagawa, everforest-dark, monokai, github-dark; light:
catppuccin-latte, solarized-light, github-light, gruvbox-light, rose-pine-dawn, one-light, tokyo-night-day,
everforest-light. Each theme also sets the 16 terminal colours used for tab output, so text from shells and agents
stays readable on light themes (Settings → Appearance shows them). Running programs pick their own light/dark colours
when they start (aiparty answers their background query and sets `COLORFGBG`), so restart agents after switching
between light and dark.

Add your own in `~/.config/aiparty/themes/<name>.toml` (aiparty raises the contrast of any colour that would be hard
to read):

```toml
base = "github-light"
accent = "#ff8800"
# optional: the 16 terminal colours (black, red, green, yellow, blue, magenta, cyan, white, then the bright ones)
# ansi = ["#24292f", "#cf222e", …]
```

Session state lives in `~/.local/share/aiparty/state.json` and logs in `~/.local/state/aiparty/aiparty.log`.

## Development

```sh
cargo run --release -- -w api                # run from source
cargo test                                   # unit + snapshot tests, end-to-end tests (real binary in a PTY)
cargo insta review                           # after a deliberate UI change: accept the new screen snapshots
cargo test --test e2e dump_screens -- --ignored --nocapture   # print every screen for a visual check
cargo clippy --all-targets -- -D warnings
```

Code layout: `app/` (state + event loop; `delivery.rs` and `cli_requests.rs` hold messaging, `mouse.rs`,
`copy_mode.rs` and `search.rs` the pane interactions), `git.rs` (branch and changes, read in the background), `action.rs` / `keymap.rs` (all input goes through `Action`), `model.rs`
(workspaces, tabs), `pty/` (PTY sessions, status heuristics), `cli.rs` / `ipc.rs` / `messaging.rs` (the `aiparty`
CLI, its socket server, the message queue and notes), `notify.rs`, `theme.rs`, `config.rs`, `persistence.rs`, `ui/`
(one file per view, including `overview.rs`; `dialogs/` holds the dialogs, one per file; `snapshot_tests.rs` renders
whole screens with `TestBackend` and compares them with `ui/snapshots/`). See [PLAN.md](PLAN.md) for the design
and the roadmap.
