//! The Rename tab dialog.

use super::*;

pub struct RenameState {
    pub tab: TabId,
    pub input: TextInput,
}

impl RenameState {
    pub fn new(tab: TabId, current: &str) -> RenameState {
        RenameState {
            tab,
            input: TextInput::new(current),
        }
    }
}

pub fn handle_rename(app: &mut App, s: &mut RenameState, key: KeyEvent) -> ModeResult {
    match key.code {
        KeyCode::Esc => ModeResult::Close,
        KeyCode::Enter => {
            app.rename_tab(s.tab, s.input.value.trim());
            ModeResult::Close
        }
        _ => {
            s.input.handle(&key);
            ModeResult::Keep
        }
    }
}

pub fn render_rename(f: &mut Frame, app: &App, s: &RenameState) {
    let area = crate::ui::centered(crate::ui::overlay_screen(app, f.area()), 50, 6);
    let inner = crate::ui::dialog_frame(f, app, area, "Rename tab", true);
    let [input_area, _, footer] =
        Layout::vertical([Constraint::Length(2), Constraint::Length(1), Constraint::Length(1)]).areas(inner);
    field(f, app, input_area, "New name", &s.input, true, "empty = profile name");
    crate::ui::footer(f, &app.theme, footer, &rename_hints());
}

pub fn rename_hints() -> Vec<crate::ui::Hint> {
    crate::ui::hints(&[("Enter", "save"), ("Esc", "cancel")])
}
