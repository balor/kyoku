//! End-to-end tests for editing a built music library through the real headless TUI
//! (`App::new_headless` + ratatui `TestBackend`) backed by real MP3/FLAC/OGG files
//! on disk and SQLite + FTS5:
//! - Multi-format & CJK tag editing (set + unset frames) persisted to disk, DB, FTS5, and UI
//! - Edit -> Re-organize filename renames on disk
//! - `write_tags = false` (DB-only) byte-for-byte preservation on disk
//! - Dirty-edit discard confirmation (cancel vs confirm)
//! - Album rename (`R`) -> FTS sync -> Re-organize directory + cover move
//! - Full collections lifecycle (create, add album & loose tracks, rename, organize,
//!   edit loose track, delete with `delete_files = true` preserving album track)
//! - Track & album deletion (DB-only vs `delete_files = true`)
//! - Editing after library relocation
//! - Global search (`g`) and local search filter (`/`) navigating to edited tracks

mod common;

use std::time::{Duration, Instant};

use crossterm::event::KeyCode;

use kyoku::core::organizer::{self, OrganizeFilter};
use kyoku::core::tagger;
use kyoku::db::queries;
use kyoku::tui::app::AppView;

use common::{
    FixtureFormat, TestWorkspace, TrackSpec, TuiHarness, write_audio_file, write_dummy_cover,
};

/// Select an album in `LibraryView` by title using real Down/Up keystrokes,
/// then press Enter to enter `AlbumDetail`.
fn open_album_by_title(tui: &mut TuiHarness, title: &str) {
    assert_eq!(tui.app.view, AppView::Library);
    let idx = tui
        .app
        .library
        .albums
        .iter()
        .position(|a| a.title == title)
        .unwrap_or_else(|| {
            let titles: Vec<&str> = tui
                .app
                .library
                .albums
                .iter()
                .map(|a| a.title.as_str())
                .collect();
            panic!("album {title:?} not found in LibraryView; have: {titles:?}");
        });
    while tui.app.library.selected < idx {
        tui.press(KeyCode::Down);
    }
    while tui.app.library.selected > idx {
        tui.press(KeyCode::Up);
    }
    tui.press(KeyCode::Enter);
    assert!(
        matches!(tui.app.view, AppView::AlbumDetail { .. }),
        "expected AlbumDetail after Enter, got {:?}",
        tui.app.view
    );
}

/// Select the `[loose]` row in `LibraryView` and press Enter to open `LooseTracks`.
fn open_loose_tracks(tui: &mut TuiHarness) {
    assert_eq!(tui.app.view, AppView::Library);
    assert!(
        tui.app.library.loose_count > 0,
        "expected at least one loose track in LibraryView"
    );
    let idx = tui.app.library.albums.len();
    while tui.app.library.selected < idx {
        tui.press(KeyCode::Down);
    }
    while tui.app.library.selected > idx {
        tui.press(KeyCode::Up);
    }
    tui.press(KeyCode::Enter);
    assert_eq!(tui.app.view, AppView::LooseTracks);
}

/// Select a track by title in `AlbumDetail` / `LooseTracks` using Down/Up keys.
fn select_detail_track_by_title(tui: &mut TuiHarness, title: &str) {
    let idx = tui
        .app
        .album_detail
        .tracks
        .iter()
        .position(|t| t.title == title)
        .unwrap_or_else(|| {
            let titles: Vec<&str> = tui
                .app
                .album_detail
                .tracks
                .iter()
                .map(|t| t.title.as_str())
                .collect();
            panic!("track {title:?} not found in AlbumDetail; have: {titles:?}");
        });
    while tui.app.album_detail.selected < idx {
        tui.press(KeyCode::Down);
    }
    while tui.app.album_detail.selected > idx {
        tui.press(KeyCode::Up);
    }
}

#[test]
fn tui_edit_tags_across_mp3_flac_ogg_and_cjk_persists_to_disk_db_and_fts() {
    let ws = TestWorkspace::new();

    // Seed an album containing MP3, FLAC, OGG, and a CJK MP3 track.
    let album_dir = ws.inbox.join("mixed_album");
    let mut mp3_spec = TrackSpec::album_track(
        FixtureFormat::Mp3,
        "Studio Poly",
        "Format Suite",
        "2024",
        1,
        "Original Mp3",
    );
    mp3_spec.comment = Some("remove me");
    write_audio_file(&album_dir.join("01.mp3"), &mp3_spec);

    write_audio_file(
        &album_dir.join("02.flac"),
        &TrackSpec::album_track(
            FixtureFormat::Flac,
            "Studio Poly",
            "Format Suite",
            "2024",
            2,
            "Original Flac",
        ),
    );
    write_audio_file(
        &album_dir.join("03.ogg"),
        &TrackSpec::album_track(
            FixtureFormat::Ogg,
            "Studio Poly",
            "Format Suite",
            "2024",
            3,
            "Original Ogg",
        ),
    );
    write_audio_file(
        &album_dir.join("04.mp3"),
        &TrackSpec::album_track(
            FixtureFormat::Mp3,
            "Studio Poly",
            "Format Suite",
            "2024",
            4,
            "旧タイトル",
        ),
    );

    ws.run_cli_ok(&["import", album_dir.to_str().unwrap()]);
    ws.run_cli_ok(&["organize", "--apply", "--yes"]);

    let mut tui = TuiHarness::new(ws.open_db(), ws.settings());
    open_album_by_title(&mut tui, "Format Suite");

    // 1) Edit MP3: Title, Artist, Track #, Disc #, Genre, and unset Comment (empty string)
    select_detail_track_by_title(&mut tui, "Original Mp3");
    tui.press_char('e');
    assert!(matches!(tui.app.view, AppView::Editor { .. }));

    tui.editor_replace_field("Title", "Synthesizer Dawn");
    tui.editor_replace_field("Artist", "Studio Poly Remixed");
    tui.editor_replace_field("Track #", "5");
    tui.editor_replace_field("Disc #", "2");
    tui.editor_replace_field("Genre", "Ambient");
    tui.editor_replace_field("Comment", "");
    assert!(tui.app.editor.is_dirty());

    tui.press_ctrl('s');
    assert!(!tui.app.editor.is_dirty(), "Ctrl+S must clear dirty flag");
    tui.press(KeyCode::Esc);
    assert!(matches!(tui.app.view, AppView::AlbumDetail { .. }));

    // 2) Edit FLAC: Title & Genre
    select_detail_track_by_title(&mut tui, "Original Flac");
    tui.press_char('e');
    tui.editor_replace_field("Title", "Crystal Resonance");
    tui.editor_replace_field("Genre", "IDM");
    tui.press_ctrl('s');
    tui.press(KeyCode::Esc);

    // 3) Edit OGG: Title & Artist
    select_detail_track_by_title(&mut tui, "Original Ogg");
    tui.press_char('e');
    tui.editor_replace_field("Title", "Vorbis Drift");
    tui.editor_replace_field("Artist", "Ogg Ensemble");
    tui.press_ctrl('s');
    tui.press(KeyCode::Esc);

    // 4) Edit CJK MP3: Title & Artist in Japanese
    select_detail_track_by_title(&mut tui, "旧タイトル");
    tui.press_char('e');
    tui.editor_replace_field("Title", "初音メモリー");
    tui.editor_replace_field("Artist", "夜明け楽団");
    tui.press_ctrl('s');
    tui.press(KeyCode::Esc);

    // Verify rendered AlbumDetail frame reflects updated titles
    let frame = tui.render();
    assert!(frame.contains("Synthesizer Dawn"), "frame:\n{frame}");
    assert!(frame.contains("Crystal Resonance"), "frame:\n{frame}");
    assert!(frame.contains("Vorbis Drift"), "frame:\n{frame}");
    assert!(frame.contains("初音メモリー"), "frame:\n{frame}");

    // Verify real audio files on disk via tagger::read_tags / read_all_frames
    let mp3_path = ws
        .music
        .join("Studio Poly/Format Suite (2024)/01 Original Mp3.mp3");
    let mp3_tags = tagger::read_tags(&mp3_path).unwrap();
    assert_eq!(mp3_tags.title.as_deref(), Some("Synthesizer Dawn"));
    assert_eq!(mp3_tags.artist.as_deref(), Some("Studio Poly Remixed"));
    assert_eq!(mp3_tags.track_number, Some(5));
    assert_eq!(mp3_tags.disc_number, Some(2));
    assert_eq!(mp3_tags.genre.as_deref(), Some("Ambient"));
    let mp3_frames = tagger::read_all_frames(&mp3_path).unwrap();
    assert!(
        mp3_frames.iter().all(|f| f.display_name != "Comment"),
        "Comment frame should have been unset on disk"
    );

    let flac_path = ws
        .music
        .join("Studio Poly/Format Suite (2024)/02 Original Flac.flac");
    let flac_tags = tagger::read_tags(&flac_path).unwrap();
    assert_eq!(flac_tags.title.as_deref(), Some("Crystal Resonance"));
    assert_eq!(flac_tags.genre.as_deref(), Some("IDM"));

    let ogg_path = ws
        .music
        .join("Studio Poly/Format Suite (2024)/03 Original Ogg.ogg");
    let ogg_tags = tagger::read_tags(&ogg_path).unwrap();
    assert_eq!(ogg_tags.title.as_deref(), Some("Vorbis Drift"));
    assert_eq!(ogg_tags.artist.as_deref(), Some("Ogg Ensemble"));

    let cjk_path = ws
        .music
        .join("Studio Poly/Format Suite (2024)/04 旧タイトル.mp3");
    let cjk_tags = tagger::read_tags(&cjk_path).unwrap();
    assert_eq!(cjk_tags.title.as_deref(), Some("初音メモリー"));
    assert_eq!(cjk_tags.artist.as_deref(), Some("夜明け楽団"));

    // Verify SQLite DB & FTS5 search reflect the edits and drop stale titles
    let conn = ws.open_db();
    assert_eq!(
        queries::search_tracks(&conn, &ws.music, "Synthesizer", 10)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        queries::search_tracks(&conn, &ws.music, "Crystal", 10)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        queries::search_tracks(&conn, &ws.music, "Vorbis", 10)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        queries::search_tracks(&conn, &ws.music, "初音メモリー", 10)
            .unwrap()
            .len(),
        1
    );
    assert!(
        queries::search_tracks(&conn, &ws.music, "Original", 10)
            .unwrap()
            .is_empty(),
        "stale titles must be removed from FTS5"
    );
}

#[test]
fn tui_edit_then_reorganize_renames_file_on_disk_and_updates_db() {
    let ws = TestWorkspace::new();
    let src_dir = ws.inbox.join("reorg");
    write_audio_file(
        &src_dir.join("01.flac"),
        &TrackSpec::album_track(
            FixtureFormat::Flac,
            "Neon Waves",
            "City Glow",
            "2023",
            1,
            "Typo Ttle",
        ),
    );
    write_audio_file(
        &src_dir.join("02.flac"),
        &TrackSpec::album_track(
            FixtureFormat::Flac,
            "Neon Waves",
            "City Glow",
            "2023",
            2,
            "Harbor Lights",
        ),
    );
    write_dummy_cover(&src_dir.join("cover.jpg"));

    ws.run_cli_ok(&["import", src_dir.to_str().unwrap()]);
    ws.run_cli_ok(&["organize", "--apply", "--yes"]);

    let album_dir = ws.music.join("Neon Waves/City Glow (2023)");
    let old_file = album_dir.join("01 Typo Ttle.flac");
    assert!(old_file.exists());

    let mut tui = TuiHarness::new(ws.open_db(), ws.settings());
    open_album_by_title(&mut tui, "City Glow");
    select_detail_track_by_title(&mut tui, "Typo Ttle");

    // Edit title + track number in TUI Editor
    tui.press_char('e');
    tui.editor_replace_field("Title", "Fixed Title");
    tui.editor_replace_field("Track #", "9");
    tui.press_ctrl('s');
    tui.press(KeyCode::Esc);

    // Re-organize this album directly from AlbumDetail (`O` -> `Enter`)
    tui.press_char('O');
    tui.press(KeyCode::Enter);

    let new_file = album_dir.join("09 Fixed Title.flac");
    assert!(!old_file.exists(), "old filename should have been moved");
    assert!(new_file.exists(), "new filename should exist on disk");
    assert!(
        album_dir.join("02 Harbor Lights.flac").exists(),
        "sibling track must remain untouched"
    );
    assert!(
        album_dir.join("cover.jpg").exists(),
        "cover.jpg must remain untouched"
    );

    let tags = tagger::read_tags(&new_file).unwrap();
    assert_eq!(tags.title.as_deref(), Some("Fixed Title"));
    assert_eq!(tags.track_number, Some(9));

    // Next organize plan should have zero pending moves
    let conn = ws.open_db();
    let plan = organizer::plan_organize(&conn, &ws.settings(), OrganizeFilter::All).unwrap();
    assert!(plan.moves.is_empty() && plan.cover_moves.is_empty());
}

#[test]
fn tui_edit_db_only_mode_preserves_audio_file_bytes() {
    let ws = TestWorkspace::new();
    let src_dir = ws.inbox.join("dbonly");
    write_audio_file(
        &src_dir.join("01.flac"),
        &TrackSpec::album_track(
            FixtureFormat::Flac,
            "Read Only",
            "Immutable",
            "2020",
            1,
            "Before Edit",
        ),
    );
    ws.run_cli_ok(&["import", src_dir.to_str().unwrap()]);
    ws.run_cli_ok(&["organize", "--apply", "--yes"]);

    let audio_path = ws
        .music
        .join("Read Only/Immutable (2020)/01 Before Edit.flac");
    let bytes_before = std::fs::read(&audio_path).unwrap();

    let mut settings = ws.settings();
    settings.tagging.write_tags = false;

    let mut tui = TuiHarness::new(ws.open_db(), settings);
    open_album_by_title(&mut tui, "Immutable");
    tui.press_char('e');
    tui.editor_replace_field("Title", "DB Only Title");
    tui.press_ctrl('s');
    tui.press(KeyCode::Esc);

    // Bytes on disk MUST be 100% identical
    let bytes_after = std::fs::read(&audio_path).unwrap();
    assert_eq!(
        bytes_before, bytes_after,
        "write_tags = false must never modify the audio file on disk"
    );

    // DB and UI MUST reflect the new title
    let conn = ws.open_db();
    let hits = queries::search_tracks(&conn, &ws.music, "DB Only", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "DB Only Title");
    assert!(tui.render().contains("DB Only Title"));
}

#[test]
fn tui_edit_dirty_discard_confirm_cancel_and_confirm() {
    let ws = TestWorkspace::new();
    let src_dir = ws.inbox.join("discard");
    write_audio_file(
        &src_dir.join("01.mp3"),
        &TrackSpec::album_track(
            FixtureFormat::Mp3,
            "Safe Guard",
            "Drafts",
            "2021",
            1,
            "Keep Me",
        ),
    );
    ws.run_cli_ok(&["import", src_dir.to_str().unwrap()]);
    ws.run_cli_ok(&["organize", "--apply", "--yes"]);

    let audio_path = ws.music.join("Safe Guard/Drafts (2021)/01 Keep Me.mp3");
    let mut tui = TuiHarness::new(ws.open_db(), ws.settings());
    open_album_by_title(&mut tui, "Drafts");
    tui.press_char('e');
    tui.editor_replace_field("Title", "Accidental Junk");
    assert!(tui.app.editor.is_dirty());

    // First Esc opens discard-confirm popup
    tui.press(KeyCode::Esc);
    assert!(tui.app.editor.pending_discard.is_some());
    assert!(matches!(tui.app.view, AppView::Editor { .. }));

    // Esc inside popup cancels discard — we stay in Editor with our dirty edit intact
    tui.press(KeyCode::Esc);
    assert!(tui.app.editor.pending_discard.is_none());
    assert!(matches!(tui.app.view, AppView::Editor { .. }));
    assert!(tui.app.editor.is_dirty());

    // Second Esc + Enter confirms discard -> leaves Editor without touching DB or disk
    tui.press(KeyCode::Esc);
    assert!(tui.app.editor.pending_discard.is_some());
    tui.press(KeyCode::Enter);
    assert!(matches!(tui.app.view, AppView::AlbumDetail { .. }));

    assert_eq!(
        tagger::read_tags(&audio_path).unwrap().title.as_deref(),
        Some("Keep Me")
    );
    let conn = ws.open_db();
    assert!(
        queries::search_tracks(&conn, &ws.music, "Accidental", 10)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn tui_album_rename_then_reorganize_moves_album_directory_and_cover() {
    let ws = TestWorkspace::new();
    let src_dir = ws.inbox.join("rename_me");
    write_audio_file(
        &src_dir.join("01.flac"),
        &TrackSpec::album_track(
            FixtureFormat::Flac,
            "Solaris",
            "Old Album",
            "2022",
            1,
            "Orbit",
        ),
    );
    write_audio_file(
        &src_dir.join("02.flac"),
        &TrackSpec::album_track(
            FixtureFormat::Flac,
            "Solaris",
            "Old Album",
            "2022",
            2,
            "Apogee",
        ),
    );
    write_dummy_cover(&src_dir.join("cover.jpg"));

    ws.run_cli_ok(&["import", src_dir.to_str().unwrap()]);
    ws.run_cli_ok(&["organize", "--apply", "--yes"]);

    let old_dir = ws.music.join("Solaris/Old Album (2022)");
    assert!(old_dir.join("01 Orbit.flac").exists());
    assert!(old_dir.join("cover.jpg").exists());

    let mut tui = TuiHarness::new(ws.open_db(), ws.settings());
    open_album_by_title(&mut tui, "Old Album");

    // Rename album via `R`: clear "Old Album", type "Brand New Album", Enter
    tui.press_char('R');
    tui.backspace("Old Album".chars().count());
    tui.type_text("Brand New Album");
    tui.press(KeyCode::Enter);

    // Verify DB & FTS album-title trigger immediately synced
    {
        let conn = ws.open_db();
        let hits = queries::search_tracks(&conn, &ws.music, "Brand", 10).unwrap();
        assert_eq!(
            hits.len(),
            2,
            "FTS5 trigger must sync renamed album title to both tracks"
        );
    }

    // Re-organize album (`O` -> `Enter`) -> moves tracks + cover.jpg and removes old dir
    tui.press_char('O');
    tui.press(KeyCode::Enter);

    let new_dir = ws.music.join("Solaris/Brand New Album (2022)");
    assert!(new_dir.join("01 Orbit.flac").exists());
    assert!(new_dir.join("02 Apogee.flac").exists());
    assert!(new_dir.join("cover.jpg").exists());
    assert!(
        !old_dir.exists(),
        "old album directory should be cleaned up after rename + organize"
    );
}

#[test]
fn tui_collections_lifecycle_create_add_rename_organize_edit_and_delete() {
    let ws = TestWorkspace::new();

    // Seed 1 album track + 1 loose track
    let alb_src = ws.inbox.join("alb");
    write_audio_file(
        &alb_src.join("01.mp3"),
        &TrackSpec::album_track(
            FixtureFormat::Mp3,
            "Moon Unit",
            "Lunar",
            "2023",
            1,
            "Crater",
        ),
    );
    let loose_src = ws.inbox.join("loose");
    write_audio_file(
        &loose_src.join("single.mp3"),
        &TrackSpec::loose(FixtureFormat::Mp3, "Drifter", "Night Bus"),
    );

    ws.run_cli_ok(&["import", alb_src.to_str().unwrap()]);
    ws.run_cli_ok(&["import", "--loose", loose_src.to_str().unwrap()]);
    ws.run_cli_ok(&["organize", "--apply", "--yes"]);

    let album_track_path = ws.music.join("Moon Unit/Lunar (2023)/01 Crater.mp3");
    let loose_initial_path = ws.music.join("_loose/Drifter - Night Bus.mp3");
    assert!(album_track_path.exists());
    assert!(loose_initial_path.exists());

    let mut tui = TuiHarness::new(ws.open_db(), ws.settings());

    // 1) Switch to Collections tab and create "Favorites" via `n`
    tui.press(KeyCode::Tab);
    assert_eq!(tui.app.view, AppView::Collections);
    tui.press_char('n');
    tui.type_text("Favorites");
    tui.press(KeyCode::Enter);
    assert_eq!(tui.app.collections.collections.len(), 1);
    assert_eq!(tui.app.collections.collections[0].name, "Favorites");

    // 2) Switch back to Library, add album track to "Favorites" via `a`
    tui.press(KeyCode::Tab);
    open_album_by_title(&mut tui, "Lunar");
    tui.press_char('a');
    tui.press(KeyCode::Enter); // selects the first suggestion ("Favorites")
    tui.press(KeyCode::Esc);

    // 3) Open LooseTracks, add loose track to "Favorites" via `a`
    open_loose_tracks(&mut tui);
    tui.press_char('a');
    tui.press(KeyCode::Enter);
    tui.press(KeyCode::Esc);

    // 4) Switch to Collections, open "Favorites", rename it (`R`) to "Late Night"
    tui.press(KeyCode::Tab);
    assert_eq!(tui.app.view, AppView::Collections);
    tui.press(KeyCode::Enter);
    assert!(matches!(tui.app.view, AppView::CollectionDetail { .. }));
    assert_eq!(tui.app.collection_detail.tracks.len(), 2);

    tui.press_char('R');
    tui.backspace("Favorites".chars().count());
    tui.type_text("Late Night");
    tui.press(KeyCode::Enter);
    assert_eq!(
        tui.app.collection_detail.collection.as_ref().unwrap().name,
        "Late Night"
    );

    // 5) Organize the collection (`O` -> `Enter`):
    //    - album track gets COPIED into Collections/Late Night/ while album file stays
    //    - loose track gets MOVED from _loose/ into Collections/Late Night/
    tui.press_char('O');
    tui.press(KeyCode::Enter);

    let coll_dir = ws.music.join("Collections/Late Night");
    let coll_entries: Vec<String> = std::fs::read_dir(&coll_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        coll_entries.len(),
        2,
        "expected 2 files in Collections/Late Night, got: {coll_entries:?}"
    );
    assert!(
        album_track_path.exists(),
        "album track primary file must remain in album dir"
    );
    assert!(
        !loose_initial_path.exists(),
        "loose track should have moved out of _loose into its primary collection dir"
    );

    // 6) Edit the loose track directly from CollectionDetail (`e` -> edit -> Ctrl+S -> Esc)
    let loose_idx = tui
        .app
        .collection_detail
        .tracks
        .iter()
        .position(|t| t.title == "Night Bus")
        .unwrap();
    while tui.app.collection_detail.selected < loose_idx {
        tui.press(KeyCode::Down);
    }
    while tui.app.collection_detail.selected > loose_idx {
        tui.press(KeyCode::Up);
    }
    tui.press_char('e');
    assert!(matches!(tui.app.view, AppView::Editor { .. }));
    tui.editor_replace_field("Title", "Midnight Express");
    tui.press_ctrl('s');
    tui.press(KeyCode::Esc);
    assert!(matches!(tui.app.view, AppView::CollectionDetail { .. }));

    // Verify edited tag landed on the actual moved collection file on disk
    let edited_loose_file = std::fs::read_dir(&coll_dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .contains("Night Bus")
        })
        .expect("loose track file in collection dir");
    assert_eq!(
        tagger::read_tags(&edited_loose_file)
            .unwrap()
            .title
            .as_deref(),
        Some("Midnight Express")
    );

    // 7) Return to CollectionsView and delete "Late Night" with `delete_files = true` (`d`, `Space`, `Enter`)
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.view, AppView::Collections);
    tui.press_char('d');
    tui.press_char(' '); // toggle delete_files = true
    tui.press(KeyCode::Enter);

    assert!(tui.app.collections.collections.is_empty());
    assert!(
        !coll_dir.exists(),
        "collection directory should be deleted and cleaned up"
    );
    assert!(
        album_track_path.exists(),
        "album track file MUST survive deleting a collection that only held a copy"
    );

    let conn = ws.open_db();
    assert_eq!(
        queries::count_tracks(&conn).unwrap(),
        1,
        "collection-only loose track should be removed while album track survives"
    );
}

#[test]
fn tui_delete_track_and_album_db_only_vs_delete_files() {
    let ws = TestWorkspace::new();

    // Album A (2 tracks) — we'll delete 1 track DB-only
    let dir_a = ws.inbox.join("alb_a");
    write_audio_file(
        &dir_a.join("01.mp3"),
        &TrackSpec::album_track(
            FixtureFormat::Mp3,
            "Artist A",
            "Keep Files Album",
            "2022",
            1,
            "Track Keep",
        ),
    );
    write_audio_file(
        &dir_a.join("02.mp3"),
        &TrackSpec::album_track(
            FixtureFormat::Mp3,
            "Artist A",
            "Keep Files Album",
            "2022",
            2,
            "Track Unlink DB Only",
        ),
    );

    // Album B (2 tracks + cover) — we'll delete the whole album with delete_files = true
    let dir_b = ws.inbox.join("alb_b");
    write_audio_file(
        &dir_b.join("01.flac"),
        &TrackSpec::album_track(
            FixtureFormat::Flac,
            "Artist B",
            "Purge Me Album",
            "2023",
            1,
            "Gone One",
        ),
    );
    write_audio_file(
        &dir_b.join("02.flac"),
        &TrackSpec::album_track(
            FixtureFormat::Flac,
            "Artist B",
            "Purge Me Album",
            "2023",
            2,
            "Gone Two",
        ),
    );
    write_dummy_cover(&dir_b.join("cover.jpg"));

    ws.run_cli_ok(&["import", dir_a.to_str().unwrap()]);
    ws.run_cli_ok(&["import", dir_b.to_str().unwrap()]);
    ws.run_cli_ok(&["organize", "--apply", "--yes"]);

    let kept_disk_file = ws
        .music
        .join("Artist A/Keep Files Album (2022)/02 Track Unlink DB Only.mp3");
    let purged_dir = ws.music.join("Artist B/Purge Me Album (2023)");
    assert!(kept_disk_file.exists());
    assert!(purged_dir.join("01 Gone One.flac").exists());
    assert!(purged_dir.join("cover.jpg").exists());

    let mut tui = TuiHarness::new(ws.open_db(), ws.settings());

    // 1) Delete one track DB-only (default checkbox is false): `d` -> `Enter`
    open_album_by_title(&mut tui, "Keep Files Album");
    select_detail_track_by_title(&mut tui, "Track Unlink DB Only");
    tui.press_char('d');
    tui.press(KeyCode::Enter);
    assert!(
        kept_disk_file.exists(),
        "DB-only track delete must keep the file on disk"
    );
    assert_eq!(tui.app.album_detail.tracks.len(), 1);

    // 2) Return to Library and delete "Purge Me Album" WITH delete_files = true (`d`, `Space`, `Enter`)
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.view, AppView::Library);
    let idx_b = tui
        .app
        .library
        .albums
        .iter()
        .position(|a| a.title == "Purge Me Album")
        .unwrap();
    while tui.app.library.selected < idx_b {
        tui.press(KeyCode::Down);
    }
    while tui.app.library.selected > idx_b {
        tui.press(KeyCode::Up);
    }
    tui.press_char('d');
    tui.press_char(' '); // toggle delete_files = true
    tui.press(KeyCode::Enter);

    assert!(
        !purged_dir.exists(),
        "album dir, audio files, and cover.jpg must all be removed when delete_files = true"
    );
    let conn = ws.open_db();
    assert_eq!(queries::count_albums(&conn).unwrap(), 1);
    assert_eq!(queries::count_tracks(&conn).unwrap(), 1);
}

#[test]
fn tui_edit_after_library_relocation_writes_to_relocated_file() {
    let ws = TestWorkspace::new();
    let src_dir = ws.inbox.join("reloc");
    write_audio_file(
        &src_dir.join("01.flac"),
        &TrackSpec::album_track(
            FixtureFormat::Flac,
            "Nomad",
            "Portable",
            "2024",
            1,
            "Before Move",
        ),
    );
    ws.run_cli_ok(&["import", src_dir.to_str().unwrap()]);
    ws.run_cli_ok(&["organize", "--apply", "--yes"]);

    // Relocate music_dir on disk
    let relocated_music = ws.tmp.path().join("music_v2");
    std::fs::rename(&ws.music, &relocated_music).unwrap();
    let mut settings = ws.settings();
    settings.library.music_dir = relocated_music.clone();

    let conn = kyoku::db::open_database(ws.db_path(), &relocated_music).unwrap();
    let mut tui = TuiHarness::new(conn, settings);

    open_album_by_title(&mut tui, "Portable");
    tui.press_char('e');
    tui.editor_replace_field("Title", "Edited After Relocation");
    tui.press_ctrl('s');
    tui.press(KeyCode::Esc);

    let relocated_file = relocated_music.join("Nomad/Portable (2024)/01 Before Move.flac");
    assert!(relocated_file.exists());
    assert_eq!(
        tagger::read_tags(&relocated_file).unwrap().title.as_deref(),
        Some("Edited After Relocation")
    );
}

#[test]
fn tui_search_filter_and_global_search_navigate_to_edited_track() {
    let ws = TestWorkspace::new();

    // Two distinct albums so both local filter and global search have something to filter.
    let dir1 = ws.inbox.join("a1");
    write_audio_file(
        &dir1.join("01.mp3"),
        &TrackSpec::album_track(
            FixtureFormat::Mp3,
            "First Band",
            "Alpha Set",
            "2020",
            1,
            "Intro",
        ),
    );
    let dir2 = ws.inbox.join("a2");
    write_audio_file(
        &dir2.join("01.mp3"),
        &TrackSpec::album_track(
            FixtureFormat::Mp3,
            "Second Band",
            "Omega Set",
            "2021",
            1,
            "Track One",
        ),
    );
    write_audio_file(
        &dir2.join("02.mp3"),
        &TrackSpec::album_track(
            FixtureFormat::Mp3,
            "Second Band",
            "Omega Set",
            "2021",
            2,
            "Track Two",
        ),
    );

    ws.run_cli_ok(&["import", dir1.to_str().unwrap()]);
    ws.run_cli_ok(&["import", dir2.to_str().unwrap()]);
    ws.run_cli_ok(&["organize", "--apply", "--yes"]);

    let mut tui = TuiHarness::new(ws.open_db(), ws.settings());

    // Edit "Track Two" in "Omega Set" to a unique searchable title
    open_album_by_title(&mut tui, "Omega Set");
    select_detail_track_by_title(&mut tui, "Track Two");
    tui.press_char('e');
    tui.editor_replace_field("Title", "Quantum Beacon");
    tui.press_ctrl('s');
    tui.press(KeyCode::Esc);
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.view, AppView::Library);

    // 1) Local `/` filter on LibraryView narrows to "Alpha Set"
    tui.press_char('/');
    tui.type_text("Alpha");
    // Expire the 150ms search debounce deterministically
    tui.app.search_debounce = Some(Instant::now() - Duration::from_millis(1));
    tui.app.tick();
    tui.render();
    assert_eq!(tui.app.library.albums.len(), 1);
    assert_eq!(tui.app.library.albums[0].title, "Alpha Set");

    // Esc clears local filter and restores both albums
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.library.albums.len(), 2);

    // 2) Global search (`g`) finds our freshly edited track "Quantum Beacon" and jumps directly to it
    tui.press_char('g');
    assert!(tui.app.global_search_open);
    tui.type_text("Quantum");
    assert!(
        !tui.app.global_search.results.is_empty(),
        "global search must find the edited track via FTS5"
    );
    tui.press(KeyCode::Enter);

    assert!(!tui.app.global_search_open);
    assert!(
        matches!(tui.app.view, AppView::AlbumDetail { .. }),
        "global search Enter on a track must open its AlbumDetail, got {:?}",
        tui.app.view
    );
    assert_eq!(
        tui.app.album_detail.album.as_ref().unwrap().title,
        "Omega Set"
    );
    let selected_track = &tui.app.album_detail.tracks[tui.app.album_detail.selected];
    assert_eq!(selected_track.title, "Quantum Beacon");
}
