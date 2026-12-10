# aiparty

A keyboard-driven terminal UI for running many CLI AI agents (Claude Code, Codex, Gemini, Aider, shells) side by side.
Each **tab** is a real terminal (PTY) and tabs are grouped into **workspaces**.

```
 ◆ backend-api    1 ● claude   2 ⠙ codex   3 ! aider                                      1/3
╭ ✻ claude ───────────────────────────────────────────────────────────────────────────────╮
│ …agent output…                                                                          │
╰─────────────────────────────────────────────────────────────────────────────────────────╯
 NORMAL  ~/src/backend │ claude      Alt+←/→ tabs  Alt+T new  Alt+M workspaces  Alt+P palette
```

## Run

```sh
cargo run --release              # restore last session (or start a "default" workspace)
cargo run --release -- -w api    # open/create workspace "api"
cargo run --release -- --new x   # create workspace "x" in the current directory
cargo run --release -- --no-restore
```

## Keys (all configurable)

| Key | Action |
|---|---|
| Alt+← / Alt+→ | previous / next tab |
| Alt+Shift+← / → | move tab |
| Alt+1…9 | go to tab N |
| Alt+↑ / Alt+↓ | previous / next workspace |
| Alt+T / Alt+W / Alt+R | new / close / rename tab |
| Alt+M | workspace manager (`n` new, `e` edit name + root folder, `d` delete, `/` filter) |
| Alt+P | command palette (actions, workspaces, tabs, themes) |
| Alt+N | jump to the next tab that needs input |
| Alt+S | settings (Alt+, also works if your terminal passes it through) |
| Alt+D | do-not-disturb |
| Alt+PgUp / PgDn | scrollback (Esc to leave) |
| Alt+Esc or Alt+I | passthrough mode (every key goes to the agent) |
| Alt+? | help |
| Alt+Q | quit (session is saved) |

If Alt doesn't work on macOS, enable "Option sends Esc+" in your terminal. The kitty keyboard protocol is used when
the terminal supports it.

## Choosing folders

Every folder field (workspace root, new-tab working directory) can be typed by hand (Tab completes) or picked
interactively: press **Ctrl+O** or the **[ Browse… ]** button. In the picker, Enter/→ opens a folder, ←/Backspace goes
up, typing filters (start with `.` to see hidden folders), and typing a path starting with `/` or `~` jumps there.
Choose **✓ Use this folder** to confirm. Workspaces are edited from the manager with `e`; when the root changes, tabs
that used the old root can follow it (effective when they restart).

## Notifications

aiparty watches every tab and notifies you when an agent **needs input** (an approval prompt matching the profile's
regex, or the agent rings the bell), **finishes** a long run, or **crashes**. Channels: desktop notification, terminal
bell + OSC 9/777, in-app toast, plus a badge on the tab and the workspace. There's a cooldown per tab, and DND
(Alt+D) silences everything except badges. All of this can be toggled in **Settings → Notifications**.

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

**Themes:** catppuccin-mocha/macchiato/frappe/latte, tokyo-night, gruvbox-dark, nord, dracula. Add your own in
`~/.config/aiparty/themes/<name>.toml`:

```toml
base = "nord"
accent = "#ff8800"
```

Session state lives in `~/.local/share/aiparty/state.json` and logs in `~/.local/state/aiparty/aiparty.log`.

## Development

```sh
cargo test                                   # unit tests + end-to-end tests (real binary in a PTY)
cargo test --test e2e dump_screens -- --ignored --nocapture   # print every screen for a visual check
cargo clippy --all-targets -- -D warnings
```

Code layout: `app.rs` (state + event loop), `action.rs` / `keymap.rs` (all input goes through `Action`), `pty/`
(PTY sessions, status heuristics), `notify.rs`, `theme.rs`, `config.rs`, `persistence.rs`, `ui/` (one file per
view). See [PLAN.md](PLAN.md) for the design and the roadmap.
