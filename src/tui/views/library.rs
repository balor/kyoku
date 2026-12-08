use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Alignment, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table};
use rusqlite::Connection;

use crate::config::Settings;
use crate::core::{organizer, pruner};
use crate::db::queries::{self, AlbumRow, AlbumSort};
use crate::error::Result;
use crate::tui::keybindings as keys;
use crate::tui::selection::Selection;
use crate::tui::themes::Theme;
use crate::tui::widgets::add_to_collection::{AddToCollectionPopup, PopupAction};
use crate::tui::widgets::confirm_delete::{ConfirmAction, ConfirmDelete};
use crate::tui::widgets::list_cursor::ListCursor;
use crate::tui::widgets::track_table;

pub enum LibraryAction {
    None,
    OpenAlbum(i64),
    OpenLoose,
    SortChanged,
    OrganizeAll,
    /// User confirmed a delete — caller should reload library data and refresh counts.
    Deleted,
}

pub struct LibraryView {
    pub albums: Vec<AlbumRow>,
    pub selected: usize,
    pub scroll_offset: usize,
    pub total_albums: usize,
    pub loose_count: i64,
    pub sort: AlbumSort,
    pub sort_ascending: bool,
    pub add_to_collection: Option<AddToCollectionPopup>,
    pub organize_plan: Option<crate::core::organizer::OrganizePlan>,
    pub organize_details: bool,
    pub organize_scroll: usize,
    /// Last viewport-aware `max_scroll` reported by the organize-popup
    /// renderer. Used by `handle_key` to clamp scroll increments so pressing
    /// `j` at the bottom doesn't let the counter drift past the content.
    pub organize_max_scroll: usize,
    pub notice: Option<String>,
    /// Album ids the user has marked for batch actions (e.g. delete). Keyed
    /// by id so sort/filter don't lose the set.
    pub selection: Selection,
    /// Pending delete — built by `d` and consumed by the confirm popup.
    pub pending_delete: Option<(pruner::DeletePlan, ConfirmDelete)>,
    /// Table area from the last render, for mouse hit-testing.
    pub table_area: Rect,
    /// Sortable column-header rects from the last render (mouse clicks).
    pub header_sorts: Vec<(Rect, AlbumSort)>,
    /// `[x]` close-button rect of the currently-open popup, if any.
    pub modal_close: Rect,
}

impl Default for LibraryView {
    fn default() -> Self {
        Self {
            albums: Vec::new(),
            selected: 0,
            scroll_offset: 0,
            total_albums: 0,
            loose_count: 0,
            sort: AlbumSort::Artist,
            sort_ascending: true,
            add_to_collection: None,
            organize_plan: None,
            organize_details: false,
            organize_scroll: 0,
            organize_max_scroll: 0,
            notice: None,
            selection: Selection::default(),
            pending_delete: None,
            table_area: Rect::default(),
            header_sorts: Vec::new(),
            modal_close: Rect::default(),
        }
    }
}

impl LibraryView {
    pub fn load(
        &mut self,
        conn: &Connection,
        music_dir: &Path,
        search: Option<&str>,
    ) -> Result<()> {
        let prev_album_id = self.albums.get(self.selected).map(|a| a.id);
        let prev_was_loose = self.loose_count > 0 && self.selected == self.albums.len();
        self.selection.clear();
        self.pending_delete = None;
        if let Some(query) = search.map(str::trim).filter(|q| !q.is_empty()) {
            self.albums = queries::search_albums(
                conn,
                music_dir,
                query,
                self.sort,
                self.sort_ascending,
                500,
            )?;
            self.total_albums = self.albums.len();
            self.loose_count = 0;
        } else {
            self.albums =
                queries::list_albums(conn, music_dir, self.sort, self.sort_ascending, 0, 500)?;
            self.total_albums = self.albums.len();
            self.loose_count = queries::count_loose_tracks(conn)?;
        }
        if let Some(id) = prev_album_id
            && let Some(pos) = self.albums.iter().position(|a| a.id == id)
        {
            self.selected = pos;
        } else if prev_was_loose && self.loose_count > 0 {
            self.selected = self.albums.len();
        } else {
            self.clamp_selection();
        }
        Ok(())
    }

    fn item_count(&self) -> usize {
        let base = self.albums.len();
        if self.loose_count > 0 { base + 1 } else { base }
    }

    fn clamp_selection(&mut self) {
        let count = self.item_count();
        if count == 0 {
            self.selected = 0;
        } else if self.selected >= count {
            self.selected = count - 1;
        }
    }

    pub fn has_popup(&self) -> bool {
        self.add_to_collection.is_some()
            || self.organize_plan.is_some()
            || self.pending_delete.is_some()
    }

    /// If (x, y) hits a sortable column header, switch the sort to that
    /// column — clicking the already-active column toggles direction — and
    /// return true so the caller reloads the list.
    pub fn sort_header_at(&mut self, x: u16, y: u16) -> bool {
        let hit = self
            .header_sorts
            .iter()
            .find(|(rect, _)| rect.contains(ratatui::layout::Position::new(x, y)));
        let Some((_, sort)) = hit else {
            return false;
        };
        let sort = *sort;
        if self.sort == sort {
            self.sort_ascending = !self.sort_ascending;
        } else {
            self.sort = sort;
            self.sort_ascending = true;
        }
        true
    }

    /// Move the cursor `delta` rows (mouse wheel). Rendering recomputes the
    /// scroll offset to keep the cursor visible.
    pub fn scroll_by(&mut self, delta: isize) {
        let count = self.item_count();
        if count == 0 {
            return;
        }
        self.selected = self.selected.saturating_add_signed(delta).min(count - 1);
    }

    /// Select the list row at terminal cell `(x, y)`. Returns true when a data
    /// row was hit (false for border/header/out-of-range clicks).
    pub fn select_at(&mut self, x: u16, y: u16) -> bool {
        // Rows render below the table's top border and header row.
        let header_rows = 2;
        let count = self.item_count();
        match crate::tui::mouse::row_at(self.table_area, header_rows, self.scroll_offset, x, y) {
            Some(row) if row < count => {
                self.selected = row;
                true
            }
            _ => false,
        }
    }

    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        conn: &Connection,
        settings: &Settings,
    ) -> LibraryAction {
        // Delete-confirm popup captures input
        if let Some((plan, popup)) = &mut self.pending_delete {
            match popup.handle_key(key) {
                ConfirmAction::None => return LibraryAction::None,
                ConfirmAction::Cancel => {
                    self.pending_delete = None;
                    return LibraryAction::None;
                }
                ConfirmAction::Confirm { delete_files } => {
                    let file_delete_roots = organizer::file_delete_roots(settings);
                    let plan = plan.clone();
                    self.pending_delete = None;
                    match pruner::apply_delete_plan(
                        conn,
                        &settings.library.music_dir,
                        &plan,
                        delete_files,
                        &file_delete_roots,
                    ) {
                        Ok(report) => {
                            let mut parts = Vec::new();
                            if report.albums_deleted > 0 {
                                parts.push(format!("{} album(s)", report.albums_deleted));
                            }
                            if report.tracks_deleted > 0 {
                                parts.push(format!("{} track(s)", report.tracks_deleted));
                            }
                            if report.files_deleted > 0 {
                                parts.push(format!("{} file(s)", report.files_deleted));
                            }
                            if report.dirs_cleaned > 0 {
                                parts.push(format!("{} dirs cleaned", report.dirs_cleaned));
                            }
                            let msg = if parts.is_empty() {
                                "Nothing to delete".to_string()
                            } else {
                                format!("Deleted: {}", parts.join(", "))
                            };
                            self.notice = Some(msg);
                        }
                        Err(e) => {
                            self.notice = Some(format!("Delete failed: {}", e));
                        }
                    }
                    self.selection.clear();
                    return LibraryAction::Deleted;
                }
            }
        }

        // Organize popup captures input
        if self.organize_plan.is_some() {
            if keys::is_confirm(&key) {
                // Apply is handled by the caller (app.rs) — return the action
                return LibraryAction::OrganizeAll;
            }
            if keys::is_back(&key) {
                if self.organize_details {
                    self.organize_details = false;
                    self.organize_scroll = 0;
                } else {
                    self.organize_plan = None;
                }
                return LibraryAction::None;
            }
            if key.code == KeyCode::Char('d') {
                self.organize_details = !self.organize_details;
                self.organize_scroll = 0;
                return LibraryAction::None;
            }
            // Scrolling is available in both the summary and details views.
            let max = self.organize_max_scroll;
            if keys::is_down(&key) {
                self.organize_scroll = (self.organize_scroll + 1).min(max);
            }
            if keys::is_up(&key) {
                self.organize_scroll = self.organize_scroll.saturating_sub(1);
            }
            if keys::is_page_down(&key) {
                self.organize_scroll = (self.organize_scroll + 20).min(max);
            }
            if keys::is_page_up(&key) {
                self.organize_scroll = self.organize_scroll.saturating_sub(20);
            }
            if keys::is_half_page_down(&key) {
                self.organize_scroll = (self.organize_scroll + 10).min(max);
            }
            if keys::is_half_page_up(&key) {
                self.organize_scroll = self.organize_scroll.saturating_sub(10);
            }
            return LibraryAction::None;
        }

        // Add-to-collection popup captures input
        if let Some(popup) = &mut self.add_to_collection {
            match popup.handle_key(key, conn) {
                PopupAction::None => {}
                PopupAction::Closed(notice) => {
                    self.add_to_collection = None;
                    if let Some(n) = notice
                        && !n.is_empty()
                    {
                        self.notice = Some(n);
                    }
                }
            }
            return LibraryAction::None;
        }

        let count = self.item_count();

        let mut cursor = ListCursor::new(self.selected, self.scroll_offset);
        if cursor.handle_key(&key, count) {
            self.selected = cursor.selected;
            self.scroll_offset = cursor.scroll;
            return LibraryAction::None;
        }

        if keys::is_back(&key) && !self.selection.is_empty() {
            self.selection.clear();
            return LibraryAction::None;
        }

        if keys::is_toggle_select(&key) {
            // Only albums can be marked; the [loose] virtual row is skipped.
            if self.selected < self.albums.len() {
                let id = self.albums[self.selected].id;
                self.selection.toggle(id);
                // Advance cursor for quick range-marking.
                if count > 0 && self.selected < count - 1 {
                    self.selected += 1;
                }
            }
            return LibraryAction::None;
        }

        if keys::is_delete(&key) {
            if self.selection.is_empty() && self.selected >= self.albums.len() {
                match queries::list_loose_track_ids(conn).and_then(|ids| {
                    let file_delete_roots = organizer::file_delete_roots(settings);
                    pruner::plan_delete_tracks(
                        conn,
                        &settings.library.music_dir,
                        &ids,
                        &file_delete_roots,
                    )
                }) {
                    Ok(plan) => {
                        if plan.is_empty() {
                            self.notice = Some("Nothing to delete".to_string());
                            return LibraryAction::None;
                        }
                        let popup = build_loose_confirm(&plan);
                        self.pending_delete = Some((plan, popup));
                    }
                    Err(e) => {
                        self.notice = Some(format!("Delete plan failed: {}", e));
                    }
                }
                return LibraryAction::None;
            }

            let ids: Vec<i64> = if self.selection.is_empty() {
                if self.selected < self.albums.len() {
                    vec![self.albums[self.selected].id]
                } else {
                    Vec::new()
                }
            } else {
                self.selection.ids()
            };
            if ids.is_empty() {
                return LibraryAction::None;
            }
            let file_delete_roots = organizer::file_delete_roots(settings);
            match pruner::plan_delete_albums(
                conn,
                &settings.library.music_dir,
                &ids,
                &file_delete_roots,
            ) {
                Ok(plan) => {
                    if plan.is_empty() {
                        self.notice = Some("Nothing to delete".to_string());
                        return LibraryAction::None;
                    }
                    let popup = build_album_confirm(&plan, ids.len());
                    self.pending_delete = Some((plan, popup));
                }
                Err(e) => {
                    self.notice = Some(format!("Delete plan failed: {}", e));
                }
            }
            return LibraryAction::None;
        }

        if keys::is_confirm(&key) {
            if self.selected < self.albums.len() {
                return LibraryAction::OpenAlbum(self.albums[self.selected].id);
            }
            // [loose] virtual entry
            if self.loose_count > 0 {
                return LibraryAction::OpenLoose;
            }
            return LibraryAction::None;
        }

        if key.code == KeyCode::Char('s') {
            self.sort = self.sort.next();
            self.sort_ascending = true;
            return LibraryAction::SortChanged;
        }

        if key.code == KeyCode::Char('S') {
            self.sort_ascending = !self.sort_ascending;
            return LibraryAction::SortChanged;
        }

        if key.code == KeyCode::Char('O') {
            return LibraryAction::OrganizeAll;
        }

        // p/P — play marked albums (list order) or the album under the
        // cursor; the [loose] row plays all loose tracks. P is reserved
        // for enqueue later and currently behaves the same as p.
        if keys::is_play(&key) || keys::is_play_scope(&key) {
            let music_dir = &settings.library.music_dir;
            let album_ids: Vec<i64> = if !self.selection.is_empty() {
                self.albums
                    .iter()
                    .filter(|a| self.selection.contains(a.id))
                    .map(|a| a.id)
                    .collect()
            } else if self.selected < self.albums.len() {
                vec![self.albums[self.selected].id]
            } else {
                Vec::new()
            };

            let (items, context): (Vec<crate::core::player::PlayItem>, String) = if !album_ids
                .is_empty()
            {
                let mut items = Vec::new();
                let mut names = Vec::new();
                for id in &album_ids {
                    if let Ok(tracks) = crate::core::player::album_items(conn, music_dir, *id) {
                        items.extend(tracks);
                    }
                    if let Some(a) = self.albums.iter().find(|a| &a.id == id) {
                        names.push(a.title.clone());
                    }
                }
                let context = if names.len() == 1 {
                    names.pop().unwrap_or_default()
                } else {
                    format!("{} albums", names.len())
                };
                (items, context)
            } else {
                // [loose] virtual row.
                let rows = queries::list_loose_tracks(conn, music_dir, 0, 5000).unwrap_or_default();
                (
                    crate::core::player::items_from_rows(&rows, None),
                    "loose tracks".to_string(),
                )
            };

            self.notice = Some(match crate::core::player::play(settings, items) {
                Ok(outcome) => crate::core::player::outcome_notice(&outcome, &context),
                Err(e) => format!("Play failed: {}", e),
            });
            return LibraryAction::None;
        }

        if key.code == KeyCode::Char('a') {
            // Add whole album (all tracks of selected album) to a collection
            if self.selected < self.albums.len() {
                let album = &self.albums[self.selected];
                if let Ok(tracks) =
                    queries::get_album_tracks(conn, &settings.library.music_dir, album.id)
                    && !tracks.is_empty()
                {
                    let ids: Vec<i64> = tracks.iter().map(|t| t.id).collect();
                    let display = format!("{} ({} tracks)", album.title, tracks.len());
                    self.add_to_collection = Some(AddToCollectionPopup::open(ids, display, conn));
                }
            }
            return LibraryAction::None;
        }

        LibraryAction::None
    }

    pub fn render(&mut self, frame: &mut Frame, area: Rect, theme: &Theme) {
        self.table_area = area;
        self.modal_close = Rect::default();
        self.header_sorts.clear();
        if self.item_count() == 0 {
            let text = "No albums yet. Press 'i' to import.";
            let line_w = text.chars().count() as u16;
            let y = area.y + area.height / 2;
            let x = area.x + area.width.saturating_sub(line_w) / 2;
            let w = line_w.min(area.width);
            let centered = Rect::new(x, y, w, 1);
            let msg = Paragraph::new(Span::styled(text, Style::default().fg(theme.fg_muted)))
                .alignment(Alignment::Center)
                .style(Style::default().bg(theme.bg));
            frame.render_widget(msg, centered);
        } else {
            // Top border separates the search bar from the table header.
            let visible_height = area.height.saturating_sub(2) as usize; // -1 border, -1 header

            // Symmetric scrolloff = 1: keep 1 row visible above and below the
            // cursor whenever there's content to show in those slots. Persist
            // the result so navigation stays sticky frame-to-frame.
            self.scroll_offset =
                compute_scroll_offset(self.selected, self.scroll_offset, visible_height);
            let scroll_offset = self.scroll_offset;

            // Build rows
            let mut rows: Vec<Row> = Vec::new();
            let count = self.item_count();

            for i in scroll_offset..count.min(scroll_offset + visible_height) {
                let is_selected = i == self.selected;

                let row = if i < self.albums.len() {
                    let album = &self.albums[i];
                    let artist = album.album_artist.as_deref().unwrap_or("(unknown)");
                    let year = album.year.map(|y| y.to_string()).unwrap_or_default();
                    let fmt = abbreviate_formats(&album.formats);
                    let gutter_span = if self.selection.contains(album.id) {
                        Span::styled("▎", Style::default().fg(theme.accent))
                    } else {
                        Span::raw(" ")
                    };

                    Row::new(vec![
                        Cell::from(gutter_span),
                        Cell::from(artist.to_string()),
                        Cell::from(album.title.clone()),
                        track_table::year_cell(year),
                        track_table::count_cell(album.track_count),
                        Cell::from(fmt),
                    ])
                } else {
                    // [loose] entry
                    Row::new(vec![
                        Cell::from(" "),
                        Cell::from(Span::styled("[loose]", Style::default().fg(theme.fg_muted))),
                        Cell::from(Span::styled(
                            format!("{} unalbumed tracks", self.loose_count),
                            Style::default().fg(theme.fg_muted),
                        )),
                        track_table::year_cell(""),
                        track_table::count_cell(self.loose_count),
                        Cell::from("mix"),
                    ])
                };

                rows.push(row.style(track_table::row_style(theme, i, is_selected)));
            }

            // Mark the active sort column directly in its header instead of
            // burning a screen row on a `[sort: ...]` indicator. ▲ = ascending,
            // ▼ = descending.
            let arrow = if self.sort_ascending { "▲" } else { "▼" };
            let header_cell = |label: &str, sort_for: Option<AlbumSort>| {
                let active = sort_for == Some(self.sort);
                let text = if active {
                    format!("{} {}", label, arrow)
                } else {
                    label.to_string()
                };
                let text = match sort_for {
                    Some(AlbumSort::Year) => format!("{:>6}", text),
                    Some(AlbumSort::TrackCount) => format!("{:>8}", text),
                    _ => text,
                };
                let style = if active {
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
                } else {
                    Style::default().fg(theme.accent)
                };
                Cell::from(Span::styled(text, style))
            };
            let header = Row::new(vec![
                Cell::from(" "),
                header_cell("Artist", Some(AlbumSort::Artist)),
                header_cell("Album", Some(AlbumSort::Album)),
                header_cell("Year", Some(AlbumSort::Year)),
                header_cell("Tracks", Some(AlbumSort::TrackCount)),
                header_cell("Fmt", Some(AlbumSort::Format)),
            ])
            .style(Style::default().add_modifier(Modifier::BOLD))
            .bottom_margin(0);

            let table = Table::new(rows, track_table::album_list_widths())
                .header(header)
                .block(
                    Block::default()
                        .borders(Borders::TOP)
                        .border_style(Style::default().fg(theme.border)),
                );

            frame.render_widget(table, area);

            // Record sortable header rects for mouse clicks. Mirrors the Table
            // widget's own layout: horizontal split with the same width
            // constraints, default flex (start) and 1-column spacing, applied to
            // the header row just below the table's top border.
            let header_row = Rect::new(area.x, area.y + 1, area.width, 1);
            let cols = Layout::horizontal(track_table::album_list_widths())
                .spacing(1)
                .split(header_row);
            for (idx, sort) in [
                (1, AlbumSort::Artist),
                (2, AlbumSort::Album),
                (3, AlbumSort::Year),
                (4, AlbumSort::TrackCount),
                (5, AlbumSort::Format),
            ] {
                if let Some(rect) = cols.get(idx) {
                    self.header_sorts.push((*rect, sort));
                }
            }
        }

        // Add-to-collection popup overlay
        if let Some(popup) = &self.add_to_collection {
            self.modal_close = popup.render(frame, area, theme);
        }

        // Delete-confirm popup overlay
        if let Some((_, popup)) = &self.pending_delete {
            self.modal_close = popup.render(frame, area, theme);
        }

        // Organize preview popup
        if let Some(plan) = &self.organize_plan {
            use crate::tui::widgets::organize_popup::{self, OrganizePopupOptions, OrganizeView};
            let nothing = plan.is_empty();
            let (view, title, hint, width_pct) = if self.organize_details {
                (
                    OrganizeView::Details,
                    "Organize Library — Details",
                    "Enter = apply · d = summary · j/k = scroll · Esc = back",
                    90,
                )
            } else if nothing {
                (OrganizeView::Summary, "Organize Library", "Esc = close", 85)
            } else {
                (
                    OrganizeView::Summary,
                    "Organize Library",
                    "Enter = apply · d = details · j/k = scroll · Esc = cancel",
                    85,
                )
            };
            let (max_scroll, close) = organize_popup::render(
                frame,
                area,
                theme,
                plan,
                &mut self.organize_scroll,
                OrganizePopupOptions {
                    view,
                    title,
                    hint,
                    width_pct,
                },
            );
            self.organize_max_scroll = max_scroll;
            self.modal_close = close;
        }
    }

    pub fn render_detail_bar(&self, frame: &mut Frame, area: Rect, theme: &Theme) {
        if let Some(notice) = &self.notice {
            let p = Paragraph::new(Span::styled(
                format!(" {} ", notice),
                Style::default().fg(theme.green),
            ))
            .style(Style::default().bg(theme.bg_alt));
            frame.render_widget(p, area);
            return;
        }
        if self.selected < self.albums.len() {
            let album = &self.albums[self.selected];
            let artist = album.album_artist.as_deref().unwrap_or("(unknown)");
            let year = album.year.map(|y| format!(" ({})", y)).unwrap_or_default();
            let fmt = abbreviate_formats(&album.formats);
            let duration = format_duration_ms(album.total_duration_ms);

            let detail = format!(
                " {} — {}{} · {} · {} tracks · {}",
                artist, album.title, year, fmt, album.track_count, duration
            );
            let p = Paragraph::new(Span::styled(detail, Style::default().fg(theme.fg_dim)))
                .style(Style::default().bg(theme.bg_alt));
            frame.render_widget(p, area);
        } else if self.loose_count > 0 {
            let detail = format!(" {} loose tracks (no album)", self.loose_count);
            let p = Paragraph::new(Span::styled(detail, Style::default().fg(theme.fg_muted)))
                .style(Style::default().bg(theme.bg_alt));
            frame.render_widget(p, area);
        }
    }
}

fn abbreviate_formats(formats: &str) -> String {
    let fmts: Vec<&str> = formats.split(',').collect();
    if fmts.len() == 1 {
        fmts[0].to_uppercase()
    } else {
        "mix".to_string()
    }
}

fn delete_file_count_label(plan: &pruner::DeletePlan) -> String {
    let audio = plan.files_to_delete.len() + plan.collection_copies_to_delete.len();
    let covers = plan.cover_files_to_delete.len();
    let total = plan.deletable_file_count();
    if covers == 0 {
        format!("{} file(s)", total)
    } else if audio == 0 {
        format!("{} file(s): {} cover file(s)", total, covers)
    } else {
        format!(
            "{} file(s): {} audio file(s) + {} cover file(s)",
            total, audio, covers
        )
    }
}

fn build_loose_confirm(plan: &pruner::DeletePlan) -> ConfirmDelete {
    let primary = format!("Delete {} loose track(s)?", plan.track_ids.len());
    let summary = format!("{} on disk", delete_file_count_label(plan));
    let mut popup = ConfirmDelete::new("Confirm delete", primary).with_summary(summary);
    if plan.deletable_file_count() == 0 {
        popup = popup.without_checkbox();
    } else {
        popup = popup.with_checkbox_label(format!(
            "Also delete {} from disk",
            delete_file_count_label(plan)
        ));
    }
    popup
}

fn build_album_confirm(plan: &pruner::DeletePlan, album_count: usize) -> ConfirmDelete {
    let primary = if album_count == 1 {
        "Delete 1 album?".to_string()
    } else {
        format!("Delete {} albums?", album_count)
    };
    let summary = format!(
        "{} track(s), {} on disk",
        plan.track_ids.len(),
        delete_file_count_label(plan),
    );
    let mut popup = ConfirmDelete::new("Confirm delete", primary).with_summary(summary);
    if !plan.track_ids.is_empty() {
        let suffix = if plan.deletable_file_count() > 0 {
            "; check the box to also delete files"
        } else {
            ""
        };
        popup = popup.with_warning(format!(
            "{} track(s) only belong to the selected album(s) and will be removed from the library{}",
            plan.track_ids.len(), suffix
        ));
    }
    if !plan.album_survivor_track_ids.is_empty() {
        popup = popup.with_detail(format!(
            "{} track(s) also in collection(s) will be kept",
            plan.album_survivor_track_ids.len()
        ));
    }
    for line in &plan.album_summary_lines {
        popup = popup.with_detail(line.clone());
    }
    if plan.additional_albums > 0 {
        popup = popup.with_detail(format!("…and {} more album(s)", plan.additional_albums));
    }
    if !plan.files_outside_managed.is_empty() {
        popup = popup.with_detail(format!(
            "{} file(s) outside the music directory will be left on disk",
            plan.files_outside_managed.len()
        ));
    }
    if plan.deletable_file_count() == 0 {
        popup = popup.without_checkbox();
    } else {
        popup = popup.with_checkbox_label(format!(
            "Also delete {} from disk",
            delete_file_count_label(plan)
        ));
    }
    popup
}

/// Compute a viewport offset that keeps `selected` inside the visible window
/// with a 1-row scrolloff on both sides (cursor is never on the very first or
/// very last visible row when there is content beyond it).
pub fn compute_scroll_offset(selected: usize, current: usize, visible_height: usize) -> usize {
    if visible_height < 3 {
        // Too cramped to honor scrolloff — fall back to plain clamping.
        if selected < current {
            return selected;
        }
        if selected >= current + visible_height {
            return (selected + 1).saturating_sub(visible_height);
        }
        return current;
    }
    if selected == 0 {
        return 0;
    }
    if selected <= current {
        // Cursor at top of viewport — pull offset up so 1 row stays visible above.
        return selected - 1;
    }
    if selected + 1 >= current + visible_height {
        // Cursor at (or past) bottom of viewport — push offset down so 1 row
        // stays visible below.
        return (selected + 2).saturating_sub(visible_height);
    }
    current
}

pub fn format_duration_ms(ms: i64) -> String {
    let total_secs = ms / 1000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{}h {:02}m", hours, mins)
    } else {
        format!("{}:{:02}", mins, secs)
    }
}
