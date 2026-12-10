# aiparty — Rust TUI orchestrator for CLI AI agents

> **Status:** v1 is implemented (milestones 1–9 and 8b). This document records the design as built and the remaining work (see §8 and §9).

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
| Fuzzy matching | hand-written `fuzzy.rs` | Used for the palette, the profile picker and the workspace filter |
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
┌─────────────── App (app.rs) ──────────────────────────────┐
│ state: Vec<Workspace>, active_ws, mode (Normal/Manager/   │
│        Palette/Help/Settings/Board/Dialog), theme, keymap │
│ loop:  rx.recv_timeout(min(frame, tick)) on one mpsc      │
│        channel, drain up to 256 queued events → update    │
│        → draw if dirty (≤60 fps); 100 ms tick for status  │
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

**Data model** (`model/`):
```rust
struct Workspace { id: Uuid, name: String, root_dir: PathBuf, tabs: Vec<Tab>, active_tab: usize, created_at }
struct Tab { id: Uuid, title: String, profile: String, cwd: PathBuf, session: Option<PtySession>, status: AgentStatus }
enum AgentStatus { Starting, Working, Idle, NeedsInput, Exited(i32) }
struct AgentProfile { name, command, args, env, icon, idle_patterns: Vec<Regex> }
```

**Key design points**
- **Every tab's PTY keeps running** in the background. Background tabs still update their parser, so switching tabs is instant. A restored workspace starts its tabs the first time it becomes active (`App::ensure_started`), which keeps startup fast.
- **Input routing**: the keymap checks each key event first. Global chords (Alt+…) are handled by the app; everything else is encoded back into bytes (`key_to_bytes`: arrows, Ctrl, Alt, function keys, paste) and written to the active PTY. **Passthrough mode** (Alt+Esc toggle) sends *every* key to the agent, for programs that need Alt+arrows.
- **Resize**: on `Event::Resize`, compute the terminal-pane `Rect` and resize every PTY and parser to it, because tabs share one viewport.
- **Rendering**: the app redraws only when a dirty flag is set by input, PTY output from the *active* tab, or a status change. A 100 ms tick drives spinners.
- **Status detection** (heuristic): `Working` = output in the last ~1.5 s; `Idle` = no output; `NeedsInput` = the last screen lines match a profile's `idle_patterns`, such as a "Do you want to…" prompt or a `>` prompt box. Shown as a coloured dot or spinner on each tab.
- **Exited tabs** stay open and show "exited (code) — press Enter to restart, Alt+W to close".

### Notifications
- A `Notifier` (`notify/mod.rs`) subscribes to `AgentStatus` transitions and fires on these events:
  - `→ NeedsInput`: "claude in backend-api is waiting for input",
  - `Working → Idle` after a run longer than N seconds: "task finished",
  - `→ Exited(code≠0)`: "agent crashed".
- Channels, each switched on or off separately: **desktop** (`notify-rust`), **terminal bell / OSC 9 / OSC 777** (works over SSH and in kitty, wezterm and iTerm), and **in-app toast** (a small popup in the corner for ~4 s, plus a badge on the tab and on the workspace in the Manager).
- Rules: by default, no desktop notification for the tab you are looking at. Per-event toggles. A cooldown per tab (default 30 s) prevents spam. "Do not disturb" mode (Alt+D) keeps in-app badges and silences everything else.
- A per-profile override is allowed, for example `notify = false` on a plain shell profile.

### Themes
- `Theme` struct with semantic colour slots (`bg`, `fg`, `accent`, `muted`, `border`, `border_focused`, `tab_active_bg`, `success`, `warning`, `error`, `selection`, …). Widgets use only these slots and never hard-coded colours.
- Built-in themes (20): Catppuccin Mocha / Macchiato / Frappé / Latte, Tokyo Night (+ Storm), Gruvbox Dark / Light, Nord, Dracula, One Dark, Solarized Dark / Light, Rosé Pine (+ Moon), Kanagawa, Everforest Dark, Monokai, GitHub Dark / Light.
- User themes: `~/.config/aiparty/themes/*.toml` files that override any slot and inherit from a base theme.
- Live switching from Settings or the palette ("Theme: …"), with a preview while scrolling through the list. The terminal content keeps the agents' own colours; the theme styles the app chrome.

## 4. UI Layout

```
╭─ aiparty ─ ◆ backend-api ───────────────────────────── 3 workspaces ─╮
│ ● claude  │ ⠋ codex │ ○ shell │ ! aider │  +                          │  ← tab bar (status icons)
├──────────────────────────────────────────────────────────────────────┤
│                                                                      │
│                 active tab's terminal (vt100 view)                   │
│                                                                      │
├──────────────────────────────────────────────────────────────────────┤
│ NORMAL  ~/src/backend  │ claude-code │ Alt+←/→ tabs  Alt+M workspaces  Alt+P palette  Alt+? help │
╰──────────────────────────────────────────────────────────────────────╯
```

- **Tab bar**: the active tab is highlighted in the theme's accent colour; the icon shows the status (`●` idle, spinner = working, `!` needs input in a warning colour, `✕` exited). Tabs that overflow scroll, with `‹ ›` markers.
- **Status bar**: mode badge, cwd, profile, context-sensitive key hints, and a passthrough indicator.
- **Workspace Manager** (Alt+M, full-screen overlay):
  ```
  ╭─ Workspaces ───────────────╮╭─ Preview ───────────────────────╮
  │ / filter…                  ││ backend-api                      │
  │ ▸ backend-api      4 tabs ●││ ~/src/backend · created 2d ago   │
  │   frontend         2 tabs  ││ tabs:  ● claude  ⠋ codex  ○ shell│
  │   docs-rewrite     1 tab  !││ (live mini-snapshot of active tab)│
  ╰────────────────────────────╯╰──────────────────────────────────╯
   ↑↓/jk move · Enter open · n new · r rename · d delete · / filter · Esc close
  ```
  - `n` opens a **New Workspace dialog**: name, root dir (with path completion), and optional starting tabs (pick profiles from a checklist).
  - `d` asks for confirmation: "Delete 'frontend' and kill 2 running agents? [y/N]".
  - `/` filters the list with fuzzy matching as you type.
- **New Tab dialog** (Alt+T): a fuzzy list of agent profiles (claude, codex, gemini, aider, shell, custom…). You can override the cwd.
- **Command palette** (Alt+P): every action, workspace and tab, fuzzy searchable. This is the fallback for anything you forget.
- **Help overlay** (Alt+?): a keymap cheat sheet generated from the live keymap.
- **Settings screen** (Alt+S): a full-screen overlay with a category sidebar on the left and the options on the right.
  ```
  ╭─ Settings ────────╮╭─ Notifications ────────────────────────────╮
  │   General         ││ Desktop notifications           [✓]        │
  │ ▸ Notifications   ││ Terminal bell / OSC 9           [✓]        │
  │   Appearance      ││ In-app toasts                   [✓]        │
  │   Agent profiles  ││ Notify on: needs input          [✓]        │
  │   Keybindings     ││ Notify on: task finished        [✓]        │
  │                   ││   …only if it ran longer than   ‹ 30s ›    │
  │                   ││ Notify on: agent crashed        [✓]        │
  │                   ││ Notify for the visible tab      [ ]        │
  │                   ││ Cooldown per tab                ‹ 30s ›    │
  │                   ││ [ Send test notification ]                 │
  ╰───────────────────╯╰────────────────────────────────────────────╯
   ↑↓ move · Tab switch pane · Space/Enter toggle · ←→ change value · Esc close (auto-saves)
  ```
  - **General**: default shell, default workspace dir, restore session on start, confirm before closing a running agent, scrollback lines, mouse support.
  - **Notifications**: everything shown above.
  - **Appearance**: theme picker with live preview, border style (rounded/plain/thick), tab icon style (nerd-font or ASCII), status bar on or off.
  - **Agent profiles**: list, add, edit and delete profiles (command, args, icon, idle patterns, notify override).
  - **Keybindings**: shows every binding. Press Enter on one, then press the new chord to rebind it. Conflicts are flagged.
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
| Alt+R | Rename tab |
| Alt+M | Workspace Manager |
| Alt+P | Command palette |
| Alt+A | Change the agent of the current tab (restarts it) |
| Alt+B | Message board (messages between tabs, notes) |
| Alt+X | Send a message to other tabs |
| Alt+N | Jump to the next tab that needs input |
| Alt+Esc (or Alt+I) | Toggle passthrough mode |
| Alt+PgUp / PgDn | Scroll back / forward (scrollback mode) |
| Alt+S (or Alt+,) | Settings |
| Alt+D | Toggle Do-Not-Disturb |
| Alt+? (or Alt+/) | Help |
| Alt+Q | Quit (confirms; saves state) |

Defaults live in `Action::default_keys` (`src/action.rs`). Restart tab, New/Edit workspace, Brief agent and Send test notification have no default chord and are reached through the palette.

Inside overlays: arrows or `hjkl`, Enter, Esc, Tab/Shift+Tab between fields. No action requires a mouse.

Terminal caveat: the app turns on the kitty keyboard protocol (`PushKeyboardEnhancementFlags`) when the terminal supports it, so Alt combos are reliable. It also documents that macOS Terminal/iTerm must be set to "Option sends Esc+".

## 6. Config & Persistence

- `~/.config/aiparty/config.toml`: theme, keymap overrides, agent profiles, defaults.
  ```toml
  theme = "catppuccin-mocha"
  [notifications]
  desktop = true; bell = true; toasts = true
  on_needs_input = true; on_finished = true; finished_min_secs = 30; on_crash = true
  notify_visible_tab = false; cooldown_secs = 30
  [[profile]]
  name = "claude"; command = "claude"; icon = "✻"
  idle_patterns = ['^\s*>\s*$', 'Do you want to']
  [keys]
  next_tab = "alt+right"
  ```
- `~/.local/share/aiparty/state.json`: workspaces and tabs (name, profile, cwd, order, active indices). This is saved on every structural change (debounced) and on quit. At startup, workspaces are restored and their tabs are respawned. This is a restart, not a reattach, until daemon mode exists (see the ideas section).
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
    ├── cli.rs             # `aiparty tabs/send/read/note/wait/messages/whoami` client
    ├── app.rs             # App state, event loop, update()
    ├── event.rs           # AppEvent enum, input thread
    ├── action.rs          # Action enum, names, descriptions, default keys: the single dispatch point
    ├── keymap.rs          # chord parsing, key→Action, key→PTY bytes
    ├── config.rs          # config.toml + profiles
    ├── persistence.rs     # state.json load/save
    ├── model.rs           # Workspace, Tab, AgentStatus
    ├── fuzzy.rs           # fuzzy matcher
    ├── ipc.rs             # Unix socket server, request/response types
    ├── messaging.rs       # message queue, approval, notes
    ├── notify.rs          # Notifier, channels, cooldown/DND rules
    ├── theme.rs           # Theme slots, built-ins, user theme loading
    ├── pty/{mod,session,status}.rs   # PtySession, status heuristics
    └── ui/
        ├── mod.rs           # root render, layout
        ├── tabbar.rs · statusbar.rs · toast.rs · help.rs
        ├── terminal_view.rs # vt100 screen rendering + scrollback
        ├── manager.rs       # Workspace Manager
        ├── dialogs.rs       # new tab, new/edit workspace, rename, change agent, confirm, profile editor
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
6. ✅ **Persistence**: save/restore state.json, CLI flags (`-w`).
7. ✅ **Status & notifications**: status detection with spinners, the `Notifier` (desktop, bell/OSC, toasts), badges, cooldown and DND, the Alt+N jump.
8. ✅ **Settings screen**: sidebar and categories, the toggle/stepper/input widgets, live apply and save to config, theme preview, keybinding rebinding, the profile editor.
9. ✅ **Polish**: the command palette, the help overlay, scrollback mode, status bar hints, passthrough mode.
10. ◐ **Quality**: unit tests (keymap parsing, `key_to_bytes`, model operations, persistence round-trip, notifier rules such as cooldown, DND and the visible-tab rule, theme parsing); ratatui `TestBackend` snapshot tests with `insta` for the tab bar, manager, settings and dialogs; CI (fmt, clippy, test).
    *Status:* unit tests across most modules, `tests/e2e.rs`, and CI (fmt, clippy, test, release build) are done. **Remaining:** the `insta`/`TestBackend` snapshot tests for the UI.

## 8b. ✅ Cross-tab communication

Tabs of a workspace talk through the `aiparty` CLI (`tabs`, `send`, `read`, `note`, `wait`, `messages`, `whoami`),
served by the running app over a private Unix socket and limited to the caller's workspace. Messages are queued
and typed into the target once it is idle; an optional approval step (global, per-workspace override) holds
agent-sent messages for review in the message board (Alt+B). Humans send with Alt+X, optionally including the
end of the current tab's screen, to one tab or several (this covers "broadcast input"). Agents are briefed at
start (`--append-system-prompt` for Claude Code, a first message for other agents). Possible follow-ups: an MCP
server on the same socket, and message threads.

## 9. Future Ideas (post-v1, ordered by estimated value)

Notifications, themes and the Settings screen are now part of v1 (above). These remain for later:

1. **Git worktree per tab**: "New isolated agent" creates `git worktree add` on a new branch so parallel agents don't overwrite each other. The tab shows the branch name, and closing the tab offers merge, keep or delete.
2. **Daemon / detach mode**: a client-server split (a Unix socket, like tmux), so agents survive closing the TUI or an SSH drop. `aiparty attach`.
3. **Split panes**: view 2–4 tabs side by side in a grid ("dashboard" mode) (split key still to be chosen).
4. **Prompt snippets / templates**: a palette of saved prompts with variables (`{{file}}`), inserted into the active agent.
5. **Workspace templates**: "Full-stack": claude in `./api`, codex in `./web`, a shell running `npm run dev`. One key spins the whole set up.
6. ✅ **Overview mode** (Alt+O): a grid of live thumbnails of every tab across workspaces, showing status at a glance. Cards show the bottom of each screen; grouped by workspace or sorted by urgency; filter, zoom, message, restart or close from the grid. Follow-ups: an always-visible status strip, promoting marked cards to split panes (item 3), typing into a zoomed card.
7. **Scrollback search & copy mode**: `/` search in the buffer, vim-style selection, copy via OSC 52.
8. **Session transcripts**: optionally log each tab's output to a file, searchable later.
9. **Git status in the tab bar**: changed-file count and branch per tab cwd.
10. **Cost/usage panel**: read token or cost data where agents expose it (for example the Claude Code status line or its JSON output).
11. **Hooks**: run a script when an agent goes idle, exits or needs input (Slack ping, sound).
12. **Mouse support**: click tabs, scroll the wheel, drag to reorder.
13. **Theme gallery / import**: import themes from popular terminal theme formats (base16, iTerm2 `.itermcolors`).

## 10. Risks

- **VT fidelity**: complex TUIs such as Claude Code's Ink UI may hit `vt100` gaps. So far, testing real agents early (milestone 2) has found nothing that needs a switch. `vt100` is used directly; there is no `TerminalEmulator` trait yet. If fidelity becomes a problem, add that trait first and then use `alacritty_terminal` as the fallback.
- **Alt-key conflicts**: some agents and shells use Alt+arrows for word movement. Mitigation: passthrough mode and a configurable keymap.
- **Status heuristics are fuzzy**: mitigation is per-profile regexes, and `Idle` versus `Working` is based only on output timing.
- **Performance with many tabs**: each tab costs one reader thread and one parser, which is fine for dozens. Cap scrollback per tab (configurable, default 10k lines).

## 11. Verification

- `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test` (unit tests and `tests/e2e.rs`; this is what CI runs).
- `scripts/render_screenshots.py` regenerates `docs/screenshots/` after UI changes.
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
