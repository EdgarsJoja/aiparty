//! Yes / No confirmations.

use super::*;

#[derive(Debug, Clone, Copy)]
pub enum ConfirmAction {
    CloseTab(TabId),
    StopTab(TabId),
    DeleteWorkspace(usize),
    StopWorkspace(usize),
    Quit,
    /// Restart a tab with the profile at this index.
    ChangeAgent(TabId, usize),
}

pub struct ConfirmState {
    pub title: String,
    pub message: String,
    pub action: ConfirmAction,
    /// true = "Yes" button focused. Defaults to No.
    pub yes: bool,
}

impl ConfirmState {
    pub fn new(title: &str, message: String, action: ConfirmAction) -> ConfirmState {
        ConfirmState {
            title: title.into(),
            message,
            action,
            yes: false,
        }
    }
}

pub fn handle_confirm(app: &mut App, s: &mut ConfirmState, key: KeyEvent) -> ModeResult {
    match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') => {
            app.confirm(s.action);
            ModeResult::Close
        }
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => ModeResult::Close,
        KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('h') | KeyCode::Char('l') => {
            s.yes = !s.yes;
            ModeResult::Keep
        }
        KeyCode::Enter => {
            if s.yes {
                app.confirm(s.action);
            }
            ModeResult::Close
        }
        _ => ModeResult::Keep,
    }
}

pub fn render_confirm(f: &mut Frame, app: &App, s: &ConfirmState) {
    let t = &app.theme;
    let area = crate::ui::centered(f.area(), 56, 7);
    let inner = crate::ui::dialog_frame(f, app, area, &s.title, true);
    let [msg, buttons] = Layout::vertical([Constraint::Min(2), Constraint::Length(1)]).areas(inner);
    f.render_widget(
        Paragraph::new(s.message.clone())
            .style(Style::new().fg(t.fg))
            .wrap(Wrap { trim: true }),
        msg,
    );
    let btn = |text: &str, focused: bool, danger: bool| {
        if focused {
            Span::styled(
                format!(" {text} "),
                Style::new()
                    .bg(if danger { t.error } else { t.accent })
                    .fg(t.on(if danger { t.error } else { t.accent }))
                    .bold(),
            )
        } else {
            Span::styled(format!(" {text} "), Style::new().fg(t.muted))
        }
    };
    let line = Line::from(vec![
        btn("Yes (y)", s.yes, true),
        Span::raw("   "),
        btn("No (n)", !s.yes, false),
    ])
    .alignment(Alignment::Center);
    f.render_widget(Paragraph::new(line), buttons);
}
