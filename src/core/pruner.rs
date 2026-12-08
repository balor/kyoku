//! Batch deletion of tracks and albums (rows + optional on-disk files).
//!
//! Kept separate from `organizer` because the two have different jobs: the
//! organizer *moves* files into their canonical locations, the pruner *removes*
//! DB rows and optionally the files they point at. The pruner still leans on
//! two safety helpers the organizer exposes (`cleanup_roots`,
//! `remove_empty_parents`) so the managed-roots invariant is shared between
//! both code paths.
//!
//! File-path safety: `DeletePlan::files_to_delete` only contains paths that
//! sit strictly inside one of the `managed_roots` passed at planning time
//! (music_dir + inbox dirs). Anything else lands in `files_outside_managed`
//! and is never touched — regardless of the user's "delete files" choice.

use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::core::organizer::remove_empty_parents;
use crate::core::paths::path_is_strictly_inside;
use crate::db::queries;
use crate::error::Result;

/// Generalised batch-delete plan for tracks and albums. Built by
/// [`plan_delete_tracks`] / [`plan_delete_albums`] and applied by
/// [`apply_delete_plan`].
#[derive(Debug, Default, Clone)]
pub struct DeletePlan {
    /// Track DB rows that will be removed. Includes everything in
    /// `album_ids`' track lists when planning an album delete.
    pub track_ids: Vec<i64>,
    /// Album DB rows that will be removed after their surviving tracks are detached.
    pub album_ids: Vec<i64>,
    /// Tracks that survive album deletion because they also belong to one or more collections.
    pub album_survivor_track_ids: Vec<i64>,
    /// Surviving tracks whose primary path will be promoted to a collection copy before deletion.
    pub promote_paths: Vec<(i64, String)>,
    /// Primary audio files (tracks.file_path) eligible for deletion.
    pub files_to_delete: Vec<PathBuf>,
    /// Album cover-art files eligible for deletion when deleting album rows.
    pub cover_files_to_delete: Vec<PathBuf>,
    /// Collection-copy paths (collection_tracks.collection_file_path) that
    /// will be deleted alongside their primary files.
    pub collection_copies_to_delete: Vec<PathBuf>,
    /// Paths skipped because they sit outside every managed root.
    pub files_outside_managed: Vec<PathBuf>,
    /// Pre-rendered "Artist / Album (N tracks)" lines for the confirm popup.
    /// Up to 3 entries; surplus albums are summarised by `additional_albums`.
    pub album_summary_lines: Vec<String>,
    /// Number of affected albums beyond those shown in `album_summary_lines`.
    pub additional_albums: usize,
}

#[derive(Debug, Default)]
pub struct DeleteReport {
    pub files_deleted: u32,
    pub tracks_deleted: u32,
    pub albums_deleted: u32,
    pub dirs_cleaned: u32,
    pub errors: Vec<(String, String)>,
}

impl DeletePlan {
    pub fn is_empty(&self) -> bool {
        self.track_ids.is_empty() && self.album_ids.is_empty()
    }

    /// Total file count the user can opt into deleting (audio + covers + copies).
    pub fn deletable_file_count(&self) -> usize {
        self.files_to_delete.len()
            + self.cover_files_to_delete.len()
            + self.collection_copies_to_delete.len()
    }
}

/// Classify a file path into the plan — either queued for deletion or tagged
/// as outside-managed-roots (never touched).
fn classify_file(
    plan: &mut DeletePlan,
    path: PathBuf,
    managed_roots: &[PathBuf],
    is_collection_copy: bool,
) {
    if path_is_strictly_inside(&path, managed_roots) {
        if is_collection_copy {
            plan.collection_copies_to_delete.push(path);
        } else {
            plan.files_to_delete.push(path);
        }
    } else {
        plan.files_outside_managed.push(path);
    }
}

fn classify_cover_file(plan: &mut DeletePlan, path: PathBuf, managed_roots: &[PathBuf]) {
    if path_is_strictly_inside(&path, managed_roots) {
        plan.cover_files_to_delete.push(path);
    } else {
        plan.files_outside_managed.push(path);
    }
}

/// Plan deletion of a set of tracks. `managed_roots` is the whitelist of
/// directories under which files may be deleted (typically
/// [`crate::core::organizer::cleanup_roots`] output). Files outside go into
/// `files_outside_managed` and are reported to the user but never removed.
pub fn plan_delete_tracks(
    conn: &Connection,
    music_dir: &Path,
    track_ids: &[i64],
    managed_roots: &[PathBuf],
) -> Result<DeletePlan> {
    let mut plan = DeletePlan::default();
    if track_ids.is_empty() {
        return Ok(plan);
    }
    let infos = queries::get_tracks_delete_info(conn, music_dir, track_ids)?;

    // Collect unique album ids for summary purposes (NOT for deletion —
    // plan_delete_tracks never removes album rows).
    use std::collections::BTreeMap;
    let mut album_counts: BTreeMap<i64, u32> = BTreeMap::new();

    for info in &infos {
        plan.track_ids.push(info.track_id);
        if !info.file_path.is_empty() {
            classify_file(
                &mut plan,
                PathBuf::from(&info.file_path),
                managed_roots,
                false,
            );
        }
        let primary_path = PathBuf::from(&info.file_path);
        for copy in &info.collection_copies {
            let copy_path = PathBuf::from(copy);
            if !info.file_path.is_empty() && copy_path == primary_path {
                continue;
            }
            classify_file(&mut plan, copy_path, managed_roots, true);
        }
        if let Some(aid) = info.album_id {
            *album_counts.entry(aid).or_insert(0) += 1;
        }
    }

    fill_album_summary(conn, &mut plan, album_counts);
    Ok(plan)
}

/// Plan deletion of a set of albums. Every track under the album is added to
/// `track_ids`; the album rows go in `album_ids` and are deleted after their
/// tracks during apply.
pub fn plan_delete_albums(
    conn: &Connection,
    music_dir: &Path,
    album_ids: &[i64],
    managed_roots: &[PathBuf],
) -> Result<DeletePlan> {
    let mut plan = DeletePlan::default();
    if album_ids.is_empty() {
        return Ok(plan);
    }

    let track_ids = queries::list_tracks_for_albums(conn, album_ids)?;
    let infos = queries::get_tracks_delete_info(conn, music_dir, &track_ids)?;

    use std::collections::BTreeMap;
    let mut album_counts: BTreeMap<i64, u32> = BTreeMap::new();

    for info in &infos {
        if info.collection_count > 0 {
            // The album is only one of this track's homes. Keep the DB row,
            // detach it from the album during apply, and preserve collection
            // memberships. If an organized collection copy exists, promote it
            // before optionally deleting the album primary file.
            plan.album_survivor_track_ids.push(info.track_id);
            if let Some(copy) = info
                .collection_copies
                .iter()
                .find(|copy| Path::new(copy.as_str()).exists())
            {
                plan.promote_paths.push((info.track_id, copy.clone()));
                if !info.file_path.is_empty()
                    && info.file_path != *copy
                    && !crate::core::organizer::same_file(
                        Path::new(&info.file_path),
                        Path::new(copy.as_str()),
                    )
                {
                    classify_file(
                        &mut plan,
                        PathBuf::from(&info.file_path),
                        managed_roots,
                        false,
                    );
                }
            }
        } else {
            // Album-only: deleting the album would make this track homeless.
            // Remove it from the library by default; file deletion remains an
            // explicit checkbox in the confirmation UI.
            plan.track_ids.push(info.track_id);
            if !info.file_path.is_empty() {
                classify_file(
                    &mut plan,
                    PathBuf::from(&info.file_path),
                    managed_roots,
                    false,
                );
            }
        }
        if let Some(aid) = info.album_id {
            *album_counts.entry(aid).or_insert(0) += 1;
        }
    }

    // Even empty albums (no tracks) should appear in the summary + be deleted.
    for aid in album_ids {
        album_counts.entry(*aid).or_insert(0);
    }

    plan.album_ids = album_ids.to_vec();
    plan.album_ids.sort_unstable();
    plan.album_ids.dedup();

    // Collect cover paths still referenced by albums NOT being deleted so
    // shared cover files (e.g. two albums pointing at the same folder) are
    // never unlinked out from under a surviving album.
    let surviving_covers: Vec<PathBuf> = {
        let mut stmt =
            conn.prepare("SELECT id, cover_art_path FROM albums WHERE cover_art_path IS NOT NULL")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut paths = Vec::new();
        for r in rows {
            let (aid, raw) = r?;
            if plan.album_ids.binary_search(&aid).is_err() {
                paths.push(crate::core::paths::from_db_path(&raw, music_dir));
            }
        }
        paths
    };

    let planned_album_ids = plan.album_ids.clone();
    for aid in planned_album_ids {
        if let Some(path) = queries::get_album_cover_path(conn, music_dir, aid)? {
            let cover_path = PathBuf::from(path);
            let shared = surviving_covers.iter().any(|other| {
                other == &cover_path || crate::core::organizer::same_file(other, &cover_path)
            });
            if !shared {
                classify_cover_file(&mut plan, cover_path, managed_roots);
            }
        }
    }
    plan.cover_files_to_delete.sort();
    plan.cover_files_to_delete.dedup();

    fill_album_summary(conn, &mut plan, album_counts);
    Ok(plan)
}

fn fill_album_summary(
    conn: &Connection,
    plan: &mut DeletePlan,
    album_counts: std::collections::BTreeMap<i64, u32>,
) {
    const MAX_SHOWN: usize = 3;
    let mut iter = album_counts.iter();
    for (album_id, n) in iter.by_ref().take(MAX_SHOWN) {
        let label = queries::get_album_label(conn, *album_id)
            .ok()
            .flatten()
            .map(|(artist, title)| format!("{} / {} ({})", artist, title, n))
            .unwrap_or_else(|| format!("(album #{}) ({})", album_id, n));
        plan.album_summary_lines.push(label);
    }
    plan.additional_albums = iter.count();
}

/// Execute a `DeletePlan`. `cleanup_roots` mirrors the managed-roots list
/// used at planning time; only directories strictly inside one of them will
/// be pruned after file removal.
///
/// When `delete_files` is `false`:
///   - track rows are still removed from the DB (matches collection-delete
///     semantics),
///   - physical files stay on disk untouched.
pub fn apply_delete_plan(
    conn: &Connection,
    music_dir: &Path,
    plan: &DeletePlan,
    delete_files: bool,
    cleanup_roots: &[PathBuf],
) -> Result<DeleteReport> {
    let mut report = DeleteReport::default();
    let mut emptied_dirs: Vec<PathBuf> = Vec::new();

    if delete_files {
        for p in plan
            .files_to_delete
            .iter()
            .chain(plan.cover_files_to_delete.iter())
            .chain(plan.collection_copies_to_delete.iter())
        {
            if !p.exists() {
                continue;
            }
            // Defensive second check — even if a caller passes a plan built
            // against different roots, refuse to touch unmanaged paths.
            if !path_is_strictly_inside(p, cleanup_roots) {
                continue;
            }
            match std::fs::remove_file(p) {
                Ok(()) => {
                    report.files_deleted += 1;
                    if let Some(parent) = p.parent() {
                        emptied_dirs.push(parent.to_path_buf());
                    }
                }
                Err(e) => report.errors.push((p.display().to_string(), e.to_string())),
            }
        }
    }

    // Promote surviving collection tracks before detaching/deleting album rows,
    // but only when the primary file was actually deleted. With
    // delete_files=false the primary file stays on disk and should remain
    // canonical.
    if delete_files {
        for (track_id, new_path) in &plan.promote_paths {
            if let Err(e) = queries::update_track_path(conn, music_dir, *track_id, new_path) {
                report.errors.push((
                    new_path.clone(),
                    format!("failed to promote surviving track path: {e}"),
                ));
            }
        }
    }

    // Detach tracks that survive album deletion through collection membership.
    for &tid in &plan.album_survivor_track_ids {
        if let Err(e) = queries::clear_track_album(conn, tid) {
            report.errors.push((
                format!("track #{tid}"),
                format!("failed to detach track from album: {e}"),
            ));
        }
    }

    // Delete track rows (cascades collection_tracks via FK).
    for &tid in &plan.track_ids {
        match queries::delete_track(conn, tid) {
            Ok(()) => report.tracks_deleted += 1,
            Err(e) => report.errors.push((
                format!("track #{tid}"),
                format!("failed to delete track row: {e}"),
            )),
        }
    }

    // Delete album rows after their tracks have either been deleted or detached.
    for &aid in &plan.album_ids {
        match queries::delete_album(conn, aid) {
            Ok(()) => report.albums_deleted += 1,
            Err(e) => report.errors.push((
                format!("album #{aid}"),
                format!("failed to delete album row: {e}"),
            )),
        }
    }

    if delete_files {
        emptied_dirs.sort();
        emptied_dirs.dedup();
        emptied_dirs.reverse();
        for dir in &emptied_dirs {
            report.dirs_cleaned += remove_empty_parents(dir, cleanup_roots);
        }
    }

    Ok(report)
}

#[cfg(test)]
#[path = "pruner_tests.rs"]
mod tests;
