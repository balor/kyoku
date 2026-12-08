//! Key-handling and async-kickoff logic for the import wizard.
//!
//! Owns the state transitions (`handle_key`, its sub-handlers, group
//! navigation) and fires off the background threads for scanning, MB
//! searching, MBID fetching, and importing. The receivers live in
//! `ImportView`; results are drained in `render::tick`.

use std::sync::{Arc, Mutex, mpsc};

use crossterm::event::{KeyCode, KeyEvent};
use rusqlite::Connection;

use crate::config::paths::expand_tilde;
use crate::core::{importer, tagger};
use crate::external::matching;
use crate::external::musicbrainz::MbClient;
use crate::tui::keybindings as keys;
use crate::tui::widgets::input::TextInput;
use crate::tui::widgets::pick_collection::{PickAction, PickCollectionPopup};

use super::worker::run_import_worker;
use super::{
    GroupAction, ImportGroup, ImportStep, ImportView, MbCandidate, MbMatchState, MbResult,
    ReleaseFetchResult, ScanMessage,
};

fn display_group_name(
    source_dir: &str,
    tracks: &[(crate::db::models::Track, Option<tagger::TagData>)],
) -> String {
    let mut albums: Vec<String> = tracks
        .iter()
        .filter_map(|(_, tag)| tag.as_ref()?.album.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    albums.sort();
    albums.dedup();

    match albums.len() {
        0 => source_dir.to_string(),
        1 => format!("{source_dir} — {}", albums[0]),
        n => format!("{source_dir} — mixed album tags ({n})"),
    }
}

fn default_collection_name(group: &ImportGroup) -> String {
    group
        .tracks
        .first()
        .and_then(|(track, _)| {
            track
                .source_dir
                .as_deref()
                .or_else(|| track.file_path.parent())
        })
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            group
                .name
                .split(" — mixed album tags")
                .next()
                .unwrap_or(&group.name)
                .to_string()
        })
}

fn common_tag_release_mbid(
    tracks: &[(crate::db::models::Track, Option<tagger::TagData>)],
) -> Option<String> {
    let mut ids = tracks.iter().map(|(_, td)| {
        td.as_ref()
            .and_then(|td| td.mb_release_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    });
    let first = ids.next().flatten()?.to_string();
    ids.all(|id| id == Some(first.as_str())).then_some(first)
}

fn compare_mb_candidates(a: &MbCandidate, b: &MbCandidate) -> std::cmp::Ordering {
    let same_release_group = a.release.release_group_id.is_some()
        && a.release.release_group_id == b.release.release_group_id;
    if same_release_group && a.release.is_pseudo_release() != b.release.is_pseudo_release() {
        return a
            .release
            .is_pseudo_release()
            .cmp(&b.release.is_pseudo_release());
    }

    b.score
        .total
        .partial_cmp(&a.score.total)
        .unwrap_or(std::cmp::Ordering::Equal)
        .then_with(|| {
            a.release
                .is_pseudo_release()
                .cmp(&b.release.is_pseudo_release())
        })
}

fn promote_tagged_candidate(candidates: &mut Vec<MbCandidate>, tagged_mbid: Option<&str>) {
    let Some(tagged_mbid) = tagged_mbid else {
        return;
    };
    if let Some(pos) = candidates
        .iter()
        .position(|c| c.release.id == tagged_mbid && !c.release.is_pseudo_release())
    {
        let tagged = candidates.remove(pos);
        candidates.insert(0, tagged);
    }
}

fn prune_weak_candidates_after_obvious_leader(candidates: &mut Vec<MbCandidate>) {
    let Some(leader) = candidates.first() else {
        return;
    };
    if leader.score.total < 0.85 {
        return;
    }

    let leader_id = leader.release.id.clone();
    let leader_group = leader.release.release_group_id.clone();
    candidates.retain(|candidate| {
        let same_group = leader_group
            .as_deref()
            .is_some_and(|rg| candidate.release.release_group_id.as_deref() == Some(rg));
        candidate.release.id == leader_id || candidate.score.total >= 0.70 || same_group
    });
}

/// Everything the MB search + scoring paths need from local metadata.
/// Tag values win everywhere; folder-name hints fill the gaps left by
/// untagged files (`1968 Procol Harum - Shine On Brightly`,
/// `A Day at the Races (1976) [FLAC]`, …).
struct LocalMatchContext {
    artist: String,
    album: String,
    year: Option<i32>,
    track_count: u32,
    titles: Vec<String>,
    total_ms: u64,
}

fn local_match_context(group: &ImportGroup) -> LocalMatchContext {
    let first_tag = group.tracks.first().and_then(|(_, td)| td.as_ref());
    let hints = group_folder_hints(group);
    let artist = first_tag
        .and_then(|td| td.album_artist.as_deref().or(td.artist.as_deref()))
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or(hints.artist)
        .unwrap_or_default();
    let album = first_tag
        .and_then(|td| td.album.as_deref())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or(hints.title)
        // Last resort. Rarely useful as a search term, but gives the
        // pseudo-release/fallback machinery something to chew on.
        .unwrap_or_else(|| group.name.clone());
    let year = first_tag
        .and_then(|td| td.year.map(|y| y as i32))
        .or(hints.year);
    let track_count = group.tracks.len() as u32;
    let titles: Vec<String> = group.tracks.iter().map(|(t, _)| t.title.clone()).collect();
    let total_ms: u64 = group
        .tracks
        .iter()
        .map(|(t, _)| t.duration_ms.unwrap_or(0))
        .sum();
    LocalMatchContext {
        artist,
        album,
        year,
        track_count,
        titles,
        total_ms,
    }
}

/// Folder-name hints from the group's source directory basename. All
/// tracks in a group share the directory by construction, so looking at
/// the first is enough.
fn group_folder_hints(group: &ImportGroup) -> importer::FolderHints {
    group
        .tracks
        .first()
        .and_then(|(t, _)| t.source_dir.as_deref().or_else(|| t.file_path.parent()))
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .map(importer::parse_folder_hints)
        .unwrap_or_default()
}

impl ImportView {
    pub fn handle_key(&mut self, key: KeyEvent, conn: &Connection) {
        match self.step {
            ImportStep::SelectSource => {
                self.handle_select_source_key(key, conn);
            }
            ImportStep::Scanning => {
                // Can't interact during scan
            }
            ImportStep::Review => {
                self.handle_review_key(key, conn);
            }
            ImportStep::ResolveDuplicates => {
                self.handle_resolve_dup_key(key);
            }
            ImportStep::Importing => {
                // Can't interact during import
            }
            ImportStep::Complete => {
                // Esc/Enter handled by app
            }
        }
    }

    fn handle_select_source_key(&mut self, key: KeyEvent, conn: &Connection) {
        // Tab toggles focus between "scan inbox dirs" and "enter custom path".
        if key.code == KeyCode::Tab {
            self.use_custom_path = !self.use_custom_path;
            self.custom_path.focused = self.use_custom_path;
            self.custom_path_error = None;
            return;
        }

        if self.use_custom_path {
            if keys::is_back(&key) {
                if !self.custom_path.value.is_empty() {
                    self.custom_path.clear();
                    self.custom_path_error = None;
                    return;
                }
                self.use_custom_path = false;
                self.custom_path.focused = false;
                return;
            }

            if keys::is_confirm(&key) {
                let raw = self.custom_path.value.trim();
                if raw.is_empty() {
                    self.custom_path_error = Some("Enter a directory path".to_string());
                    return;
                }
                let expanded = expand_tilde(raw);
                if !expanded.exists() {
                    self.custom_path_error =
                        Some(format!("Path does not exist: {}", expanded.display()));
                    return;
                }
                if !expanded.is_dir() {
                    self.custom_path_error =
                        Some(format!("Not a directory: {}", expanded.display()));
                    return;
                }
                self.custom_path_error = None;
                self.source_paths = vec![expanded];
                self.start_scan(conn);
                return;
            }

            if self.custom_path.handle_key(key) {
                self.custom_path_error = None;
            }
            return;
        }

        if keys::is_confirm(&key) && !self.source_paths.is_empty() {
            self.start_scan(conn);
        }
    }

    fn handle_review_key(&mut self, key: KeyEvent, conn: &Connection) {
        // Transient notices live until the user reacts to them.
        self.notice = None;

        // Per-group collection picker captures all keys
        if let Some(picker) = &mut self.collection_picker {
            match picker.handle_key(key) {
                PickAction::None => return,
                PickAction::Cancel => {
                    self.collection_picker = None;
                    return;
                }
                PickAction::Picked(name) => {
                    if let Some(group) = self.groups.get_mut(self.current_group) {
                        group.target_collection = name.trim().to_string();
                        // Assigning a collection to a Skip group is
                        // contradictory — flip back to an import action.
                        // Prefer AcceptMb if a candidate is already
                        // selected, else fall back to AcceptAsIs.
                        if group.action == GroupAction::Skip {
                            group.action = if group.selected_candidate.is_some() {
                                GroupAction::AcceptMb
                            } else {
                                GroupAction::AcceptAsIs
                            };
                            group.user_decided = true;
                        }
                    }
                    self.collection_picker = None;
                    return;
                }
            }
        }

        // Manual MBID input captures all keys
        if let Some(input) = &mut self.mbid_input {
            if keys::is_back(&key) {
                self.mbid_input = None;
                return;
            }
            if keys::is_confirm(&key) {
                let raw = input.value.trim().to_string();
                // Accept a full URL or just the UUID
                let mbid = raw.rsplit('/').next().unwrap_or(&raw).trim().to_string();
                if !mbid.is_empty() {
                    self.fetch_mbid(mbid);
                }
                self.mbid_input = None;
                return;
            }
            input.handle_key(key);
            return;
        }

        if self.groups.is_empty() {
            return;
        }

        // In summary state: Enter confirms (or closes if nothing to import),
        // p goes back to the last group to change a decision.
        if self.is_in_summary() {
            match key.code {
                KeyCode::Char('p') => {
                    // Actions may change after going back — the cached
                    // conflict preview is no longer trustworthy.
                    self.conflicts.clear();
                    self.decisions.clear();
                    self.conflict_cursor = 0;
                    self.prev_group();
                }
                KeyCode::Enter => {
                    self.ensure_summary_mb_fetches();
                    if self.pending_full_mb_fetch_count() > 0 {
                        return;
                    }
                    if self.groups.iter().all(|g| g.action == GroupAction::Skip) {
                        // Nothing to import — emit an empty completion so the
                        // app can close the wizard on the next Enter.
                        self.result_summary =
                            Some("Nothing imported (all groups skipped)".to_string());
                        self.step = ImportStep::Complete;
                    } else if !self.conflicts.is_empty() {
                        // Detection already ran when we entered the summary
                        // — just jump to the resolver.
                        self.step = ImportStep::ResolveDuplicates;
                    } else {
                        self.start_import();
                    }
                }
                _ => {}
            }
            return;
        }

        match key.code {
            KeyCode::Char('A') => {
                if let Some(group) = self.groups.get_mut(self.current_group) {
                    group.action = GroupAction::AcceptAsIs;
                    group.selected_candidate = None;
                    group.user_decided = true;
                }
                self.next_group();
            }
            KeyCode::Enter => {
                // Enter just advances to the next group, keeping whatever
                // action is already set (AcceptMb if user picked a numbered
                // candidate, AcceptAsIs by default, etc.)
                self.next_group();
            }
            KeyCode::Char('S') => {
                if let Some(group) = self.groups.get_mut(self.current_group) {
                    group.action = GroupAction::Skip;
                    group.selected_candidate = None;
                    group.user_decided = true;
                }
                self.next_group();
            }
            KeyCode::Char('L') => {
                if let Some(group) = self.groups.get_mut(self.current_group) {
                    group.action = GroupAction::Loose;
                    group.selected_candidate = None;
                    group.user_decided = true;
                }
                self.next_group();
            }
            // Number keys 1-9 select an MB candidate
            KeyCode::Char(c @ '1'..='9') => {
                let idx = (c as u8 - b'1') as usize;
                if let Some(group) = self.groups.get_mut(self.current_group)
                    && idx < group.mb_candidates.len()
                {
                    group.selected_candidate = Some(idx);
                    group.action = GroupAction::AcceptMb;
                    group.user_decided = true;
                }
                self.ensure_full_release_for_group(self.current_group);
            }
            // 0 deselects MB candidate (back to as-is)
            KeyCode::Char('0') => {
                if let Some(group) = self.groups.get_mut(self.current_group) {
                    group.selected_candidate = None;
                    group.action = GroupAction::AcceptAsIs;
                    group.user_decided = true;
                }
            }
            // Up/down arrows cycle through MB candidates
            KeyCode::Up => {
                if let Some(group) = self.groups.get_mut(self.current_group)
                    && !group.mb_candidates.is_empty()
                {
                    let current = group.selected_candidate.unwrap_or(0);
                    if current > 0 {
                        group.selected_candidate = Some(current - 1);
                        group.action = GroupAction::AcceptMb;
                        group.user_decided = true;
                    }
                }
                self.ensure_full_release_for_group(self.current_group);
            }
            KeyCode::Down => {
                if let Some(group) = self.groups.get_mut(self.current_group)
                    && !group.mb_candidates.is_empty()
                {
                    let current = group.selected_candidate.unwrap_or(0);
                    let max = group.mb_candidates.len() - 1;
                    if current < max {
                        group.selected_candidate = Some(current + 1);
                        group.action = GroupAction::AcceptMb;
                        group.user_decided = true;
                    }
                }
                self.ensure_full_release_for_group(self.current_group);
            }
            KeyCode::Char('c') => {
                // Open per-group collection picker
                if let Some(group) = self.groups.get(self.current_group) {
                    let current = group.target_collection.clone();
                    // Default name = the actual source folder name, not the
                    // display label (which may include annotations such as
                    // "mixed album tags").
                    let default_name = default_collection_name(group);
                    self.collection_picker = Some(PickCollectionPopup::open(
                        format!("Add to collection — {}", default_name),
                        default_name,
                        &current,
                        conn,
                    ));
                }
            }
            KeyCode::Char('m') => {
                // Open manual MBID input
                let mut input =
                    TextInput::new("Paste release MBID or URL...").with_label(" MBID: ");
                input.focused = true;
                self.mbid_input = Some(input);
            }
            // 'o' reveals the current group's source directory in the
            // system file manager (same key as Album/Collection detail).
            KeyCode::Char('o') => self.open_current_group_location(),
            KeyCode::Char('n') => self.next_group(),
            KeyCode::Char('p') => self.prev_group(),
            KeyCode::Char('r') => self.retry_mb_for_current_group(),
            // Bail out of a long review: mark every remaining group as
            // Skip and jump to the summary. Decisions already made on
            // earlier groups are preserved. From the summary the user
            // can `p` back if they change their mind.
            KeyCode::Char('F') => {
                for idx in self.current_group..self.groups.len() {
                    if let Some(g) = self.groups.get_mut(idx) {
                        g.action = GroupAction::Skip;
                        g.selected_candidate = None;
                        g.user_decided = true;
                    }
                }
                self.current_group = self.groups.len();
            }
            _ => {}
        }

        // If that action bumped us into the summary view for the first
        // time, run duplicate detection now so the summary can advertise
        // the count. Cached in `self.conflicts`; cleared when the user
        // hits `p` to go back.
        if self.is_in_summary() {
            self.ensure_summary_mb_fetches();
            if self.pending_full_mb_fetch_count() > 0 {
                self.conflicts.clear();
                self.decisions.clear();
                self.conflict_cursor = 0;
            } else if self.conflicts.is_empty() {
                self.refresh_conflict_preview(conn);
            }
        }
    }

    /// Re-run duplicate detection against the current set of groups +
    /// actions. Populates `conflicts` / `decisions` for the summary
    /// line and the resolver step. Called when entering the summary.
    pub(super) fn refresh_conflict_preview(&mut self, conn: &Connection) {
        match super::dup_detect::detect(conn, &self.music_dir, &self.groups) {
            Ok(conflicts) => {
                self.decisions = conflicts.iter().map(default_decision_for).collect();
                self.conflicts = conflicts;
                self.conflict_cursor = 0;
            }
            Err(e) => {
                tracing::warn!("duplicate detection failed: {}", e);
                self.conflicts.clear();
                self.decisions.clear();
                self.conflict_cursor = 0;
            }
        }
    }

    /// User-initiated retry of the MB search for the current group. Only
    /// does anything when the group is currently in the `Failed` state —
    /// resets it to `NotStarted` and re-kicks the search.
    fn retry_mb_for_current_group(&mut self) {
        let idx = self.current_group;
        let should_retry = matches!(
            self.groups.get(idx).map(|g| &g.mb_state),
            Some(MbMatchState::Failed(_))
        );
        if !should_retry {
            return;
        }
        if let Some(group) = self.groups.get_mut(idx) {
            group.mb_state = MbMatchState::NotStarted;
            group.mb_candidates.clear();
        }
        self.search_mb_for_group(idx);
    }

    /// Reveal the current group's source directory in the system file
    /// manager ('o' — same binding as the album/collection detail views).
    /// Uses the detail view's cross-platform opener; failures surface as a
    /// one-line notice in the review header (e.g. headless SSH session).
    fn open_current_group_location(&mut self) {
        let Some(group) = self.groups.get(self.current_group) else {
            return;
        };
        let dir = group
            .tracks
            .first()
            .and_then(|(t, _)| t.source_dir.as_deref().or_else(|| t.file_path.parent()));
        let msg = match dir {
            Some(d) if d.exists() => {
                if crate::tui::views::detail::open_directory(d) {
                    None
                } else {
                    Some(format!(
                        "Could not open file manager — path: {}",
                        d.display()
                    ))
                }
            }
            Some(d) => Some(format!("Directory not found: {}", d.display())),
            None => Some("No folder for this group".to_string()),
        };
        self.notice = msg;
    }

    /// Fetch a release by MBID on a background thread.
    fn fetch_mbid(&mut self, mbid: String) {
        let idx = self.current_group;

        // Get local data for scoring
        let Some(group) = self.groups.get(idx) else {
            return;
        };
        let ctx = local_match_context(group);
        let (artist, album, year, track_count, titles, total_ms) = (
            ctx.artist,
            ctx.album,
            ctx.year,
            ctx.track_count,
            ctx.titles,
            ctx.total_ms,
        );

        let (tx, rx) = mpsc::channel();
        self.mbid_fetch_rx = Some(rx);

        self.ensure_mb_infra();
        let client = self.mb_client.as_ref().unwrap().clone();

        std::thread::spawn(move || {
            // Recover a poisoned lock: a panic in one MB thread must not
            // cascade into panics in every later search thread. The client
            // holds no state worth protecting beyond the throttle timestamp.
            let mut client = client
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match client.fetch_release(&mbid) {
                Ok(release) => {
                    let score = matching::score_release(
                        &artist,
                        &album,
                        year,
                        track_count,
                        &titles,
                        total_ms,
                        &release,
                    );
                    let _ = tx.send(MbResult {
                        group_idx: idx,
                        candidates: vec![MbCandidate { release, score }],
                        error: None,
                    });
                }
                Err(e) => {
                    tracing::warn!("MB fetch_release({}) failed: {}", mbid, e);
                    let _ = tx.send(MbResult {
                        group_idx: idx,
                        candidates: Vec::new(),
                        error: Some(short_mb_error(&e.to_string())),
                    });
                }
            }
        });
    }

    /// Advance cursor by one group. When called on the last group, advances
    /// *past* the end into the review-summary state (current_group == len()).
    fn next_group(&mut self) {
        if self.current_group < self.groups.len() {
            if let Some(group) = self.groups.get_mut(self.current_group) {
                group.user_decided = true;
            }
            self.current_group += 1;
            self.ensure_mb_searches_around_cursor();
        }
    }

    fn prev_group(&mut self) {
        if self.current_group > 0 {
            self.current_group -= 1;
            self.ensure_mb_searches_around_cursor();
        }
    }

    /// Kick off MB searches for the current group and the next three. Each
    /// call is idempotent — `search_mb_for_group` short-circuits groups
    /// that are already `Searching`/`Done`/`Failed`, so navigating back
    /// and forth doesn't duplicate work. Throttle still serializes requests,
    /// so wall-clock is unchanged; this just queues enough work that the user
    /// can navigate several groups forward before hitting a throbber.
    fn ensure_mb_searches_around_cursor(&mut self) {
        let cur = self.current_group;
        for offset in 0..=3 {
            self.search_mb_for_group(cur + offset);
        }
    }

    pub(super) fn is_in_summary(&self) -> bool {
        !self.groups.is_empty() && self.current_group >= self.groups.len()
    }

    pub(super) fn pending_full_mb_fetch_count(&self) -> usize {
        self.groups
            .iter()
            .filter(|g| g.action == GroupAction::AcceptMb && g.full_release_fetching)
            .count()
    }

    fn ensure_summary_mb_fetches(&mut self) {
        let indices: Vec<usize> = self
            .groups
            .iter()
            .enumerate()
            .filter_map(|(idx, group)| {
                if group.action != GroupAction::AcceptMb || group.full_release_fetching {
                    return None;
                }
                let cand_idx = group.selected_candidate?;
                let cand = group.mb_candidates.get(cand_idx)?;
                cand.release.tracks.is_empty().then_some(idx)
            })
            .collect();

        for idx in indices {
            self.ensure_full_release_for_group(idx);
        }
    }

    fn start_scan(&mut self, _conn: &Connection) {
        self.step = ImportStep::Scanning;
        self.scan_progress = (0, 0);

        let (tx, rx) = mpsc::channel();
        self.scan_rx = Some(rx);

        let db_path = self.db_path.clone();
        let music_dir = self.music_dir.clone();
        let source_paths = self.source_paths.clone();

        std::thread::spawn(move || {
            let _ = tx.send(ScanMessage::Progress(0, 0));
            let conn = match crate::db::open_database(&db_path, &music_dir) {
                Ok(conn) => conn,
                Err(e) => {
                    let _ = tx.send(ScanMessage::Failed(format!("DB open failed: {e}")));
                    return;
                }
            };
            let scan = match importer::scan_inbox_with_report(&conn, &music_dir, &source_paths) {
                Ok(scan) => scan,
                Err(e) => {
                    let _ = tx.send(ScanMessage::Failed(e.to_string()));
                    return;
                }
            };
            let skipped_non_utf8 = scan.skipped_non_utf8;
            let all_files = scan.files;
            let total = all_files.len();
            let mut groups: std::collections::HashMap<
                String,
                Vec<(crate::db::models::Track, Option<tagger::TagData>)>,
            > = std::collections::HashMap::new();
            let mut group_order: Vec<String> = Vec::new();

            for (i, file_path) in all_files.iter().enumerate() {
                let _ = tx.send(ScanMessage::Progress(i + 1, total));

                let abs_path =
                    std::fs::canonicalize(file_path).unwrap_or_else(|_| file_path.clone());

                if let Ok((mut track, tag_data)) = tagger::read_track_with_tags(&abs_path) {
                    track.file_path = abs_path;

                    // Group by source directory. Mixed-album directories stay
                    // a single group by design; the worker only creates an
                    // album when the group's tags are coherent, otherwise the
                    // tracks import loose and can be assigned to a collection
                    // together.
                    let group_key = importer::album_group_key(&track, i, false);

                    if !groups.contains_key(&group_key) {
                        group_order.push(group_key.clone());
                    }
                    groups
                        .entry(group_key)
                        .or_default()
                        .push((track, Some(tag_data)));
                }
            }

            let import_groups: Vec<ImportGroup> = group_order
                .into_iter()
                .filter_map(|name| {
                    groups.remove(&name).map(|tracks| ImportGroup {
                        name: display_group_name(&name, &tracks),
                        tracks,
                        action: GroupAction::AcceptAsIs,
                        mb_candidates: Vec::new(),
                        selected_candidate: None,
                        mb_state: MbMatchState::NotStarted,
                        target_collection: String::new(),
                        full_release_fetching: false,
                        user_decided: false,
                    })
                })
                .collect();

            let _ = tx.send(ScanMessage::Complete {
                groups: import_groups,
                skipped_non_utf8,
            });
        });
    }

    /// Kick off an MB search for the given group index on a background thread.
    /// Does nothing if the group is already searched, searching, or failed —
    /// state stays the same on repeated calls, which makes prefetching safe.
    pub(super) fn search_mb_for_group(&mut self, idx: usize) {
        let group = match self.groups.get_mut(idx) {
            Some(g) if g.mb_state == MbMatchState::NotStarted => g,
            _ => return,
        };
        group.mb_state = MbMatchState::Searching;

        let ctx = local_match_context(group);
        let tag_release_mbid = common_tag_release_mbid(&group.tracks);
        let limit = self.match_candidates;
        let artist = ctx.artist;
        let album = ctx.album;
        let year = ctx.year;
        let track_count = ctx.track_count;
        let titles = ctx.titles;
        let total_ms = ctx.total_ms;

        self.ensure_mb_infra();
        // Clones for the worker thread.
        let tx = self.mb_tx.as_ref().unwrap().clone();
        let client = self.mb_client.as_ref().unwrap().clone();

        std::thread::spawn(move || {
            if artist.is_empty() && album.is_empty() && tag_release_mbid.is_none() {
                let _ = tx.send(MbResult {
                    group_idx: idx,
                    candidates: Vec::new(),
                    error: None,
                });
                return;
            }

            // All MB I/O for this thread happens under the shared lock so
            // the client's throttler serializes requests across prefetches.
            // Poison recovery: see fetch-by-MBID thread above.
            let mut client = client
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);

            // If every track already carries the same MB release ID, trust it
            // as the anchor and only show alternate editions from that release
            // group. A normal fuzzy MB search for a precise title can still
            // return token-overlap garbage ("Jordan" + "Home"), which is not
            // useful once we know the exact release group.
            if let Some(mbid) = tag_release_mbid.as_deref() {
                match client.fetch_release(mbid) {
                    Ok(release) => {
                        let tagged_id = release.id.clone();
                        let score = matching::score_release(
                            &artist,
                            &album,
                            year,
                            track_count,
                            &titles,
                            total_ms,
                            &release,
                        );
                        let mut candidates = vec![MbCandidate { release, score }];

                        match client.fetch_release_group_alternates(&candidates[0].release, limit) {
                            Ok(alternates) => {
                                for alt in alternates {
                                    if alt.id == tagged_id {
                                        continue;
                                    }
                                    let score = matching::score_release(
                                        &artist,
                                        &album,
                                        year,
                                        track_count,
                                        &titles,
                                        total_ms,
                                        &alt,
                                    );
                                    candidates.push(MbCandidate {
                                        release: alt,
                                        score,
                                    });
                                }
                            }
                            Err(e) => tracing::debug!(
                                "MB release-group alternates for tagged MBID {} failed: {}",
                                mbid,
                                e
                            ),
                        }

                        candidates.sort_by(compare_mb_candidates);
                        promote_tagged_candidate(&mut candidates, Some(tagged_id.as_str()));
                        prune_weak_candidates_after_obvious_leader(&mut candidates);
                        candidates.truncate(limit as usize);
                        let _ = tx.send(MbResult {
                            group_idx: idx,
                            candidates,
                            error: None,
                        });
                        return;
                    }
                    Err(e) => {
                        tracing::warn!(
                            "MB fetch_release from embedded tag MBID {} failed: {}",
                            mbid,
                            e
                        );
                    }
                }
            }

            let mut search_error: Option<String> = None;
            let mut candidates: Vec<MbCandidate> = if artist.is_empty() && album.is_empty() {
                Vec::new()
            } else {
                match client.search_releases(&artist, &album, track_count, limit) {
                    Ok(releases) => releases
                        .into_iter()
                        .map(|r| {
                            let score = matching::score_release(
                                &artist,
                                &album,
                                year,
                                track_count,
                                &titles,
                                total_ms,
                                &r,
                            );
                            MbCandidate { release: r, score }
                        })
                        .collect(),
                    Err(e) => {
                        tracing::warn!(
                            "MB search_releases(artist={:?}, album={:?}) failed: {}",
                            artist,
                            album,
                            e
                        );
                        search_error = Some(short_mb_error(&e.to_string()));
                        Vec::new()
                    }
                }
            };

            // Initial sort by coarse score. Pseudo-releases are useful as
            // translated/transliterated hints, but proper releases from the
            // same release group should be shown first.
            candidates.sort_by(compare_mb_candidates);
            prune_weak_candidates_after_obvious_leader(&mut candidates);
            candidates.truncate(limit as usize);

            // Enrich years for finalists only. Search-response date coverage
            // is spotty, and at 100-wide pools paying a throttled release
            // group lookup for every date-less entry would clog the shared
            // client (and starve the prefetch of the next groups) for rows
            // the user never sees. Rescore after filling — an enriched year
            // can reorder what the coarse pass got wrong.
            if candidates
                .iter()
                .any(|c| c.release.year.is_none() && c.release.release_group_id.is_some())
            {
                let mut refs: Vec<&mut crate::external::musicbrainz::MbRelease> =
                    candidates.iter_mut().map(|c| &mut c.release).collect();
                client.enrich_missing_years(&mut refs);
                for candidate in candidates.iter_mut() {
                    candidate.score = matching::score_release(
                        &artist,
                        &album,
                        year,
                        track_count,
                        &titles,
                        total_ms,
                        &candidate.release,
                    );
                }
                candidates.sort_by(compare_mb_candidates);
                prune_weak_candidates_after_obvious_leader(&mut candidates);
            }

            // Tiebreaker: when top candidates are within 10% of the leader,
            // fetch the full release for each tied candidate so we can compare
            // track titles and durations. The search API doesn't return tracks,
            // so this is the only way to differentiate releases by translated
            // titles, alternate editions, etc.
            //
            // Skip this expensive refine when the leader is an obvious winner:
            // either high absolute score (>= 0.85 matches the auto-accept
            // threshold) or a large gap to #2. Saves ~1.1s per refetch.
            let leader_score = candidates.first().map(|c| c.score.total).unwrap_or(0.0);
            let runner_up = candidates.get(1).map(|c| c.score.total).unwrap_or(0.0);
            let leader_is_obvious = leader_score >= 0.85 || (leader_score - runner_up) >= 0.15;

            if !leader_is_obvious {
                let tied_count = candidates
                    .iter()
                    .take_while(|c| (leader_score - c.score.total).abs() < 0.10)
                    .count()
                    .min(3); // never refetch more than top 3

                if tied_count > 1 {
                    for candidate in candidates.iter_mut().take(tied_count) {
                        let mbid = candidate.release.id.clone();
                        match client.fetch_release(&mbid) {
                            Ok(mut full) => {
                                // Preserve the search-result API score before rescoring:
                                // full release fetch returns api_score = 100 because it is
                                // not a search hit, and using that flat score biases ties.
                                let preserved_api = candidate.release.api_score;
                                full.api_score = preserved_api;
                                let new_score = matching::score_release(
                                    &artist,
                                    &album,
                                    year,
                                    track_count,
                                    &titles,
                                    total_ms,
                                    &full,
                                );
                                *candidate = MbCandidate {
                                    release: full,
                                    score: new_score,
                                };
                            }
                            Err(e) => {
                                tracing::warn!("tied-leader refine fetch {} failed: {}", mbid, e)
                            }
                        }
                    }
                    // Re-sort after refetching
                    candidates.sort_by(compare_mb_candidates);
                    prune_weak_candidates_after_obvious_leader(&mut candidates);
                }
            }

            let error = if candidates.is_empty() {
                search_error
            } else {
                None
            };
            let _ = tx.send(MbResult {
                group_idx: idx,
                candidates,
                error,
            });
        });
    }

    /// Lazily create the MB channel and shared client on first use.
    fn ensure_mb_infra(&mut self) {
        if self.mb_rx.is_none() {
            let (tx, rx) = mpsc::channel();
            self.mb_tx = Some(tx);
            self.mb_rx = Some(rx);
        }
        if self.mb_client.is_none() {
            self.mb_client = Some(Arc::new(Mutex::new(MbClient::new(
                self.rate_limit_ms,
                self.name_script,
            ))));
        }
    }

    /// Lazily create the release-fetch channel on first use.
    fn ensure_release_fetch_channel(&mut self) {
        if self.release_fetch_rx.is_none() {
            let (tx, rx) = mpsc::channel();
            self.release_fetch_tx = Some(tx);
            self.release_fetch_rx = Some(rx);
        }
    }

    /// If the group at `idx` is AcceptMb with a selected candidate whose
    /// `release.tracks` is empty (search results don't include tracks),
    /// spin up a background `fetch_release` so duplicate detection has
    /// the recording MBIDs to key on. Idempotent: short-circuits if the
    /// tracks are already populated or a fetch is already in flight.
    pub(super) fn ensure_full_release_for_group(&mut self, idx: usize) {
        let mbid = {
            let Some(group) = self.groups.get(idx) else {
                return;
            };
            if group.action != GroupAction::AcceptMb {
                return;
            }
            if group.full_release_fetching {
                return;
            }
            let Some(cand_idx) = group.selected_candidate else {
                return;
            };
            let Some(cand) = group.mb_candidates.get(cand_idx) else {
                return;
            };
            if !cand.release.tracks.is_empty() {
                return;
            }
            cand.release.id.clone()
        };
        if mbid.is_empty() {
            return;
        }

        self.ensure_mb_infra();
        self.ensure_release_fetch_channel();

        // Mark in-flight so repeated calls don't pile up parallel fetches
        // for the same group. Cleared in the release_fetch_rx drain.
        if let Some(group) = self.groups.get_mut(idx) {
            group.full_release_fetching = true;
        }

        let client = self.mb_client.as_ref().unwrap().clone();
        let tx = self.release_fetch_tx.as_ref().unwrap().clone();
        let mbid_for_thread = mbid.clone();

        std::thread::spawn(move || {
            let release = {
                // Poison recovery: see fetch-by-MBID thread above.
                let mut client = client
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match client.fetch_release(&mbid_for_thread) {
                    Ok(r) => Some(r),
                    Err(e) => {
                        tracing::warn!(
                            "MB fetch_release({}) for dup-detection failed: {}",
                            mbid_for_thread,
                            e
                        );
                        None
                    }
                }
            };
            let _ = tx.send(ReleaseFetchResult {
                group_idx: idx,
                release_mbid: mbid_for_thread,
                release,
            });
        });
    }

    /// Keyboard for the `ResolveDuplicates` step: 1/2 pick a side,
    /// n/p navigate, Enter commit and proceed to import.
    fn handle_resolve_dup_key(&mut self, key: KeyEvent) {
        use super::dup_detect::ConflictDecision as D;
        if self.conflicts.is_empty() {
            // Shouldn't happen, but guard against accidentally stranding
            // the user on an empty picker.
            self.start_import();
            return;
        }
        match key.code {
            KeyCode::Char('1') => {
                if let Some(d) = self.decisions.get_mut(self.conflict_cursor) {
                    *d = D::KeepOther;
                }
                self.advance_conflict_cursor();
            }
            KeyCode::Char('2') => {
                if let Some(d) = self.decisions.get_mut(self.conflict_cursor) {
                    *d = D::KeepNew;
                }
                self.advance_conflict_cursor();
            }
            KeyCode::Char('n') => self.advance_conflict_cursor(),
            KeyCode::Char('p') => {
                if self.conflict_cursor > 0 {
                    self.conflict_cursor -= 1;
                }
            }
            KeyCode::Enter => {
                // All conflicts have a decision already (defaulted on
                // entry, then possibly edited). Fire the import.
                self.start_import();
            }
            _ => {}
        }
    }

    fn advance_conflict_cursor(&mut self) {
        if self.conflict_cursor + 1 < self.conflicts.len() {
            self.conflict_cursor += 1;
        }
    }

    fn start_import(&mut self) {
        self.step = ImportStep::Importing;

        // Materialise the decisions into per-track plans *before* we
        // filter groups, so the (group_idx, track_idx) coordinates in
        // `BatchTrackRef` still align. Then filter Skip groups (plans
        // stay aligned because we map groups+plans in lockstep).
        let plans =
            super::dup_detect::plan_from_decisions(&self.groups, &self.conflicts, &self.decisions);

        let (groups_to_import, plans_to_import): (Vec<ImportGroup>, Vec<Vec<_>>) = self
            .groups
            .iter()
            .zip(plans)
            .filter(|(g, _)| g.action != GroupAction::Skip)
            .map(|(g, p)| (g.clone(), p))
            .unzip();

        // Count tracks in groups the user marked Skip — we want to show
        // those in the summary so the user sees what they decided to drop.
        let user_skipped: u32 = self
            .groups
            .iter()
            .filter(|g| g.action == GroupAction::Skip)
            .map(|g| g.tracks.len() as u32)
            .sum();

        // Denominator must match what the worker uses — it excludes tracks
        // the duplicate resolver has already marked as skip. Without this
        // subtraction, the UI briefly shows the pre-skip total until the
        // worker's first Progress message lands.
        let planned_skip: usize = plans_to_import
            .iter()
            .map(|gp| gp.iter().filter(|p| p.skip).count())
            .sum();
        let total_tracks: usize = groups_to_import
            .iter()
            .map(|g| g.tracks.len())
            .sum::<usize>()
            .saturating_sub(planned_skip);
        self.import_progress = (0, total_tracks);

        self.ensure_mb_infra();
        let mb_client = Arc::clone(
            self.mb_client
                .as_ref()
                .expect("ensure_mb_infra sets mb_client"),
        );
        let write_tags = self.write_tags;
        let db_path = self.db_path.clone();
        let music_dir = self.music_dir.clone();
        let (tx, rx) = mpsc::channel();
        self.import_rx = Some(rx);

        std::thread::spawn(move || {
            run_import_worker(super::worker::ImportWorkerArgs {
                groups_to_import,
                plans: plans_to_import,
                user_skipped,
                mb_client,
                write_tags,
                db_path,
                music_dir,
                tx,
            });
        });
    }
}

/// Pick the conservative default for a freshly-detected conflict. Library
/// conflicts default to "keep what's already there" (no destructive op);
/// intra-batch conflicts default to "keep the first" (the later one is
/// dropped). User can override with 1/2/S before confirming.
fn default_decision_for(
    conflict: &super::dup_detect::Conflict,
) -> super::dup_detect::ConflictDecision {
    use super::dup_detect::{ConflictDecision, DupOther};
    match conflict.other {
        DupOther::Library(_) => ConflictDecision::KeepOther,
        DupOther::Batch(_) => ConflictDecision::KeepOther,
    }
}

/// Squash a full error chain down to a short one-liner for the wizard UI.
/// Keeps the first line and trims to ~80 chars so it fits the status row.
fn short_mb_error(msg: &str) -> String {
    let first = msg.lines().next().unwrap_or(msg).trim();
    if first.chars().count() > 80 {
        let truncated: String = first.chars().take(77).collect();
        format!("{}…", truncated)
    } else {
        first.to_string()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::db::models::{AudioFormat, TagStatus, Track};

    use super::*;

    #[test]
    fn collection_default_uses_source_folder_not_display_annotation() {
        let source_dir = PathBuf::from("/inbox/Headphone Test 3");
        let group = ImportGroup {
            name: "/inbox/Headphone Test 3 — mixed album tags (7)".to_string(),
            tracks: vec![(test_track(source_dir.join("a.mp3"), Some(source_dir)), None)],
            action: GroupAction::AcceptAsIs,
            mb_candidates: Vec::new(),
            selected_candidate: None,
            mb_state: MbMatchState::NotStarted,
            target_collection: String::new(),
            full_release_fetching: false,
            user_decided: false,
        };

        assert_eq!(default_collection_name(&group), "Headphone Test 3");
    }

    #[test]
    fn collection_default_fallback_strips_mixed_album_display_suffix() {
        let group = ImportGroup {
            name: "Headphone Test 3 — mixed album tags (7)".to_string(),
            tracks: Vec::new(),
            action: GroupAction::AcceptAsIs,
            mb_candidates: Vec::new(),
            selected_candidate: None,
            mb_state: MbMatchState::NotStarted,
            target_collection: String::new(),
            full_release_fetching: false,
            user_decided: false,
        };

        assert_eq!(default_collection_name(&group), "Headphone Test 3");
    }

    fn test_track(path: PathBuf, source_dir: Option<PathBuf>) -> Track {
        Track {
            id: None,
            album_id: None,
            title: "A".to_string(),
            artist: Some("Artist".to_string()),
            track_number: Some(1),
            disc_number: 1,
            duration_ms: None,
            mbid: None,
            file_path: path,
            file_format: AudioFormat::Mp3,
            bitrate: None,
            sample_rate: None,
            tag_status: TagStatus::Unmatched,
            source_dir,
        }
    }
}
