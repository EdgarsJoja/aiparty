//! The Rename tab dialog (title and role).

use super::*;

pub struct RenameState {
    pub tab: TabId,
    pub input: TextInput,
    pub role: TextInput,
    /// The role field has the focus.
    pub on_role: bool,
}

impl RenameState {
    pub fn new(tab: TabId, current: &str, role: &str) -> RenameState {
        RenameState {
            tab,
            input: TextInput::new(current),
            role: TextInput::new(role),
            on_role: false,
        }
    }

    pub fn focused_input(&mut self) -> &mut TextInput {
        if self.on_role { &mut self.role } else { &mut self.input }
    }
}

pub fn handle_rename(app: &mut App, s: &mut RenameState, key: KeyEvent) -> ModeResult {
    match key.code {
        KeyCode::Esc => ModeResult::Close,
        KeyCode::Enter => {
            app.rename_tab(s.tab, s.input.value.trim());
            app.set_role(s.tab, &s.role.value, true);
            ModeResult::Close
        }
        KeyCode::Tab if s.on_role && crate::roles::complete(&s.role.value).is_some() => {
            if let Some(r) = crate::roles::complete(&s.role.value) {
                s.role.set(r);
            }
            ModeResult::Keep
        }
        KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
            s.on_role = !s.on_role;
            ModeResult::Keep
        }
        _ => {
            s.focused_input().handle(&key);
            ModeResult::Keep
        }
    }
}

pub fn render_rename(f: &mut Frame, app: &App, s: &RenameState) {
    let area = crate::ui::centered(crate::ui::overlay_screen(app, f.area()), 60, 9);
    let inner = crate::ui::dialog_frame(f, app, area, "Rename tab", true);
    let [input_area, _, role_area, note, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    field(
        f,
        app,
        input_area,
        "New name",
        &s.input,
        !s.on_role,
        "empty = profile name",
    );
    let hint = "what it is for, e.g. reviewer, doesn't edit";
    field(
        f,
        app,
        role_area,
        "Role (other agents see it)",
        &s.role,
        s.on_role,
        hint,
    );
    if let Some(n) = role_note(&s.role.value).filter(|_| s.on_role) {
        let style = Style::new().fg(app.theme.muted).italic();
        f.render_widget(Paragraph::new(Span::styled(n, style)), note);
    }
    crate::ui::footer(f, &app.theme, footer, &rename_hints());
}

pub fn rename_hints() -> Vec<crate::ui::Hint> {
    crate::ui::hints(&[("Enter", "save"), ("Tab", "name / role"), ("Esc", "cancel")])
}
