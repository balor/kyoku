use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::tui::themes::Theme;

/// What a rendered popup occupies: the inner content area and the `[x]`
/// close button overlaid on the top-right border (zero rect when the popup
/// was rendered non-closable).
pub struct PopupLayout {
    pub inner: Rect,
    pub close: Rect,
}

/// Configuration for a centered popup overlay.
pub struct PopupSpec<'a> {
    pub title: &'a str,
    pub width_pct: u16,
    pub height: u16,
    pub closable: bool,
}

/// Render a centered popup overlay with a title and content.
///
/// When `spec.closable` is set, a `[x]` button is drawn on the top border and its
/// rect returned so mouse clicks can be routed as Esc. Pass `false` for
/// transient or not-yet-mouse-aware popups so they don't show a dead button.
pub fn render_popup(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    content: &[Line<'_>],
    spec: PopupSpec<'_>,
) -> PopupLayout {
    let popup_area = centered_rect(spec.width_pct, spec.height, area);

    frame.render_widget(Clear, popup_area);

    let block = Block::default()
        .title(Span::styled(
            format!(" {} ", spec.title),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border_bright))
        .style(Style::default().bg(theme.bg_alt));

    let inner = block.inner(popup_area);
    frame.render_widget(block, popup_area);

    let p = Paragraph::new(content.to_vec()).style(Style::default().fg(theme.fg));
    frame.render_widget(p, inner);

    let close = if spec.closable && popup_area.width >= 8 {
        let rect = Rect::new(popup_area.right().saturating_sub(5), popup_area.y, 4, 1);
        let button = Paragraph::new(Span::styled(
            " [x]",
            Style::default().fg(theme.fg_muted).bg(theme.bg_alt),
        ));
        frame.render_widget(button, rect);
        rect
    } else {
        Rect::default()
    };

    PopupLayout { inner, close }
}

fn centered_rect(width_pct: u16, height: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length((area.height.saturating_sub(height)) / 2),
            Constraint::Length(height),
            Constraint::Min(0),
        ])
        .split(area);

    let width = (area.width as u32 * width_pct as u32 / 100) as u16;
    let horizontal = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length((area.width.saturating_sub(width)) / 2),
            Constraint::Length(width),
            Constraint::Min(0),
        ])
        .split(vertical[1]);

    horizontal[1]
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::tui::themes::theme_by_name;

    #[test]
    fn closable_popup_reports_close_button_on_top_border() {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let theme = theme_by_name("tokyo-night");
        let mut layout_close = Rect::default();
        terminal
            .draw(|frame| {
                let layout = render_popup(
                    frame,
                    frame.area(),
                    &theme,
                    &[],
                    PopupSpec {
                        title: "T",
                        width_pct: 50,
                        height: 10,
                        closable: true,
                    },
                );
                layout_close = layout.close;
            })
            .unwrap();
        // Popup is 40x10 centered in 80x24 → origin (20, 7). Close button
        // sits on the top border row ending one column inside the right edge.
        assert_eq!(layout_close, Rect::new(55, 7, 4, 1));
    }

    #[test]
    fn non_closable_popup_reports_no_close_button() {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let theme = theme_by_name("tokyo-night");
        let mut layout_close = Rect::new(1, 1, 1, 1);
        terminal
            .draw(|frame| {
                let layout = render_popup(
                    frame,
                    frame.area(),
                    &theme,
                    &[],
                    PopupSpec {
                        title: "T",
                        width_pct: 50,
                        height: 10,
                        closable: false,
                    },
                );
                layout_close = layout.close;
            })
            .unwrap();
        assert_eq!(layout_close, Rect::default());
    }
}
