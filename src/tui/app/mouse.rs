//! Mouse event dispatch: wheel scrolling, click-to-select, double-click
//! activation, status-bar hint buttons, and the global-search overlay.
//!
//! Popups (confirm dialogs, organize preview, pickers) and the import
//! wizard don't have mouse support yet — while one is open, mouse input
//! is ignored rather than applied to the view underneath.

use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Position;

use super::{App, AppAction, AppView};
use crate::tui::mouse::key_from_hint;
use crate::tui::views::global_search::GlobalSearchAction;
use crate::tui::views::library::LibraryAction;

/// Two clicks within this window at the same cell count as a double-click.
const DOUBLE_CLICK_MS: u64 = 400;
/// Rows the wheel moves the cursor per notch.
const WHEEL_LINES: isize = 3;

impl App {
    pub(super) fn handle_mouse(&mut self, mouse: MouseEvent) -> AppAction {
        // A modal's `[x]` button is equivalent to Esc — every popup maps
        // Esc to cancel/close, including the help overlay and global search.
        if let MouseEventKind::Down(MouseButton::Left) = mouse.kind {
            let pos = Position::new(mouse.column, mouse.row);
            if self.mouse_areas.modal_close.contains(pos) {
                let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
                return self.handle_event(Event::Key(esc));
            }
        }

        // The help overlay owns the screen while visible.
        if self.help.visible {
            return AppAction::None;
        }

        if self.global_search_open {
            return self.handle_global_search_mouse(mouse);
        }

        match mouse.kind {
            MouseEventKind::ScrollUp => self.scroll_current_view(-WHEEL_LINES),
            MouseEventKind::ScrollDown => self.scroll_current_view(WHEEL_LINES),
            MouseEventKind::Down(MouseButton::Left) => self.handle_click(mouse.column, mouse.row),
            _ => AppAction::None,
        }
    }

    fn scroll_current_view(&mut self, delta: isize) -> AppAction {
        // Don't move the list underneath an open popup.
        if self.current_view_has_popup() {
            return AppAction::None;
        }
        // Scrolling shifts which item sits under the cursor, so break any
        // pending double-click sequence.
        self.last_click = None;
        match &self.view {
            AppView::Library => self.library.scroll_by(delta),
            AppView::Collections => self.collections.scroll_by(delta),
            AppView::AlbumDetail { .. } | AppView::LooseTracks => {
                self.album_detail.scroll_by(delta)
            }
            AppView::CollectionDetail { .. } => self.collection_detail.scroll_by(delta),
            AppView::Import | AppView::Editor { .. } => {}
        }
        AppAction::None
    }

    fn handle_click(&mut self, x: u16, y: u16) -> AppAction {
        // Ignore mouse clicks (other than the modal `[x]` button handled in
        // `handle_mouse`) while a modal popup or the search bar owns input.
        if self.current_view_has_popup() {
            return AppAction::None;
        }

        // Status-bar hints act like pressing the key they label, except when
        // the search bar is focused (where dispatching e.g. 'd' or 'q' would
        // type into the search input instead of invoking the hint action).
        if !self.search.focused {
            let hint = self
                .mouse_areas
                .status_hints
                .iter()
                .find(|(rect, _)| rect.contains(Position::new(x, y)))
                .map(|(_, key)| key.clone());
            if let Some(hint) = hint {
                self.last_click = None;
                if let Some(key) = key_from_hint(&hint) {
                    return self.handle_event(Event::Key(key));
                }
                return AppAction::None;
            }
        }

        let double = self.register_click(x, y);

        // Search bar focuses on click.
        if self.mouse_areas.search_bar.contains(Position::new(x, y)) {
            if self.view_supports_search() {
                self.search.focused = true;
            }
            return AppAction::None;
        }

        // The tab indicator toggles between Albums and Collections.
        if self.mouse_areas.tab_indicator.contains(Position::new(x, y)) {
            match self.view {
                AppView::Library => self.switch_view(AppView::Collections),
                AppView::Collections => self.switch_view(AppView::Library),
                _ => {}
            }
            return AppAction::None;
        }

        // The header inbox badge opens the import wizard.
        if self.mouse_areas.inbox.contains(Position::new(x, y)) {
            self.switch_view(AppView::Import);
            return AppAction::None;
        }

        // Clicking into view content unfocuses the search bar.
        self.search.focused = false;

        let confirm = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        // Track tables have no Enter binding; `e` opens the editor there.
        let edit = KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE);
        match &self.view {
            AppView::Library => {
                // Column-header clicks sort (active column toggles direction).
                if self.library.sort_header_at(x, y) {
                    self.last_click = None;
                    return self.process_library_action(LibraryAction::SortChanged);
                }
                if self.library.select_at(x, y) && double {
                    return self.handle_library_key(confirm);
                }
                AppAction::None
            }
            AppView::Collections => {
                // Column-header clicks sort (active column toggles direction).
                if self.collections.sort_header_at(x, y) {
                    self.last_click = None;
                    self.reload_collections();
                    return AppAction::None;
                }
                if self.collections.select_at(x, y) && double {
                    return self.handle_collections_key(confirm);
                }
                AppAction::None
            }
            AppView::AlbumDetail { .. } | AppView::LooseTracks => {
                if self.album_detail.select_at(x, y) && double {
                    return self.handle_detail_key(edit);
                }
                AppAction::None
            }
            AppView::CollectionDetail { .. } => {
                if self.collection_detail.select_at(x, y) && double {
                    return self.handle_collection_detail_key(edit);
                }
                AppAction::None
            }
            AppView::Import | AppView::Editor { .. } => AppAction::None,
        }
    }

    fn handle_global_search_mouse(&mut self, mouse: MouseEvent) -> AppAction {
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.last_click = None;
                self.global_search.scroll_by(-WHEEL_LINES);
            }
            MouseEventKind::ScrollDown => {
                self.last_click = None;
                self.global_search.scroll_by(WHEEL_LINES);
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let pos = Position::new(mouse.column, mouse.row);
                // Clicking outside the overlay dismisses it.
                if !self.mouse_areas.global_search.contains(pos) {
                    self.last_click = None;
                    return self.handle_global_search_action(GlobalSearchAction::Close);
                }
                let double = self.register_click(mouse.column, mouse.row);
                if self.global_search.select_at(mouse.column, mouse.row) && double {
                    let confirm = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
                    let music_dir = self.settings.library.music_dir.clone();
                    let action = self
                        .global_search
                        .handle_key(confirm, &self.conn, &music_dir);
                    return self.handle_global_search_action(action);
                }
            }
            _ => {}
        }
        AppAction::None
    }

    /// Register a left-click and return whether it completes a double-click
    /// (same cell as the previous click, within the threshold). Resets
    /// `last_click` when a double-click fires so a triple-click doesn't fire
    /// a second double-click.
    fn register_click(&mut self, x: u16, y: u16) -> bool {
        let now = Instant::now();
        let double = self.last_click.is_some_and(|(t, lx, ly)| {
            now.duration_since(t) < Duration::from_millis(DOUBLE_CLICK_MS) && lx == x && ly == y
        });
        self.last_click = if double { None } else { Some((now, x, y)) };
        double
    }
}
