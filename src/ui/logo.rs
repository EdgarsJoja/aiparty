//! The aiparty logo (a cursor in a party hat) in half-block characters.
//! The drawn version is `assets/aiparty.svg`.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

use crate::app::App;
use crate::theme::Theme;

/// One character per pixel, two pixel rows per screen row.
/// `P` body, `Y` hat, `R` pompom, `.` background.
const PIXELS: [&str; 10] = [
    ".......R...",
    "......Y....",
    ".....YYY...",
    "....YYYYY..",
    ".PPPPPPPPP.",
    "PPPPPPPPPPP",
    "PP.PPPPPPPP",
    "PPP.PPPPPPP",
    "PP.PP...PPP",
    ".PPPPPPPPP.",
];

pub const WIDTH: u16 = PIXELS[0].len() as u16;
pub const HEIGHT: u16 = PIXELS.len() as u16 / 2;
/// Columns between the logo and the text beside it.
const GAP: u16 = 3;
/// Columns the logo takes with the gap after it.
pub const COLUMN: u16 = WIDTH + GAP;

/// The logo with `text` to its right, level with the face.
pub fn beside<'a>(t: &Theme, text: Vec<Line<'a>>) -> Vec<Line<'a>> {
    let first = (HEIGHT - (text.len() as u16).min(HEIGHT)).div_ceil(2) as usize;
    let mut out: Vec<Line> = rows(t).into_iter().map(Line::from).collect();
    for (row, line) in out[first..].iter_mut().zip(text) {
        row.push_span(Span::raw(" ".repeat(GAP as usize)));
        row.spans.extend(line.spans);
    }
    out
}

/// The small logo in the header: the hat in pixels, then the body, one
/// row with the face as text.
const SMALL_PIXELS: [&str; 4] = [".....R..", "....Y...", "...YYY..", "..YYYYY."];
const SMALL_FACE: &str = "   >_   ";
/// Rows of the header; the tab bar is on the last one.
pub const HEADER_HEIGHT: u16 = SMALL_PIXELS.len() as u16 / 2 + 1;
/// Columns left of the header's text: a margin, the small logo and a gap.
pub const HEADER_LEFT: u16 = 1 + SMALL_FACE.len() as u16 + 2;

/// "aiparty v0.1.0"
pub fn name<'a>(t: &Theme) -> Line<'a> {
    Line::from(vec![
        Span::styled("aiparty", Style::new().fg(t.accent).bold()),
        Span::styled(concat!(" v", env!("CARGO_PKG_VERSION")), Style::new().fg(t.muted)),
    ])
}

/// Where the headline is in the header, for the mouse.
pub fn headline_rect(header: Rect) -> Rect {
    Rect::new(header.x + HEADER_LEFT, header.y + 1, header.width - HEADER_LEFT, 1)
}

/// The header above the terminal: the small logo, and beside it what needs you
/// next (`headline`). The tab bar is drawn over its last row.
pub fn header(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    f.render_widget(Block::new().style(Style::new().bg(t.surface)), area);
    let mut logo: Vec<Line> = draw(t, &SMALL_PIXELS).into_iter().map(Line::from).collect();
    let face = Style::new().bg(t.accent).fg(t.accent_fg).bold();
    logo.push(Line::from(Span::styled(SMALL_FACE, face)));
    f.render_widget(
        Paragraph::new(logo),
        Rect::new(area.x + 1, area.y, SMALL_FACE.len() as u16, area.height),
    );
    let text = Rect::new(area.x + HEADER_LEFT, area.y, area.width - HEADER_LEFT, area.height);
    f.render_widget(
        Paragraph::new(vec![name(t), super::headline::headline(app).line()]),
        text,
    );
}

/// The logo in the theme's colours, one list of spans per screen row.
fn rows(t: &Theme) -> Vec<Vec<Span<'static>>> {
    draw(t, &PIXELS)
}

fn draw(t: &Theme, pixels: &[&str]) -> Vec<Vec<Span<'static>>> {
    let color = |c: u8| match c {
        b'P' => Some(t.accent),
        b'Y' => Some(t.warning),
        b'R' => Some(t.error),
        _ => None,
    };
    pixels
        .chunks(2)
        .map(|pair| {
            pair[0]
                .bytes()
                .zip(pair[1].bytes())
                .map(|(top, bottom)| half_block(color(top), color(bottom)))
                .collect()
        })
        .collect()
}

fn half_block(top: Option<Color>, bottom: Option<Color>) -> Span<'static> {
    match (top, bottom) {
        (None, None) => Span::raw(" "),
        (Some(a), Some(b)) if a == b => Span::styled("█", Style::new().fg(a)),
        (Some(a), Some(b)) => Span::styled("▀", Style::new().fg(a).bg(b)),
        (Some(a), None) => Span::styled("▀", Style::new().fg(a)),
        (None, Some(b)) => Span::styled("▄", Style::new().fg(b)),
    }
}
