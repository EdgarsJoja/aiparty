# aiparty — Rust TUI orchestrator for CLI AI agents

> **Status:** v1 is implemented (milestones 1–9 and 8b, plus the overview from §9). This document records the design as built and the remaining work (see §8 and §9).

## 1. Context & Goals

Running several CLI AI agents at once (Claude Code, Codex CLI, Gemini CLI, Aider, plain shells) means juggling terminal windows or tmux setups that weren't built for this. **aiparty** is one keyboard-driven TUI where:

- each **tab** is a real terminal (a PTY) running one agent or shell,
- tabs are grouped into **workspaces** (usually one per project or task),
- **Alt+←/→** switches tabs, and every action works from the keyboard,
- a **Workspace Manager** view lets you create, delete, rename and browse workspaces,
- the look is modern and polished: rounded borders, status indicators and fuzzy search,
- **notifications** tell you when an agent needs input or finishes,
- several **themes** can be switched live,
- a **Settings** screen turns notifications on or off and holds the other general preferences.

Non-goals for v1: replacing tmux in general, remote/SSH sessions, mouse-first UX (mouse support is a bonus).

## 2. Tech Stack

The dependency list is kept small on purpose. Several widgets planned as crates are written by hand.

| Concern | Choice | Notes |
|---|---|---|
| TUI framework | `ratatui` 0.30 | crossterm comes in as ratatui's re-export (`ratatui::crossterm`), not as a direct dependency |
| PTY spawning | `portable-pty` | Cross-platform PTY with resize support |
| VT emulation | `vt100` | `ui/terminal_view.rs` renders a `vt100::Screen` itself (no `tui-term`) |
| Event loop | `std::sync::mpsc` + threads | No async runtime (see §3) |
| Fuzzy matching | hand-written `fuzzy.rs` | Used for the palette, the profile picker, the workspace and overview filters and the folder picker |
| Text input | hand-written `ui/input.rs` | Name and command fields in dialogs |
| Spinners / popups | hand-written | Braille spinner frames and a centered `Clear` + `Block` |
| Themes | hand-defined palettes in `theme.rs` | Catppuccin flavours, Tokyo Night, Gruvbox, Nord, Dracula and others, plus user themes |
| Config / state | `serde`, `toml`, `serde_json`, `directories` | XDG paths |
| Text width | `unicode-width` | Wide characters in tab titles and dialogs |
| Patterns | `regex` | Per-profile `idle_patterns` |
| Errors / logging | `color-eyre`, `tracing`, `tracing-subscriber` | Logs go to a file, never to stdout (that would corrupt the TUI) |
| CLI args | `clap` | The `aiparty` TUI flags plus the `aiparty tabs/send/read/note/…` subcommands |
| Notifications | `notify-rust` | Desktop notifications (D-Bus on Linux, native on macOS/Windows) |

## 3. Architecture

```
┌──────────────── main.rs ────────────────┐
│ clap → CLI subcommand (cli.rs) or TUI:  │
│ load config/state → App::run()          │
└─────────────────────────────────────────┘
         │
         ▼
┌─────────────── App (app/) ────────────────────────────────┐
│ state: Vec<Workspace>, active_ws, modes: Vec<Mode> (a     │
│        stack of overlays; empty = normal), theme, keymap  │
│ loop:  rx.recv_timeout(until next tick, or one frame if a │
│        redraw is pending) on one mpsc channel, drain up   │
│        to 256 queued events → update → draw if dirty      │
│        (≤60 fps); 100 ms tick for status                  │
└───────────────────────────────────────────────────────────┘
   ▲ AppEvent::Input           ▲ AppEvent::PtyOutput / PtyExit      ▲ AppEvent::Ipc(req, reply_tx)
   │                           │                                    │
┌──┴── input thread ──┐ ┌──────┴── PtySession (pty/session.rs) ─┐ ┌─┴── ipc.rs (Unix socket) ─┐
│ crossterm           │ │ portable-pty master + child            │ │ one thread per client;    │
│ event::read()       │ │ reader thread → vt100 parser           │ │ the `aiparty` CLI talks   │
│ (event.rs)          │ │ (Arc<Mutex<…>>), coalesced notify      │ │ to it; messaging.rs owns  │
└─────────────────────┘ │ writer, resize(rows, cols)             │ │ the queue and notes       │
                        └────────────────────────────────────────┘ └───────────────────────────┘
```

**Data model** (`model.rs`, plus `AgentStatus` in `pty/status.rs` and `AgentProfile` in `config.rs`):
```rust
struct Workspace { name, root_dir: PathBuf, tabs: Vec<Tab>, active_tab: usize, created_at: u64 /* unix secs */,
                   messages: Vec<Message>, notes: BTreeMap<String, String>, approval: Option<bool>, started: bool }
struct Tab { id: TabId /* u64 */, title, custom_title, profile, cwd: PathBuf, session: Option<PtySession>,
             status: AgentStatus, detected: Option<String> /* agent started by hand in a shell */, … }
enum AgentStatus { Starting, Working, Idle, NeedsInput, Exited(i32) }
struct AgentProfile { name, command, args, env, icon, idle_patterns: Vec<String> /* compiled once, cached */,
                      notify, briefing: Option<BriefingMode>, briefing_args, resume_args, message_header: Option<bool>, sandboxed }
```

Overlays are a stack of `Mode`s (Manager, Overview, Settings, Palette, Help, Board, NewTab, WorkspaceForm, DirPicker,
Rename, Confirm, ProfileEditor, Compose, ChangeAgent); the last one receives input.

**Key design points**
- **Every tab's PTY keeps running** in the background. Background tabs still update their parser, so switching tabs is instant. A restored workspace starts its tabs the first time it becomes active (`App::ensure_started`), which keeps startup fast.
- **Input routing**: the keymap checks each key event first. Global chords (Alt+…) are handled by the app; everything else is encoded back into bytes (`key_to_bytes`: arrows, Ctrl, Alt, function keys, paste) and written to the active PTY. **Passthrough mode** (Alt+Esc toggle) sends *every* key to the agent, for programs that need Alt+arrows.
- **Resize**: on `Event::Resize`, compute the terminal-pane `Rect` and resize every PTY and parser to it, because tabs share one viewport.
- **Rendering**: the app redraws only when a dirty flag is set by input, PTY output from the *active* tab (or any tab while the Manager is open), or a status change. A 100 ms tick drives spinners; while any tab is working it also redraws, which keeps Overview thumbnails live.
- **Status detection** (heuristic, `pty/status.rs`): `Working` = output in the last ~1.5 s (output within 400 ms of a keystroke counts as echo, not work); `Idle` = no output, or a program silent for 2 s after start; `NeedsInput` = after 300 ms of quiet, the last 8 screen lines match a profile's `idle_patterns` (profiles without their own use the default approval / folder-trust patterns). NeedsInput is checked before Working. Shown as a coloured dot or spinner on each tab.
- **Exited tabs** stay open and show "exited (code) — press Enter to restart, Alt+W to close". **Stopped tabs** (Alt+K, or Manager `s` for a whole workspace) look the same with "stopped — Enter start", and late exit events don't overwrite them.

### Notifications
- A `Notifier` (`notify.rs`) subscribes to `AgentStatus` transitions and fires on these events:
  - `→ NeedsInput`: "claude in backend-api is waiting for input" (a BEL from the program counts too),
  - `Working → Idle` after a run longer than N seconds, once it is clear that nothing goes on (`Stop::verdict`): "task finished",
  - `→ Exited(code≠0)`: "agent crashed".
- Channels, each switched on or off separately: **desktop** (`notify-rust`), **terminal bell / OSC 9 / OSC 777** (works over SSH and in kitty, wezterm and iTerm), and **in-app toast** (a small popup in the corner for ~4 s, plus a badge on the tab and on the workspace in the Manager).
- Rules: by default, the tab you are looking at doesn't notify on any channel (`notify_visible_tab`). Per-event toggles. A cooldown per tab (default 30 s) prevents spam. "Do not disturb" mode (Alt+D) keeps in-app badges and silences everything else.
- A per-profile override is allowed, for example `notify = false` on a plain shell profile.

### Themes
- `Theme` struct with semantic colour slots (`bg`, `surface`, `fg`, `muted`, `accent`, `accent_fg`, `border`, `border_focused`, `tab_active_bg`, `tab_active_fg`, `tab_inactive_fg`, `success`, `warning`, `error`, `info`, `selection_bg`, `selection_fg`) plus `ansi: [Color; 16]`. Widgets use only these slots and never hard-coded colours.
- Built-in themes (24): Catppuccin Mocha / Macchiato / Frappé / Latte, Tokyo Night (+ Storm, Day), Gruvbox Dark / Light, Nord, Dracula, One Dark / Light, Solarized Dark / Light, Rosé Pine (+ Moon, Dawn), Kanagawa, Everforest Dark / Light, Monokai, GitHub Dark / Light.
- User themes: `~/.config/aiparty/themes/*.toml` files that override any slot (and `ansi`) and inherit from a base theme; colours that would be hard to read get their contrast raised.
- The theme also sets the 16 terminal colours used to draw tab output, and `COLORFGBG` plus answers to background-colour queries tell programs whether the background is light or dark.
- Live switching: ←/→ on the Theme setting applies each theme immediately; the palette ("Theme: …") applies on Enter.

## 4. UI Layout

```
 ◆ backend-api   1 ● planner   2 ⠋ coder ✉1   3 ! reviewer   4 ○ shell                               1/3
╭─ ⠋ coder ─────────────────────────────────────────────────────────────────────────────────────────────╮
│                                                                                                      │
│                         active tab's terminal (vt100 view)                                           │
│                                                                                                      │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────╯
 NORMAL  ~/src/backend │ claude          Alt+←/→ tabs  Alt+T new  Alt+M workspaces  Alt+P palette  Alt+S settings  Alt+? help
```

- **Tab bar**: the workspace name on the left (`◆`), then numbered tabs. On the right is `N/M` (the workspace position), preceded by the names of other workspaces that need you, as many as fit (`! api 2 · web +1  1/3`, where the number counts tabs waiting for input). A tab that has been working for 10 s or more shows for how long (`coder 4m`). The active tab uses the theme's `tab_active_bg`/`tab_active_fg` slots. The icon shows the status: `○` starting, spinner = working, `●` idle (green when something happened while you weren't looking), `!` needs input in a warning colour, `◌` exited cleanly, `✕` crashed. `✉N` counts messages waiting for approval. Every icon has an ASCII fallback. Tabs that overflow scroll, with `‹ ›` markers.
- **Tab bar extras**: tabs with the same title get a muted suffix telling them apart (the last folder of their directory, or the git branch when that is the same too: `coder ·api`, `coder ·web`). Tabs shown in a split view (other than the active one) are underlined. The bar's geometry is computed once (`tabbar::hits`) for both drawing and mouse clicks.
- **Terminal frame**: the active tab's icon and title in the border. It flashes in the warning colour for about a second when a tab you aren't looking at starts needing input (Settings → Appearance, off during DND). While scrolled back, the border says when new output arrived below.
- **Split view** (Alt+V): 2–4 tabs side by side (`Workspace::panes`, by tab id): two in columns, three as a large pane plus two stacked, four in a grid; stacked on narrow screens. The active tab is always shown; switching to a tab that isn't puts it in the focused pane. Each terminal is resized to its pane. Zoom (Alt+Z) shows the focused pane alone. Saved with the session.
- **Start screen**: a workspace without tabs (and aiparty's first run, when no config.toml existed) lists the profiles with numbers (1–9 start one in the workspace folder, Enter the first agent found on `PATH`) and five key shortcuts.
- **Status bar**: mode badge (NORMAL, PASSTHROUGH, SCROLL, COPY, SEARCH, or the open overlay: WORKSPACES, SETTINGS, OVERVIEW, MESSAGES, NEW TAB, CONFIRM…), `DND`, unread-notifications and `N to approve` badges, cwd, git branch and changed files (read by a background `git status` every 5 s, `git.rs`), profile (`shell → claude` for a detected agent), what the tab is doing and for how long, and key hints for the situation (split view, scrollback, exited tab, copy mode with or without a selection, search, the start screen, messages to approve, another tab needing you). In an overlay the hints are the overlay's own: each overlay has one `hints()` function (dispatched by `ui::mode_hints`) that feeds both its footer and the status bar, and that follows its state (focused field, selected row, filter, marks). Overlays are laid out above the status bar (`ui::overlay_screen`) and the bar is drawn last, so it is never dimmed or covered. Hints that don't fit are dropped, least important first, with "…"; on a narrow screen the tab details (profile, then git, then folder) give way so the first two hints always show.
- **Terminal title**: `aiparty · <workspace>`, prefixed with `(N!)` when tabs wait for input; the terminal's own title is saved on start and restored on quit (XTWINOPS 22/23).
- **Dialogs** share their helpers (`ui/mod.rs`): one list highlight, one fuzzy-match highlight (`fuzzy_spans`), one button style, and footers that drop the hints that don't fit (`footer`).
- **Workspace Manager** (Alt+M, full-screen overlay):
  ```
  ╭─ Workspaces ───────────────╮╭─ Preview ───────────────────────╮
  │ / filter…                  ││ backend-api                      │
  │ ● backend-api      4 tabs ⠋││ ~/src/backend · created 2d ago   │
  │   frontend         2 tabs  ││ tabs:  ● claude  ⠋ codex  ○ shell│
  │   docs-rewrite     1 tab  !││ (live mini-snapshot of active tab)│
  ╰────────────────────────────╯╰──────────────────────────────────╯
   ↑↓/jk move · Enter open · n new · e edit · d delete · s stop/start · / filter · Esc close
  ```
  - `●` marks the active workspace; a spinner or `!` after the tab count shows activity, and `· stopped` marks a stopped workspace.
  - `s` **stops** the workspace after a confirm: every process is killed but the tabs stay, as `Stopped` (`◌ stopped — Enter start`). Stopped tabs never start by themselves, not even after a relaunch (`stopped` is saved in state.json). Enter starts one tab; `s` on a stopped workspace starts them all.
  - `n` opens a **New Workspace dialog**: name, root dir (with path completion and a folder picker), and optional starting tabs (pick profiles from a checklist). `e` (or `r`) edits name, root folder and the approval override.
  - `d` asks for confirmation: "Delete 'frontend' and stop 2 running process(es)?" (Yes / No).
  - `/` filters the list with fuzzy matching as you type.
- **Overview** (Alt+O): a grid of live thumbnails of every tab, see §9 item 6.
- **New Tab dialog** (Alt+T): a fuzzy list of agent profiles (claude, codex, gemini, aider, shell, custom…). You can override the cwd.
- **Command palette** (Alt+P): every action, workspace, tab and theme, fuzzy searchable. This is the fallback for anything you forget.
- **Help overlay** (Alt+?): a keymap cheat sheet generated from the live keymap.
- **Settings screen** (Alt+S): a full-screen overlay with a category sidebar on the left and the options on the right.
  ```
  ╭─ Settings ────────╮╭─ Notifications ────────────────────────────╮
  │   General         ││ Desktop notifications           [✓]        │
  │ ▸ Notifications   ││ Terminal bell / OSC 9 / OSC 777 [✓]        │
  │   Messaging       ││ In-app toasts                   [✓]        │
  │   Appearance      ││ Notify on: needs input          [✓]        │
  │   Agent profiles  ││ Notify on: task finished        [✓]        │
  │   Keybindings     ││   …only if it ran longer than   ‹ 30s ›    │
  │                   ││ Notify on: agent crashed        [✓]        │
  │                   ││ Notify for the visible tab      [ ]        │
  │                   ││ Cooldown per tab                ‹ 30s ›    │
  │                   ││ [ Send test notification ]                 │
  ╰───────────────────╯╰────────────────────────────────────────────╯
   ↑↓ move · Space toggle / ←→ change · Tab categories · Esc close
  ```
  - **General**: default shell, default workspace dir, restore session on start, confirm before closing a running agent, scrollback lines (new tabs).
  - **Notifications**: everything shown above.
  - **Messaging**: tabs can message each other, require my approval for messages, brief agents at startup, detect agents started from a shell, toast when a message is delivered.
  - **Appearance**: theme (applied live), border style (rounded/plain/thick/double), ASCII icons (no Unicode symbols), status bar on or off.
  - **Agent profiles**: list, add, edit and delete profiles (command, args, icon, idle patterns, notify override, briefing mode and args, message header, sandboxed).
  - **Keybindings**: shows every binding. Press Enter on one, then press the new chord to rebind it (Del resets it). Conflicts are flagged.
  - Setting widgets are toggle, stepper/select (`‹ value ›`), text input and button. Changes apply immediately and are written to `config.toml`.

## 5. Default Keymap (global, configurable)

| Key | Action |
|---|---|
| Alt+← / Alt+→ | Previous / next tab |
| Alt+Shift+← / → | Move the current tab left / right |
| Alt+1…9 | Jump to tab N |
| Alt+↑ / Alt+↓ | Previous / next workspace |
| Alt+T | New tab (profile picker) |
| Alt+W | Close tab (confirms if the agent is running) |
| Alt+K | Stop the tab's process, keep the tab (confirms if it is running; Enter starts it again) |
| Alt+R | Rename tab |
| Alt+M | Workspace Manager |
| Alt+O | Overview of all tabs |
| Alt+P | Command palette |
| Alt+A | Change the agent of the current tab (restarts it) |
| Alt+B | Message board (messages between tabs, notes) |
| Alt+X | Send a message to other tabs |
| Alt+Y | Approval inbox: answer waiting agents in all workspaces (`src/ui/inbox.rs`) |
| Alt+G | Diff viewer: the tab's changes, with review comments for its agent (`src/diff.rs`, `src/ui/diff.rs`) |
| Alt+N | Jump to the next tab that needs input |
| Alt+Esc (or Alt+I) | Toggle passthrough mode |
| Alt+PgUp / PgDn | Scroll back / forward (scrollback mode) |
| Alt+C | Copy mode (keyboard selection; `/` `?` search, `n` / `N`) |
| Alt+F | Search the screen and scrollback (upward: newest match first) |
| Alt+V / Alt+Shift+V | Split view: add a tab beside this one / take the focused one out |
| Alt+J / Alt+Z | Split view: focus the next pane / zoom the focused pane |
| Alt+S (or Alt+,) | Settings |
| Alt+D | Toggle Do-Not-Disturb |
| Alt+? (or Alt+/) | Help |
| Alt+Q | Quit (confirms; saves state) |

Defaults live in `Action::default_keys` (`src/action.rs`). Restart tab (also with a new conversation), New/Edit workspace, Brief agent and Send test notification have no default chord and are reached through the palette.

Inside overlays: arrows or `hjkl`, Enter, Esc, Tab/Shift+Tab between fields. No action requires a mouse, but the mouse works where it is natural: the tab bar (click, drag to reorder, middle-click to close, wheel), panes (select, wheel, click to focus a split pane), toasts (click opens their tab) and the overview (hover, click, wheel).

A key the user binds wins over a default that uses the same chord (defaults are applied first), so a new default never takes a key away.

Terminal caveat: the app turns on the kitty keyboard protocol (`PushKeyboardEnhancementFlags`) when the terminal supports it, so Alt combos are reliable. It also documents that macOS Terminal/iTerm must be set to "Option sends Esc+".

## 6. Config & Persistence

- `~/.config/aiparty/config.toml`: theme, keymap overrides, agent profiles, defaults.
  ```toml
  theme = "catppuccin-mocha"

  [general]
  default_shell = ""            # empty = $SHELL
  default_workspace_dir = ""    # empty = the launch folder
  restore_session = true
  confirm_close_running = true
  scrollback_lines = 10000

  [notifications]
  desktop = true
  bell = true
  toasts = true
  on_needs_input = true
  on_finished = true
  finished_min_secs = 30
  on_crash = true
  notify_visible_tab = false
  cooldown_secs = 30

  [appearance]
  border_style = "rounded"      # rounded | plain | thick | double
  ascii_icons = false
  show_logo = true              # the header; a badge on screens under 60×24
  show_status_bar = true

  [messaging]
  enabled = true
  require_approval = false
  briefing = true
  toast_on_delivery = false
  detect_agents = true

  [keys]
  next_tab = "alt+right"

  [[profile]]
  name = "claude"
  command = "claude"
  icon = "✻"
  idle_patterns = ['Do you want to']
  # also: args, env, notify, briefing ("args" | "first-message" | "none"), briefing_args, resume_args, message_header, sandboxed
  ```
- `~/.local/share/aiparty/state.json`: workspaces (name, root, created, notes, approval override) and tabs (title, profile, cwd, order, active indices, conversation). This is saved on every structural change (debounced) and on quit. At startup, workspaces are restored and their tabs are respawned. This is a restart, not a reattach, until daemon mode exists (see the ideas section), but Claude Code tabs continue their conversation: its id comes from `~/.claude/sessions/<pid>.json` (`src/claude_sessions.rs`). Claude Code reuses the system prompt recorded when the conversation began, so the tab keeps its bridge key, and the blocks that ran already are saved so that the reprinted ones don't run again.
- `~/.local/state/aiparty/aiparty.log`: tracing output.

## 7. Project Structure

```
aiparty/
├── Cargo.toml · Makefile · rustfmt.toml · PLAN.md · README.md
├── .github/workflows/ci.yml   # fmt, clippy -D warnings, test, release build
├── docs/screenshots/          # README images
├── scripts/render_screenshots.py
├── tests/e2e.rs               # end-to-end tests
└── src/
    ├── main.rs            # clap, terminal setup/teardown, panic hook restore
    ├── cli.rs             # `aiparty tabs/send/read/note/wait/messages/whoami/agent-help` client
    ├── app/               # App state, event loop, update()
    │   ├── mod.rs         #   state, sessions, event loop, actions, status ticks
    │   ├── delivery.rs    #   message queue, bridge blocks, agent detection, typing messages in
    │   └── cli_requests.rs #  answers to `aiparty …` CLI requests
    ├── event.rs           # AppEvent enum, input thread
    ├── action.rs          # Action enum, names, descriptions, default keys: the single dispatch point
    ├── keymap.rs          # chord parsing, key→Action, key→PTY bytes
    ├── config.rs          # config.toml + profiles
    ├── persistence.rs     # state.json load/save
    ├── model.rs           # Workspace, Tab
    ├── fuzzy.rs           # fuzzy matcher
    ├── roles.rs · roles/  # role briefs
    ├── workflow.rs        # workflow definitions, built-in and from config.toml
    ├── checks.rs          # runs the user's check command
    ├── ipc.rs             # Unix socket server, request/response types
    ├── messaging.rs       # message queue, approval, notes
    ├── notify.rs          # Notifier, channels, cooldown/DND rules
    ├── theme.rs           # Theme slots, built-ins, user theme loading
    ├── pty/{mod,session,status}.rs   # PtySession, AgentStatus and its heuristics
    └── ui/
        ├── mod.rs           # root render, layout
        ├── tabbar.rs · statusbar.rs · toast.rs · help.rs
        ├── terminal_view.rs # vt100 screen rendering + scrollback
        ├── manager.rs       # Workspace Manager
        ├── overview.rs      # Overview grid (Alt+O)
        ├── dialogs/         # one file per dialog (new_tab + change agent, workspace_form, rename, confirm,
        │                    # profile_editor, compose); mod.rs holds the shared field widgets
        ├── dir_picker.rs    # folder browser for every directory field (Tab completes typed paths)
        ├── input.rs         # single-line text input
        ├── palette.rs       # command palette
        ├── board.rs         # message board (Alt+B)
        └── settings.rs      # Settings screen and its widgets
```

Every input path goes through `Action`, so keymaps, the palette and the help screen share one source of truth.

## 8. Implementation Milestones

1. ✅ **Skeleton**: cargo init, dependencies, terminal setup/teardown with a panic hook, empty ratatui frame, Alt+Q to quit.
2. ✅ **One terminal tab**: `PtySession` with portable-pty spawning `$SHELL`, a vt100 parser, the terminal view, `key_to_bytes` input forwarding, resize, and bracketed paste. *Exit check: vim, htop and `claude` all render and respond correctly.*
3. ✅ **Tabs**: several sessions, the tab bar, Alt+←/→, Alt+1…9, Alt+T/W/R, exited-tab handling.
4. ✅ **Workspaces + Manager**: the model, Alt+↑/↓, the Manager overlay (list, preview, n/r/d, fuzzy filter), confirm dialogs.
5. ✅ **Profiles, config & themes**: config.toml, the profile picker, the `Theme` slot system, built-in and user themes, keymap overrides.
6. ✅ **Persistence**: save/restore state.json, CLI flags (`-w`, `--new`, `--no-restore`).
7. ✅ **Status & notifications**: status detection with spinners, the `Notifier` (desktop, bell/OSC, toasts), badges, cooldown and DND, the Alt+N jump.
8. ✅ **Settings screen**: sidebar and categories, the toggle/stepper/input widgets, live apply and save to config, theme preview, keybinding rebinding, the profile editor.
9. ✅ **Polish**: the command palette, the help overlay, scrollback mode, status bar hints, passthrough mode.
10. ✅ **Quality**: unit tests (keymap parsing, `key_to_bytes`, model operations, persistence round-trip, notifier rules such as cooldown, DND and the visible-tab rule, theme parsing); ratatui `TestBackend` snapshot tests with `insta` for the tab bar, manager, settings and dialogs; CI (fmt, clippy, test).
    *Status:* done. Unit tests across most modules, `tests/e2e.rs`, CI (fmt, clippy, test, release build), and `insta` snapshot tests of whole screens rendered with `TestBackend` (`src/ui/snapshot_tests.rs`, using `App::for_test`, which starts no processes).

## 8b. ✅ Cross-tab communication

Tabs of a workspace talk through the `aiparty` CLI (`tabs`, `send`, `read`, `note`, `wait`, `messages`, `whoami`,
`agent-help`),
served by the running app over a private Unix socket and limited to the caller's workspace. Messages are queued
and typed into the target once it is idle; an optional approval step (global, per-workspace override) holds
agent-sent messages for review in the message board (Alt+B). Humans send with Alt+X, optionally including the
end of the current tab's screen, to one tab or several (this covers "broadcast input"). Agents are briefed at
start (`--append-system-prompt` for Claude Code, a first message for other agents).

On top of messages (`src/app/collab.rs`, `src/collab.rs`): questions that wait for their answer (`ask` / `reply`, which
are messages of their own kind, so approval and the log cover them), a task board with atomic claims and dependencies
(`task`, Alt+E), advisory file claims (`claim`), roles (`role`) and `diff` of another tab's work.

Reviews (`task add --review`, `review`): a task goes from claimed to *in review* when its owner hands in the commits of
its worktree's branch, and is done once a tab with each role passed that commit. Roles can carry instructions
(`src/roles.rs`, built-in ones in `src/roles/`). These rules guide agents that cooperate; they are not a security
boundary, since every tab runs as the same user. See `docs/workflows.md`.

Workflows (`src/workflow.rs`, `src/app/workflow.rs`, the *Start workflow* dialog) make the worktree, open the tabs with
their roles and add the tasks. The user's check command (`src/checks.rs`) runs on handed-in work before reviewers are
asked. It can only come from the dialog or config.toml, never from an agent, because it runs outside their permissions.

Possible follow-ups: an MCP server on the same socket; agents opening tabs (`spawn`, with approval and a limit); event
subscriptions (tell me when a tab exits); a limit on agent-to-agent exchanges without the user.

## 9. Future Ideas (post-v1, ordered by estimated value)

Notifications, themes and the Settings screen are now part of v1 (above). These remain for later:

1. ✅ **Git worktree per tab**: *New branch* in the new-tab dialog creates `git worktree add` on a new branch so parallel agents don't overwrite each other. The tab is named after the branch, and closing it offers keep, merge or delete (`src/worktree.rs`).
2. **Daemon / detach mode**: a client-server split (a Unix socket, like tmux), so agents survive closing the TUI or an SSH drop. `aiparty attach`.
3. ✅ **Split panes**: 2–4 tabs side by side (Alt+V, Alt+J, Alt+Z, Alt+Shift+V); overview marks (Space) open as a split. See §4.
4. **Prompt snippets / templates**: a palette of saved prompts with variables (`{{file}}`), inserted into the active agent.
5. **Workspace templates**: "Full-stack": claude in `./api`, codex in `./web`, a shell running `npm run dev`. One key spins the whole set up.
6. ✅ **Overview mode** (Alt+O): a grid of live thumbnails of every tab across workspaces, showing status at a glance. Cards show the bottom of each screen; grouped by workspace or sorted by urgency (`s`), all workspaces or the current one (`w`); Tab / Shift+Tab jump between cards that need you; filter, zoom, message, restart or close from the grid. Cards grow to fill the screen when there are few tabs, show how long ago a quiet tab last printed something, and work with the mouse; Space marks cards and Enter opens them as a split view. Follow-up: typing into a zoomed card.
7. ✅ **Scrollback search & copy mode**: copy mode (Alt+C) with vim-style motions and selection, copy via OSC 52 or a clipboard tool; incremental search (Alt+F, `/`, `?`, `n`, `N`, smart case) with every match highlighted.
8. **Session transcripts**: optionally log each tab's output to a file, searchable later.
9. ✅ **Git status**: branch, changed files and ahead/behind of the current tab's folder in the status bar; the branch also tells same-named tabs apart in the tab bar.
10. **Cost/usage panel**: read token or cost data where agents expose it (for example the Claude Code status line or its JSON output).
11. **Hooks**: run a script when an agent goes idle, exits or needs input (Slack ping, sound).
12. ✅ **Mouse support**: click / drag / middle-click tabs, wheel, select text, focus split panes, click toasts, overview hover and click.
13. **Theme gallery / import**: import themes from popular terminal theme formats (base16, iTerm2 `.itermcolors`).

## 10. Risks

- **VT fidelity**: complex TUIs such as Claude Code's Ink UI may hit `vt100` gaps. So far, testing real agents early (milestone 2) has found nothing that needs a switch. `vt100` is used directly; there is no `TerminalEmulator` trait yet. If fidelity becomes a problem, add that trait first and then use `alacritty_terminal` as the fallback.
- **Alt-key conflicts**: some agents and shells use Alt+arrows for word movement. Mitigation: passthrough mode and a configurable keymap.
- **Status heuristics are fuzzy**: mitigation is per-profile regexes, and `Idle` versus `Working` is based only on output timing.
- **Performance with many tabs**: each tab costs two threads (PTY reader and exit waiter) and one parser, which is fine for dozens. Cap scrollback per tab (configurable, default 10k lines).

## 11. Verification

- `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test` (unit tests and `tests/e2e.rs`; this is what CI runs).
- `make screenshots` regenerates `docs/screenshots/` after UI changes (it runs the ignored `screenshots` e2e test, then `scripts/render_screenshots.py`).
- Manual end-to-end run with `cargo run`:
  1. Open `$SHELL` and confirm that `vim`, `htop` and `ls --color` render correctly and that resize reflows.
  2. Alt+T → `claude`: the agent runs, accepts input, and the status icon changes between working and idle.
  3. Open 3 tabs, cycle them with Alt+←/→, jump with Alt+2, close one with Alt+W.
  4. Alt+M: create a workspace, rename it, filter, switch to it with Enter, delete it (the confirm dialog kills its agents).
  5. Quit and restart: workspaces and tabs come back.
  6. In a background tab, run an agent prompt that asks for approval: a desktop notification, a toast and a `!` badge appear. With "Desktop notifications" turned off in Settings (Alt+S), only the toast and badge appear. With DND (Alt+D) on, only the badge appears.
  7. Settings → "Send test notification" works. Close and reopen the app: the settings were kept in config.toml.
  8. Settings → Appearance: scrolling through the themes previews each one live. Pick Gruvbox, restart, and Gruvbox is still active. Drop a user theme into `themes/`; it appears in the list.
  9. Navigate the whole flow with the mouse unplugged (keyboard only).
- Test in at least kitty/wezterm (kitty protocol) and one legacy terminal (gnome-terminal, xterm) to confirm Alt handling.
