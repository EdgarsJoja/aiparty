//! Snapshot tests of whole screens, rendered with ratatui's `TestBackend`.
//! Text only (colours aren't in the snapshots; a few tests check them).
//!
//! After a deliberate UI change: `cargo insta review` (or
//! `INSTA_UPDATE=always cargo test` and check the diff of `src/ui/snapshots/`).

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;

use crate::app::{App, Mode};
use crate::config::BorderStyle;
use crate::git::GitInfo;
use crate::messaging::{Message, MsgState};
use crate::model::Workspace;
use crate::pty::AgentStatus;
use crate::ui::board::BoardState;
use crate::ui::dialogs::{ConfirmAction, ConfirmState, NewTabState};
use crate::ui::diff::DiffState;
use crate::ui::help::HelpState;
use crate::ui::manager::ManagerState;
use crate::ui::overview::OverviewState;
use crate::ui::palette::PaletteState;
use crate::ui::settings::SettingsState;
use crate::ui::tasks::TasksState;

const DIR: &str = "/srv/project";

/// The screen as text, one line per row.
fn text(buf: &Buffer) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut skip = 0;
        for x in 0..buf.area.width {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            let sym = buf[(x, y)].symbol();
            out.push_str(sym);
            skip = unicode_width::UnicodeWidthStr::width(sym).saturating_sub(1);
        }
        out.push('\n');
    }
    out
}

fn draw(app: &App) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(app.screen.width, app.screen.height)).unwrap();
    term.draw(|f| super::render(f, app)).unwrap();
    term.backend().buffer().clone()
}

fn screen(app: &App) -> String {
    text(&draw(app))
}

/// Two workspaces: "api" with four tabs in various states, "web" with one
/// waiting for input (so it is named in the tab bar).
fn demo(w: u16, h: u16) -> App {
    let mut app = App::for_test(w, h);
    app.workspaces.push(Workspace::new("api", DIR.into()));
    app.workspaces.push(Workspace::new("web", "/srv/web".into()));
    app.add_test_tab(0, "planner", "claude", DIR);
    app.add_test_tab(0, "coder", "codex", "/srv/project/api").status = AgentStatus::Working;
    app.add_test_tab(0, "coder", "codex", "/srv/project/web").status = AgentStatus::NeedsInput;
    app.add_test_tab(0, "shell", "shell", DIR).status = AgentStatus::Exited(1);
    app.add_test_tab(1, "frontend", "claude", "/srv/web").status = AgentStatus::NeedsInput;
    app.workspaces[0].tabs[2].attention = true;
    app.git.set(
        std::path::Path::new(DIR),
        GitInfo {
            branch: "main".into(),
            changed: 3,
            ahead: 1,
            behind: 0,
        },
    );
    app
}

#[test]
fn main_view() {
    let app = demo(120, 16);
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn main_view_with_logo_header() {
    let app = demo(100, 26);
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn main_view_narrow() {
    let mut app = demo(60, 12);
    app.cfg.appearance.ascii_icons = true;
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn split_view_three_panes() {
    let mut app = demo(120, 20);
    let ws = &mut app.workspaces[0];
    assert!(ws.split_add() && ws.split_add());
    app.layout_changed();
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn split_view_stacks_on_a_narrow_screen() {
    let mut app = demo(70, 16);
    app.workspaces[0].split_add();
    app.layout_changed();
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn split_view_zoomed() {
    let mut app = demo(100, 10);
    app.workspaces[0].split_add();
    app.workspaces[0].zoomed = true;
    app.layout_changed();
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn welcome_on_first_run() {
    let mut app = App::for_test(100, 24);
    app.workspaces.push(Workspace::new("default", DIR.into()));
    app.first_run = true;
    for (name, found) in [
        ("shell", true),
        ("claude", true),
        ("codex", false),
        ("gemini", false),
        ("aider", false),
    ] {
        app.installed.insert(name.into(), found);
    }
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn empty_workspace() {
    let mut app = App::for_test(100, 20);
    app.workspaces.push(Workspace::new("scratch", DIR.into()));
    app.installed.insert("shell".into(), true);
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn workspace_manager() {
    let mut app = demo(100, 20);
    app.modes.push(Mode::Manager(ManagerState::new(0)));
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn overview_grouped_with_marks() {
    let mut app = demo(120, 30);
    let mut s = OverviewState::new(&app);
    s.marked = vec![app.workspaces[0].tabs[0].id, app.workspaces[0].tabs[1].id];
    s.hover = Some(app.workspaces[0].tabs[3].id);
    app.modes.push(Mode::Overview(s));
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn overview_sorted_by_urgency_and_filtered() {
    let mut app = demo(120, 30);
    let mut s = OverviewState::new(&app);
    s.triage = true;
    s.filter.set("cod");
    app.modes.push(Mode::Overview(s));
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn message_board() {
    let mut app = demo(110, 20);
    let to = app.workspaces[0].tabs[1].id;
    let from = app.workspaces[0].tabs[0].id;
    app.workspaces[0].messages.push(Message {
        id: 1,
        from: Some(from),
        from_label: "tab \"planner\" (claude, /srv/project)".into(),
        reply_to: Some("planner".into()),
        to,
        to_label: "coder".into(),
        body: "please review the schema change".into(),
        enter: true,
        immediate: false,
        created: crate::model::now_unix(),
        state: MsgState::AwaitingApproval,
        raw: false,
        kind: Default::default(),
        for_agent: true,
        warned: false,
    });
    let s = BoardState::new(&app);
    app.modes.push(Mode::Board(s));
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn command_palette() {
    let mut app = demo(100, 26);
    let mut s = PaletteState::new(&app);
    s.input.set("split");
    app.modes.push(Mode::Palette(s));
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn help_filtered() {
    let mut app = demo(100, 30);
    let mut s = HelpState::default();
    s.filter.set("pane");
    app.modes.push(Mode::Help(s));
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn new_tab_dialog() {
    let mut app = demo(100, 24);
    app.modes
        .push(Mode::NewTab(NewTabState::new(std::path::Path::new(DIR))));
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn confirm_dialog() {
    let mut app = demo(80, 14);
    let id = app.workspaces[0].tabs[0].id;
    app.modes.push(Mode::Confirm(ConfirmState::new(
        "Close tab",
        "Close 'planner'? The running process will be killed.".into(),
        ConfirmAction::CloseTab(id),
    )));
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn settings_appearance() {
    let mut app = demo(110, 28);
    app.cfg.appearance.border_style = BorderStyle::Plain;
    app.modes.push(Mode::Settings(SettingsState {
        category: 3,
        ..SettingsState::default()
    }));
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn toasts_stack_and_count() {
    let mut app = demo(100, 24);
    let tab = app.workspaces[0].tabs[2].id;
    app.notifier.toast("Copied", "3 lines", crate::notify::Level::Info);
    app.notifier.toast("Copied", "3 lines", crate::notify::Level::Info);
    for i in 1..=3 {
        app.notifier.toast(
            &format!("Note {i}"),
            "something happened",
            crate::notify::Level::Success,
        );
    }
    let cfg = crate::config::NotificationConfig {
        desktop: false,
        bell: false,
        ..Default::default()
    };
    app.notifier.notify(
        &cfg,
        crate::notify::Request {
            tab,
            kind: crate::notify::NotifyKind::NeedsInput,
            visible: false,
            profile_notify: true,
            title: "coder is waiting for input",
            body: "in workspace api",
        },
    );
    insta::assert_snapshot!(screen(&app));
}

/// The bottom row of the screen.
fn close_state(tab: crate::event::TabId) -> crate::ui::dialogs::CloseWorktreeState {
    crate::ui::dialogs::CloseWorktreeState {
        tab,
        title: "feat/login".into(),
        branch: "feat/login".into(),
        pending: Ok(crate::worktree::Pending {
            uncommitted: 2,
            commits: 1,
            into: "main".into(),
        }),
        others: 0,
        helpers: 2,
        unreviewed: Some("Task #3 hasn't passed its reviews.".into()),
        selected: 1,
    }
}

#[test]
fn close_worktree_dialog() {
    let mut app = demo(100, 20);
    let tab = app.workspaces[0].tabs[0].id;
    app.modes.push(Mode::CloseWorktree(close_state(tab)));
    insta::assert_snapshot!(screen(&app));
}

#[test]
fn start_workflow_dialog() {
    let mut app = workflow_app();
    insta::assert_snapshot!(screen(&app));
    let Some(Mode::Workflow(s)) = app.modes.last_mut() else {
        panic!()
    };
    s.pick_roles();
    insta::assert_snapshot!("role_chooser", screen(&app));
}

#[test]
fn settings_roles() {
    let mut app = demo(110, 22);
    app.modes.push(Mode::Settings(SettingsState::at_roles()));
    insta::assert_snapshot!(screen(&app));
}

fn workflow_app() -> App {
    let mut app = demo(100, 24);
    for name in ["claude", "codex"] {
        app.installed.insert(name.into(), true);
    }
    app.workspaces[0].checks = "cargo test".into();
    let origin = crate::worktree::Origin {
        dir: DIR.into(),
        branch: "main".into(),
        uncommitted: 2,
        in_place: false,
    };
    let mut s = crate::ui::dialogs::WorkflowState::with_origin(&app, Ok(origin));
    s.paste("Parse URLs with ports\nand IPv6 hosts\n");
    app.modes.push(Mode::Workflow(s));
    app
}

#[test]
fn task_board() {
    use crate::collab::{Claim, Who};
    let mut app = demo(110, 20);
    let who = |app: &App, i: usize| Who {
        tab: Some(app.workspaces[0].tabs[i].id),
        name: app.workspaces[0].tabs[i].title.clone(),
    };
    let (planner, coder) = (who(&app, 0), who(&app, 1));
    let ws = &mut app.workspaces[0];
    let t = &mut ws.tasks;
    t.add("agree on the schema", "", vec![], None, planner.clone()).unwrap();
    t.add("write the migration", "Keep old rows.", vec![1], None, planner.clone())
        .unwrap();
    t.add("review it", "", vec![2], Some(planner.clone()), planner.clone())
        .unwrap();
    t.claim(Some(1), planner.clone(), true).unwrap();
    t.done(1, planner.tab, "see note schema").unwrap();
    t.set_reviews(2, &["quality".into(), "security".into()]).unwrap();
    t.claim(Some(2), coder.clone(), true).unwrap();
    ws.claims.push(Claim {
        tab: coder.tab.unwrap(),
        path: "/srv/project/migrations".into(),
        tree: true,
        reason: "new column".into(),
        created: crate::model::now_unix(),
    });
    app.modes.push(Mode::Tasks(TasksState::default()));
    insta::assert_snapshot!(screen(&app));
}

fn status_bar(app: &App) -> String {
    screen(app).lines().last().unwrap_or_default().to_string()
}

#[test]
fn status_bar_shows_the_keys_of_every_overlay() {
    use crate::ui::dialogs::*;
    use crate::ui::dir_picker::DirPickerState;
    use crate::ui::notifications::NotificationsState;
    let app = demo(220, 40);
    let tab = app.workspaces[0].tabs[0].id;
    let profile = app.cfg.profiles[0].clone();
    let modes: Vec<Mode> = vec![
        Mode::Manager(ManagerState::new(0)),
        Mode::Settings(SettingsState::default()),
        Mode::Palette(PaletteState::new(&app)),
        Mode::Help(HelpState::default()),
        Mode::NewTab(NewTabState::new(std::path::Path::new(DIR))),
        Mode::WorkspaceForm(WorkspaceFormState::new(&app)),
        Mode::DirPicker(DirPickerState::new("/")),
        Mode::Rename(RenameState::new(tab, "planner", "")),
        Mode::Confirm(ConfirmState::new(
            "Close tab",
            "Close?".into(),
            ConfirmAction::CloseTab(tab),
        )),
        Mode::ProfileEditor(ProfileEditorState::new(Some(0), &profile)),
        Mode::Board(BoardState::new(&app)),
        Mode::Tasks(TasksState::default()),
        Mode::CloseWorktree(close_state(tab)),
        Mode::Compose(ComposeState::new(&app)),
        Mode::ChangeAgent(ChangeAgentState::new(&app, tab, "claude")),
        Mode::Overview(OverviewState::new(&app)),
        Mode::Notifications(NotificationsState::default()),
    ];
    for mode in modes {
        let hints = crate::ui::mode_hints(&app, &mode);
        assert!(!hints.is_empty());
        let mut app = demo(220, 40);
        app.modes.push(mode);
        let bar = status_bar(&app);
        for (k, a) in hints {
            assert!(bar.contains(&format!("{k} {a}")), "{k} {a} not in {bar:?}");
        }
    }
}

#[test]
fn status_bar_follows_the_tab() {
    // A finished tab: Enter brings it back.
    let mut app = demo(160, 20);
    app.workspaces[0].active_tab = 3;
    assert!(status_bar(&app).contains("Enter restart"), "{}", status_bar(&app));
    app.workspaces[0].tabs[3].status = AgentStatus::Stopped;
    assert!(status_bar(&app).contains("Enter start"), "{}", status_bar(&app));

    // Nothing needs you and there is one tab: no "next needing you", no tabs keys.
    let mut app = App::for_test(160, 20);
    app.workspaces.push(Workspace::new("solo", DIR.into()));
    app.add_test_tab(0, "planner", "claude", DIR);
    let bar = status_bar(&app);
    assert!(!bar.contains("next needing you") && !bar.contains("tabs"), "{bar}");
    assert!(bar.contains("Alt+T new"), "{bar}");

    // The start screen: numbers and Enter start an agent.
    let mut app = demo(160, 20);
    app.workspaces.push(Workspace::new("empty", DIR.into()));
    app.active_ws = app.workspaces.len() - 1;
    let bar = status_bar(&app);
    assert!(bar.contains("start an agent") && bar.contains("Enter start"), "{bar}");
}

#[test]
fn status_bar_keeps_two_hints_on_a_narrow_screen() {
    let app = demo(50, 20);
    let bar = status_bar(&app);
    assert!(bar.contains("Alt+N next needing you"), "{bar}");
    assert!(!bar.contains("/srv/project"), "{bar}");
}

#[test]
fn styles_mark_the_active_and_split_tabs() {
    let mut app = demo(120, 16);
    app.workspaces[0].split_add();
    app.layout_changed();
    let buf = draw(&app);
    let t = &app.theme;
    let row = text(&buf).lines().next().unwrap().to_string();
    let col = |s: &str| row[..row.find(s).unwrap()].chars().count() as u16;
    // the active tab uses the active colours; the other pane's tab is underlined
    assert_eq!(buf[(col("planner"), 0)].bg, t.tab_active_bg);
    assert!(
        buf[(col("coder"), 0)]
            .modifier
            .contains(ratatui::style::Modifier::UNDERLINED)
    );
    // the focused pane has the focused border, the other one the plain one
    assert_eq!(buf[(0, 1)].fg, t.border_focused);
    assert_eq!(buf[(60, 1)].fg, t.border);
}

#[test]
fn flash_colours_the_frame() {
    let mut app = demo(80, 10);
    app.flash_since = Some(std::time::Instant::now());
    let buf = draw(&app);
    assert_eq!(buf[(0, 1)].fg, app.theme.warning);
}

#[test]
fn headline_names_what_alt_n_opens() {
    use crate::notify::NotifyKind;
    use std::time::{Duration, Instant};
    let head = |app: &App| crate::ui::headline::headline(app).text();
    let ago = |secs| Instant::now().checked_sub(Duration::from_secs(secs));

    // The next waiting tab, how long, and how many more there are.
    let mut app = demo(100, 26);
    app.workspaces[0].tabs[2].last_event = ago(200).map(|t| (NotifyKind::NeedsInput, t));
    assert_eq!(head(&app), "! coder waiting 3m · +1 more · Alt+N");
    // Alt+N goes there, then on to the other workspace.
    app.do_action(crate::action::Action::NextNeedsInput);
    assert_eq!((app.active_ws, app.ws().active_tab), (0, 2));
    assert_eq!(head(&app), "! frontend waiting (web) · Alt+N");

    // Finished goes after waiting, and is about the time since.
    let mut app = demo(100, 26);
    let planner = &mut app.workspaces[0].tabs[1];
    planner.status = AgentStatus::Idle;
    planner.attention = true;
    planner.last_event = ago(125).map(|t| (NotifyKind::Finished, t));
    assert!(head(&app).starts_with("! coder waiting · +2 more"), "{}", head(&app));
    app.workspaces[0].tabs[2].status = AgentStatus::Idle;
    app.workspaces[0].tabs[2].attention = false;
    app.workspaces[1].tabs[0].status = AgentStatus::Working;
    assert_eq!(head(&app), "● coder finished 2m ago · Alt+N");

    // From a waiting tab, the others are taken in turn: each is reached.
    let mut app = demo(100, 26);
    app.workspaces[0].tabs[3].attention = true; // exited with 1
    app.workspaces[0].tabs[1].attention = true;
    let mut seen = vec![];
    for _ in 0..4 {
        app.do_action(crate::action::Action::NextNeedsInput);
        seen.push((app.active_ws, app.ws().active_tab));
    }
    for tab in [(0, 1), (0, 2), (0, 3), (1, 0)] {
        assert!(seen.contains(&tab), "{tab:?} not in {seen:?}");
    }
}

#[test]
fn headline_when_nothing_needs_you() {
    use std::time::{Duration, Instant};
    let head = |app: &App| crate::ui::headline::headline(app).text();
    let mut app = demo(100, 26);
    app.workspaces[0].tabs[2].status = AgentStatus::Working;
    app.workspaces[0].tabs[2].attention = false;
    app.workspaces[1].tabs[0].status = AgentStatus::Working;
    app.workspaces[1].tabs[0].working_since = Instant::now().checked_sub(Duration::from_secs(750));
    assert_eq!(head(&app), "3 working · longest: frontend 12m");
    for w in &mut app.workspaces {
        for t in &mut w.tabs {
            t.status = AgentStatus::Idle;
        }
    }
    assert_eq!(head(&app), "all idle");
    app.workspaces[0].tabs[0].status = AgentStatus::NeedsInput;
    assert_eq!(head(&app), "nothing else needs you");
}

#[test]
fn diff_viewer() {
    let out = "diff --git a/src/api/users.rs b/src/api/users.rs\n--- a/src/api/users.rs\n+++ b/src/api/users.rs\n\
               @@ -40,4 +40,5 @@ impl Users {\n     fn find(&self, id: Uuid) -> Option<User> {\n-        self.all.get(id)\n\
               +        // A long line is cut, unless it is the selected one: then all of it is shown, however long it is.\n\
               +        self.all.get(&id)\n     }\n }\n\
               diff --git a/old.md b/old.md\ndeleted file mode 100644\n--- a/old.md\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n\
               diff --git a/docs/a.md b/docs/b.md\nsimilarity index 100%\nrename from docs/a.md\nrename to docs/b.md\n";
    let open = |w, h| {
        let mut app = demo(w, h);
        let mut s = DiffState::new(app.workspaces[0].tabs[0].id, "planner".into(), 1);
        s.loaded(Ok(crate::diff::Changes {
            files: crate::diff::parse(out),
            since: "since it branched off".into(),
        }));
        app.modes.push(Mode::Diff(s));
        app
    };
    let press = |app: &mut App, keys: &str| {
        for c in keys.chars() {
            let code = match c {
                '\n' => ratatui::crossterm::event::KeyCode::Enter,
                c => ratatui::crossterm::event::KeyCode::Char(c),
            };
            app.press(code);
        }
    };
    let mut app = open(120, 20);
    press(&mut app, "ljjjctoo chatty\n");
    insta::assert_snapshot!(screen(&app));
    // One column at a time.
    let mut app = open(70, 14);
    insta::assert_snapshot!("diff_viewer_narrow", screen(&app));
    press(&mut app, "l");
    assert!(screen(&app).contains("fn find"), "{}", screen(&app));
}

#[test]
fn approval_inbox() {
    use std::time::{Duration, Instant};
    let mut app = demo(100, 16);
    let ago = |secs| Instant::now().checked_sub(Duration::from_secs(secs));
    app.workspaces[0].tabs[2].last_event = ago(65).map(|t| (crate::notify::NotifyKind::NeedsInput, t));
    app.workspaces[1].tabs[0].last_event = ago(605).map(|t| (crate::notify::NotifyKind::NeedsInput, t));
    app.do_action(crate::action::Action::Inbox);
    // The one waiting longest comes first.
    insta::assert_snapshot!(screen(&app));
    app.press(ratatui::crossterm::event::KeyCode::Tab);
    app.press(ratatui::crossterm::event::KeyCode::Char('o'));
    assert!(app.modes.is_empty());
    assert_eq!((app.active_ws, app.ws().active_tab), (0, 2));
}
