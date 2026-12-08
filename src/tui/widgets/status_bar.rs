use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::tui::themes::Theme;

const VERSION: &str = concat!("kyoku v", env!("CARGO_PKG_VERSION"));

/// Render the bottom status bar. Returns the clickable hint segments as
/// `(rect, key label)` pairs so mouse clicks on a hint can be dispatched
/// as the equivalent key press.
pub fn render(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    hints: &[(&str, &str)],
) -> Vec<(Rect, String)> {
    let version_width = VERSION.width() as u16 + 2;
    let split = if area.width > version_width + 4 {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(0), Constraint::Length(version_width)])
            .split(area)
    } else {
        // Not enough room — skip version
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(0), Constraint::Length(0)])
            .split(area)
    };
    let hints_area = split[0];

    // Leading space: matches the 1-col left gutter used elsewhere (album
    // info panel, notice/path footer) so shortcut keys don't hug the
    // terminal edge. The Paragraph paints bg_alt across the full width,
    // so this is just visual padding, not a layout carve-out.
    let mut spans = vec![Span::raw(" ")];
    let mut hit_regions = Vec::new();
    let mut x = hints_area.x.saturating_add(1);

    for (i, (key, action)) in hints.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", Style::default().fg(theme.fg_muted)));
            x = x.saturating_add(3);
        }
        // The clickable segment covers the key label plus its action text,
        // clipped strictly to the hints pane so it never overlaps the
        // right-aligned version badge.
        let w = key.width() as u16 + 1 + action.width() as u16;
        if x >= hints_area.right() {
            break;
        }
        hit_regions.push((
            Rect::new(x, hints_area.y, w.min(hints_area.right() - x), 1),
            (*key).to_string(),
        ));
        x = x.saturating_add(w);
        spans.push(Span::styled(
            *key,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {}", action),
            Style::default().fg(theme.fg_dim),
        ));
    }

    let hints_line = Line::from(spans);
    let hints_p = Paragraph::new(hints_line).style(Style::default().bg(theme.bg_alt));
    frame.render_widget(hints_p, hints_area);

    if split[1].width > 0 {
        let version_line = Line::from(vec![Span::styled(
            format!(" {} ", VERSION),
            Style::default().fg(theme.fg_muted),
        )]);
        let version_p = Paragraph::new(version_line)
            .style(Style::default().bg(theme.bg_alt))
            .alignment(ratatui::layout::Alignment::Right);
        frame.render_widget(version_p, split[1]);
    }

    hit_regions
}
