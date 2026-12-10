//! Top-level `App` state and entry points. The detailed handling lives in
//! sibling submodules — `handlers` owns key/action processing and navigation,
//! `mouse` owns mouse dispatch, `render` owns every draw call.

mod handlers;
mod mouse;
mod render;

use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEvent};
use rusqlite::Connection;

use crate::config::Settings;
use crate::db::queries;

use super::keybindings as keys;
use super::mouse::MouseAreas;
use super::themes::omarchy::ThemeFingerprint;
use super::themes::{self, Theme};
use super::views::collections::{CollectionDetailView, CollectionsView};
use super::views::detail::AlbumDetailView;
use super::views::edit::EditorView;
use super::views::global_search::GlobalSearchView;
use super::views::help::HelpOverlay;
use super::views::import::ImportView;
use super::views::library::LibraryView;
use super::widgets::cover_preview::CoverRegistry;
use super::widgets::input::TextInput;

const OMARCHY_THEME_POLL_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq)]
pub enum AppView {
    Library,
    Collections,
    AlbumDetail { album_id: i64 },
    LooseTracks,
    CollectionDetail { collection_id: i64 },
    Import,
    Editor { track_id: i64 },
}

pub enum AppAction {
    None,
    Quit,
}

pub struct App {
    pub view: AppView,
    pub theme: Theme,
    pub conn: Connection,
    pub settings: Settings,
    pub inbox_count: usize,
    pub track_count: i64,
    pub should_quit: bool,

    // View states
    pub library: LibraryView,
    pub collections: CollectionsView,
    pub album_detail: AlbumDetailView,
    pub collection_detail: CollectionDetailView,
    pub import: ImportView,
    pub editor: EditorView,
    pub help: HelpOverlay,
    pub global_search: GlobalSearchView,
    pub global_search_open: bool,

    // Search
    pub search: TextInput,
    pub search_debounce: Option<Instant>,

    // View to return to when leaving the editor
    editor_return_to: Option<AppView>,

    /// Session-wide cover-art renderer — one picker + per-path protocol
    /// cache shared across every view that shows album art.
    pub covers: CoverRegistry,

    /// Mouse hit regions refreshed every render.
    pub mouse_areas: MouseAreas,
    /// Last left-click `(time, column, row)` for double-click detection.
    last_click: Option<(Instant, u16, u16)>,

    /// Last observed Omarchy theme file fingerprint for live theme switching.
    omarchy_theme_fingerprint: Option<ThemeFingerprint>,
    /// Last time we checked Omarchy's active theme file on disk.
    last_theme_check: Option<Instant>,
}

impl App {
    pub fn new(conn: Connection, settings: Settings, theme: Theme) -> Self {
        Self::new_with_covers(conn, settings, theme, CoverRegistry::new())
    }

    /// Construct an `App` with cover previews disabled (no stdio terminal probe),
    /// suitable for deterministic headless TUI integration tests.
    #[allow(dead_code)]
    pub fn new_headless(conn: Connection, settings: Settings, theme: Theme) -> Self {
        Self::new_with_covers(conn, settings, theme, CoverRegistry::headless())
    }

    fn new_with_covers(
        conn: Connection,
        settings: Settings,
        theme: Theme,
        covers: CoverRegistry,
    ) -> Self {
        let track_count = queries::count_tracks(&conn).unwrap_or(0);
        let omarchy_theme_fingerprint = if themes::uses_omarchy_theme(&settings.ui) {
            themes::omarchy::theme_fingerprint()
        } else {
            None
        };

        let mut app = Self {
            view: AppView::Library,
            theme,
            conn,
            settings,
            inbox_count: 0,
            track_count,
            should_quit: false,

            library: LibraryView::default(),
            collections: CollectionsView::default(),
            album_detail: AlbumDetailView::default(),
            collection_detail: CollectionDetailView::default(),
            import: ImportView::default(),
            editor: EditorView::default(),
            help: HelpOverlay::default(),
            global_search: GlobalSearchView::default(),
            global_search_open: false,

            search: TextInput::new("press / to filter, g for global search"),
            search_debounce: None,

            editor_return_to: None,

            covers,

            mouse_areas: MouseAreas::default(),
            last_click: None,

            omarchy_theme_fingerprint,
            last_theme_check: Some(Instant::now()),
        };

        // Initial data load
        app.library
            .load(&app.conn, &app.settings.library.music_dir, None)
            .ok();
        app
    }

    pub fn handle_event(&mut self, event: Event) -> AppAction {
        match event {
            Event::Key(key) => self.handle_key_event(key),
            Event::Mouse(mouse) if self.settings.ui.mouse => self.handle_mouse(mouse),
            _ => AppAction::None,
        }
    }

    fn handle_key_event(&mut self, key: KeyEvent) -> AppAction {
        // Skip key release events
        if key.kind != event::KeyEventKind::Press {
            return AppAction::None;
        }
        // Any keyboard action breaks a double-click sequence.
        self.last_click = None;

        // Help overlay captures all input when visible
        if self.help.visible {
            return self.help.handle_key(key);
        }

        // Global search captures all input when open
        if self.global_search_open {
            let action =
                self.global_search
                    .handle_key(key, &self.conn, &self.settings.library.music_dir);
            return self.handle_global_search_action(action);
        }

        // Global keys (suppressed when a view popup is accepting text input)
        // The import view intercepts `q` to show a cancel confirmation
        // rather than quitting the app directly.
        let view_captures_input = self.current_view_has_popup();
        let dirty_editor = matches!(self.view, AppView::Editor { .. }) && self.editor.is_dirty();
        let suppress_quit = view_captures_input || self.view == AppView::Import || dirty_editor;
        if !self.search.focused && !suppress_quit && keys::is_quit(&key) {
            return AppAction::Quit;
        }
        if !self.search.focused && !view_captures_input {
            if keys::is_help(&key) {
                self.help.visible = true;
                return AppAction::None;
            }
            if keys::is_refresh(&key) {
                self.refresh();
                return AppAction::None;
            }
        }

        let search_supported = self.view_supports_search();
        if self.search.focused && !search_supported {
            self.search.focused = false;
            self.search.clear();
        }

        // Search bar handling
        if self.search.focused {
            if keys::is_back(&key) {
                self.search.focused = false;
                self.search.clear();
                self.on_search_changed();
                return AppAction::None;
            }
            if keys::is_confirm(&key) {
                self.search.focused = false;
                return AppAction::None;
            }
            if self.search.handle_key(key) {
                self.search_debounce = Some(Instant::now() + Duration::from_millis(150));
            }
            return AppAction::None;
        }

        if search_supported && !view_captures_input && keys::is_search_focus(&key) {
            self.search.focused = true;
            return AppAction::None;
        }

        // Global search: g opens it from browse views, but not from import
        // review or the editor where it can discard in-progress work.
        if !matches!(self.view, AppView::Import | AppView::Editor { .. })
            && !view_captures_input
            && key.code == KeyCode::Char('g')
        {
            self.global_search.open();
            self.global_search_open = true;
            return AppAction::None;
        }

        // Delegate to current view
        match &self.view {
            AppView::Library => self.handle_library_key(key),
            AppView::Collections => self.handle_collections_key(key),
            AppView::AlbumDetail { .. } | AppView::LooseTracks => self.handle_detail_key(key),
            AppView::CollectionDetail { .. } => self.handle_collection_detail_key(key),
            AppView::Import => self.handle_import_key(key),
            AppView::Editor { .. } => self.handle_editor_key(key),
        }
    }

    /// Returns true if the current view has a modal popup that should capture text input.
    fn current_view_has_popup(&self) -> bool {
        match self.view {
            AppView::Library => self.library.has_popup(),
            AppView::AlbumDetail { .. } | AppView::LooseTracks => self.album_detail.has_popup(),
            AppView::Collections => self.collections.has_popup(),
            AppView::CollectionDetail { .. } => self.collection_detail.has_popup(),
            AppView::Editor { .. } => self.editor.has_popup(),
            AppView::Import => self.import.has_popup(),
        }
    }

    fn view_supports_search(&self) -> bool {
        matches!(
            self.view,
            AppView::Library
                | AppView::Collections
                | AppView::AlbumDetail { .. }
                | AppView::LooseTracks
                | AppView::CollectionDetail { .. }
        )
    }

    pub(super) fn reload_theme(&mut self) {
        self.theme = themes::resolve_theme(&self.settings.ui);
        if themes::uses_omarchy_theme(&self.settings.ui) {
            self.omarchy_theme_fingerprint = themes::omarchy::theme_fingerprint();
            self.last_theme_check = Some(Instant::now());
        }
    }

    fn poll_omarchy_theme(&mut self) {
        if !themes::uses_omarchy_theme(&self.settings.ui) {
            return;
        }
        let now = Instant::now();
        if let Some(last) = self.last_theme_check
            && now.duration_since(last) < OMARCHY_THEME_POLL_INTERVAL
        {
            return;
        }
        self.last_theme_check = Some(now);

        let current_fp = themes::omarchy::theme_fingerprint();
        if current_fp != self.omarchy_theme_fingerprint {
            self.omarchy_theme_fingerprint = current_fp;
            self.theme = themes::resolve_theme(&self.settings.ui);
        }
    }

    pub fn tick(&mut self) {
        // Check debounced search
        if let Some(deadline) = self.search_debounce
            && Instant::now() >= deadline
        {
            self.on_search_changed();
            self.search_debounce = None;
        }

        // Follow live Omarchy Linux theme switches (`Super+Ctrl+T`)
        self.poll_omarchy_theme();

        // Tick import view for background operations
        if self.view == AppView::Import {
            self.import.tick(&self.conn);
        }

        // Tick album detail so an in-flight cover-art fetch can land even
        // while the user isn't pressing keys. Cheap no-op when nothing is
        // pending.
        if matches!(self.view, AppView::AlbumDetail { .. }) {
            self.album_detail.tick(
                &self.conn,
                &self.settings.library.music_dir,
                &mut self.covers,
            );
        }
    }
}
