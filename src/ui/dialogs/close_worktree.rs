//! Closing a tab that has its own git worktree: keep it, merge it or delete it.

use super::*;
use crate::worktree::{Pending, Worktree};

pub struct CloseWorktreeState {
    pub tab: TabId,
    pub title: String,
    pub branch: String,
    pub pending: Result<Pending, String>,
    /// Other tabs working in the worktree: it has to stay.
    pub others: usize,
    /// Tabs a workflow opened for it, which close with the worktree.
    pub helpers: usize,
    /// Its work wasn't (all) reviewed as its task wants.
    pub unreviewed: Option<String>,
    pub selected: usize,
}

impl CloseWorktreeState {
    pub fn new(app: &App, tab: TabId, wt: &Worktree) -> CloseWorktreeState {
        let title = app
            .locate(tab)
            .map(|(w, t)| app.workspaces[w].tabs[t].title.clone())
            .unwrap_or_default();
        CloseWorktreeState {
            tab,
            title,
            branch: wt.branch.clone(),
            pending: wt.pending(),
            others: app.others_in_worktree(tab),
            helpers: app.helpers_of(tab).len(),
            unreviewed: app.unreviewed(wt),
            selected: 0,
        }
    }

    /// What deleting would lose, e.g. "2 uncommitted changes and 1 unmerged commit".
    fn losses(&self) -> Option<String> {
        let count = |n: usize, what: &str| (n > 0).then(|| format!("{n} {what}{}", if n == 1 { "" } else { "s" }));
        match &self.pending {
            Ok(p) => {
                let parts: Vec<String> = [
                    count(p.uncommitted, "uncommitted change"),
                    count(p.commits, "unmerged commit"),
                ]
                .into_iter()
                .flatten()
                .collect();
                (!parts.is_empty()).then(|| parts.join(" and "))
            }
            Err(_) => Some("anything not merged yet".into()),
        }
    }

    fn options(&self) -> [String; 3] {
        let into = self.pending.as_ref().map_or("the repository", |p| p.into.as_str());
        [
            "Keep the worktree and its branch".into(),
            format!("Merge {} into {into}, then delete the worktree", self.branch),
            "Delete the worktree without merging".into(),
        ]
    }
}

pub fn handle_close_worktree(app: &mut App, s: &mut CloseWorktreeState, key: KeyEvent) -> ModeResult {
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => return ModeResult::Close,
        KeyCode::Char('v') => {
            if let Some(m) = app.diff_mode(s.tab) {
                return ModeResult::Push(m);
            }
        }
        KeyCode::Up | KeyCode::Char('k') => s.selected = s.selected.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => s.selected = (s.selected + 1).min(2),
        KeyCode::Enter => {
            // The other choices would pull the folder away from under those tabs.
            if s.selected > 0 && app.others_in_worktree(s.tab) > 0 {
                s.others = app.others_in_worktree(s.tab);
                return ModeResult::Keep;
            }
            match (s.selected, s.losses()) {
                (0, _) => app.close_tab(s.tab),
                (1, _) => app.merge_worktree(s.tab),
                (_, None) => app.delete_worktree(s.tab),
                (_, Some(lost)) => {
                    return ModeResult::Push(Mode::Confirm(ConfirmState::new(
                        "Delete worktree",
                        format!("Delete the worktree of {}? This loses {lost}.", s.branch),
                        ConfirmAction::DeleteWorktree(s.tab),
                    )));
                }
            }
            return ModeResult::Close;
        }
        _ => {}
    }
    ModeResult::Keep
}

pub fn close_worktree_hints() -> Vec<crate::ui::Hint> {
    crate::ui::hints(&[
        ("↑↓", "choose"),
        ("Enter", "close the tab"),
        ("v", "view the changes"),
        ("Esc", "cancel"),
    ])
}

pub fn render_close_worktree(f: &mut Frame, app: &App, s: &CloseWorktreeState) {
    let t = &app.theme;
    let area = crate::ui::centered(crate::ui::overlay_screen(app, f.area()), 72, 10);
    let inner = crate::ui::dialog_frame(f, app, area, &format!("Close '{}'", s.title), true);
    let [state, review, list, note, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(3),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    let text = match (&s.pending, s.losses()) {
        (Err(e), _) => format!("Branch {}: {e}", s.branch),
        (_, Some(l)) => format!("Branch {} has {l}.", s.branch),
        _ => format!("Branch {} has nothing that isn't merged.", s.branch),
    };
    f.render_widget(Paragraph::new(Span::styled(text, Style::new().fg(t.fg))), state);
    if let Some(w) = &s.unreviewed {
        f.render_widget(Paragraph::new(Span::styled(w, Style::new().fg(t.warning))), review);
    }
    let items: Vec<ListItem> = s
        .options()
        .into_iter()
        .map(|o| ListItem::new(Span::styled(o, Style::new().fg(t.fg))))
        .collect();
    let mut st = ListState::default().with_selected(Some(s.selected));
    f.render_stateful_widget(
        List::new(items)
            .highlight_style(crate::ui::list_highlight(t))
            .highlight_symbol(crate::ui::LIST_SYMBOL),
        list,
        &mut st,
    );
    if s.others > 0 {
        let msg = format!(
            "{} other tab(s) work in this worktree, so it can only be kept",
            s.others
        );
        error_line(f, app, note, &Some(msg));
    } else if s.helpers > 0 {
        let msg = format!(
            "Merging or deleting also closes the {} other tab(s) of its workflow.",
            s.helpers
        );
        f.render_widget(
            Paragraph::new(Span::styled(msg, Style::new().fg(t.muted).italic())),
            note,
        );
    }
    crate::ui::footer(f, t, footer, &close_worktree_hints());
}
