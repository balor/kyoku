//! Mouse-support helpers shared across views: hit-region bookkeeping,
//! click-to-row geometry, and status-bar hint → key-event translation.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

/// Hit regions recomputed every render. Anything not re-assigned during a
/// frame stays at its default (empty) rect, so stale regions from a
/// previous view can't swallow clicks.
#[derive(Default)]
pub struct MouseAreas {
    /// The one-line filter/search input (browse views).
    pub search_bar: Rect,
    /// The `[Albums > Collections]` tab indicator next to the search bar.
    pub tab_indicator: Rect,
    /// The `Inbox: N new` header span (click opens the import wizard).
    pub inbox: Rect,
    /// Clickable status-bar hint segments: (rect, key label).
    pub status_hints: Vec<(Rect, String)>,
    /// Outer rect of the global-search overlay (clicks outside close it).
    pub global_search: Rect,
    /// `[x]` close button of the topmost modal, if one is showing.
    pub modal_close: Rect,
}

impl MouseAreas {
    /// Reset per-frame regions. Called at the top of `App::render`; each
    /// renderer then fills in the regions it actually drew.
    pub fn begin_frame(&mut self) {
        self.search_bar = Rect::default();
        self.tab_indicator = Rect::default();
        self.inbox = Rect::default();
        self.status_hints.clear();
        self.global_search = Rect::default();
        self.modal_close = Rect::default();
    }
}

/// Map a terminal cell `(x, y)` to an index into a scrolled list rendered
/// in `area`, where the first `header_rows` rows are borders/column headers.
/// Returns `None` for clicks outside `area` horizontally or vertically, or on
/// header rows.
pub fn row_at(area: Rect, header_rows: u16, scroll: usize, x: u16, y: u16) -> Option<usize> {
    if x < area.x || x >= area.right() {
        return None;
    }
    row_at_y(area, header_rows, scroll, y)
}

/// Map a terminal row to an index into a scrolled list rendered in `area`,
/// where the first `header_rows` rows are borders/column headers. Returns
/// `None` for clicks on the header itself or outside the area.
pub fn row_at_y(area: Rect, header_rows: u16, scroll: usize, y: u16) -> Option<usize> {
    if y < area.y || y >= area.bottom() {
        return None;
    }
    let rel = y - area.y;
    if rel < header_rows {
        return None;
    }
    Some(scroll + (rel - header_rows) as usize)
}

/// Parse a status-bar hint label ("i", "Enter", "Tab", "Ctrl+S", "?")
/// into the key event a press of that key would produce. Returns `None`
/// for labels that don't name a key (those hints stay non-clickable).
pub fn key_from_hint(hint: &str) -> Option<KeyEvent> {
    let (mods, base) = if let Some(rest) = hint.strip_prefix("Ctrl+") {
        (KeyModifiers::CONTROL, rest)
    } else {
        (KeyModifiers::NONE, hint)
    };
    let code = match base {
        "Enter" => KeyCode::Enter,
        "Tab" => KeyCode::Tab,
        "Esc" => KeyCode::Esc,
        "Space" => KeyCode::Char(' '),
        s if s.chars().count() == 1 => {
            let c = s.chars().next().unwrap();
            // Ctrl-modified letters arrive as lowercase from the terminal.
            let c = if mods.is_empty() {
                c
            } else {
                c.to_ascii_lowercase()
            };
            KeyCode::Char(c)
        }
        _ => return None,
    };
    Some(KeyEvent::new(code, mods))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_at_y_maps_below_header() {
        let area = Rect::new(0, 3, 80, 20);
        // Header/border rows are not selectable.
        assert_eq!(row_at_y(area, 2, 0, 3), None);
        assert_eq!(row_at_y(area, 2, 0, 4), None);
        // First data row starts after the header.
        assert_eq!(row_at_y(area, 2, 0, 5), Some(0));
        assert_eq!(row_at_y(area, 2, 7, 10), Some(12));
    }

    #[test]
    fn row_at_y_rejects_outside_area() {
        let area = Rect::new(0, 3, 80, 20);
        assert_eq!(row_at_y(area, 1, 0, 2), None);
        assert_eq!(row_at_y(area, 1, 0, 23), None);
        assert_eq!(row_at_y(Rect::default(), 0, 0, 0), None);
    }

    #[test]
    fn hint_labels_parse_to_keys() {
        assert_eq!(
            key_from_hint("i"),
            Some(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE))
        );
        assert_eq!(
            key_from_hint("O"),
            Some(KeyEvent::new(KeyCode::Char('O'), KeyModifiers::NONE))
        );
        assert_eq!(
            key_from_hint("Enter"),
            Some(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
        );
        assert_eq!(
            key_from_hint("Tab"),
            Some(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
        );
        assert_eq!(
            key_from_hint("Ctrl+S"),
            Some(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
        );
        assert_eq!(key_from_hint("keybinds"), None);
    }

    #[test]
    fn row_at_rejects_clicks_outside_horizontal_bounds() {
        let area = Rect::new(10, 3, 30, 10);
        // Inside x=[10, 40) and below 1-row header
        assert_eq!(row_at(area, 1, 0, 10, 4), Some(0));
        assert_eq!(row_at(area, 1, 5, 39, 6), Some(7));
        // Left of area.x and at/right of area.right()
        assert_eq!(row_at(area, 1, 0, 9, 4), None);
        assert_eq!(row_at(area, 1, 0, 40, 4), None);
        assert_eq!(row_at(area, 1, 0, 75, 4), None);
    }
}
