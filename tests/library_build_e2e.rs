//! End-to-end tests for building a music library from real audio files:
//! CLI scanning, importing (albums, multi-disc, CJK, loose, untagged, collections),
//! organizing (move vs copy, cover art, templates, filters, collision disambiguation),
//! relative-path library relocation, missing-source pruning, volume guard, and
//! orphan-file cleanup.

mod common;

use std::path::PathBuf;

use kyoku::config::OrganizeOperation;
use kyoku::core::organizer::{self, OrganizeFilter};
use kyoku::core::tagger;
use kyoku::db::queries;

use common::{FixtureFormat, TestWorkspace, TrackSpec, write_audio_file, write_dummy_cover};

#[test]
fn cli_full_library_build_multi_format_albums_covers_collections_and_relocation() {
    let ws = TestWorkspace::new();

    // --- Seed a realistic multi-format inbox ---
    let albums_inbox = ws.inbox.join("albums");

    // 1) Single-disc FLAC album with sibling cover art
    let flac_dir = albums_inbox.join("board_of_sound");
    write_audio_file(
        &flac_dir.join("raw_a.flac"),
        &TrackSpec::album_track(
            FixtureFormat::Flac,
            "Board of Sound",
            "Transmissions",
            "2022",
            1,
            "Opening Signal",
        ),
    );
    write_audio_file(
        &flac_dir.join("raw_b.flac"),
        &TrackSpec::album_track(
            FixtureFormat::Flac,
            "Board of Sound",
            "Transmissions",
            "2022",
            2,
            "Carrier Wave",
        ),
    );
    write_audio_file(
        &flac_dir.join("raw_c.flac"),
        &TrackSpec::album_track(
            FixtureFormat::Flac,
            "Board of Sound",
            "Transmissions",
            "2022",
            3,
            "Fade Out",
        ),
    );
    write_dummy_cover(&flac_dir.join("cover.jpg"));

    // 2) Two-disc album mixing MP3 and OGG in one folder
    let multi_dir = albums_inbox.join("analog_drift");
    for (name, fmt, disc, num, title) in [
        ("d1_01.mp3", FixtureFormat::Mp3, 1, 1, "Dawn"),
        ("d1_02.ogg", FixtureFormat::Ogg, 1, 2, "Noon"),
        ("d2_01.mp3", FixtureFormat::Mp3, 2, 1, "Dusk"),
        ("d2_02.ogg", FixtureFormat::Ogg, 2, 2, "Midnight"),
    ] {
        let mut spec =
            TrackSpec::album_track(fmt, "Analog Drift", "Double Horizon", "2019", num, title);
        spec.disc_number = Some(disc);
        write_audio_file(&multi_dir.join(name), &spec);
    }

    // 3) CJK MP3 album
    let cjk_dir = albums_inbox.join("yorushika");
    write_audio_file(
        &cjk_dir.join("01.mp3"),
        &TrackSpec::album_track(
            FixtureFormat::Mp3,
            "ヨルシカ",
            "だから僕は音楽を辞めた",
            "2019",
            1,
            "藍二乗",
        ),
    );
    write_audio_file(
        &cjk_dir.join("02.mp3"),
        &TrackSpec::album_track(
            FixtureFormat::Mp3,
            "ヨルシカ",
            "だから僕は音楽を辞めた",
            "2019",
            2,
            "八月、某、月明かり",
        ),
    );

    // 4) Loose tracks: one tagged, one completely untagged, plus a non-audio file to ignore
    let singles_inbox = ws.inbox.join("singles");
    write_audio_file(
        &singles_inbox.join("solo.mp3"),
        &TrackSpec::loose(FixtureFormat::Mp3, "Solo Artist", "Midnight Walk"),
    );
    write_audio_file(
        &singles_inbox.join("mystery_demo.mp3"),
        &TrackSpec {
            format: FixtureFormat::Mp3,
            title: None,
            artist: None,
            album: None,
            album_artist: None,
            year: None,
            track_number: None,
            disc_number: None,
            genre: None,
            comment: None,
        },
    );
    std::fs::write(singles_inbox.join("not_audio.txt"), b"ignore me").unwrap();

    // 5) Loose tracks destined for a collection
    let roadtrip_inbox = ws.inbox.join("roadtrip");
    write_audio_file(
        &roadtrip_inbox.join("01_drive.mp3"),
        &TrackSpec::loose(FixtureFormat::Mp3, "Night Cruiser", "Highway Lights"),
    );
    write_audio_file(
        &roadtrip_inbox.join("02_drive.mp3"),
        &TrackSpec::loose(FixtureFormat::Mp3, "Night Cruiser", "Desert Rain"),
    );

    // --- Step 1: `kyoku paths` & `kyoku scan` ---
    let paths_out = ws.run_cli_ok(&["paths"]);
    assert!(paths_out.contains(&ws.music.display().to_string()));
    assert!(paths_out.contains(&ws.inbox.display().to_string()));

    let scan_out = ws.run_cli_ok(&["scan"]);
    assert!(
        scan_out.contains("13") || scan_out.contains("raw_a.flac"),
        "expected scan to find unimported audio files, got:\n{scan_out}"
    );
    assert!(
        !scan_out.contains("not_audio.txt"),
        "scan should ignore non-audio files"
    );

    // --- Step 2: `kyoku import --pretend` leaves DB empty ---
    let albums_arg = albums_inbox.to_str().unwrap();
    let _ = ws.run_cli_ok(&["import", "--pretend", albums_arg]);
    {
        let conn = ws.open_db();
        assert_eq!(queries::count_tracks(&conn).unwrap(), 0);
        assert_eq!(queries::count_albums(&conn).unwrap(), 0);
    }

    // --- Step 3: Real `kyoku import` for albums + idempotent re-import ---
    let import_out = ws.run_cli_ok(&["import", albums_arg]);
    assert!(
        import_out.contains("Imported") || import_out.contains("9"),
        "unexpected import output:\n{import_out}"
    );
    {
        let conn = ws.open_db();
        assert_eq!(queries::count_tracks(&conn).unwrap(), 9);
        assert_eq!(queries::count_albums(&conn).unwrap(), 3);
    }

    // Re-importing the exact same directory must skip all 9 files as duplicates.
    let _ = ws.run_cli_ok(&["import", albums_arg]);
    {
        let conn = ws.open_db();
        assert_eq!(queries::count_tracks(&conn).unwrap(), 9);
        assert_eq!(queries::count_albums(&conn).unwrap(), 3);
    }

    // --- Step 4: Import loose tracks & collection tracks ---
    let _ = ws.run_cli_ok(&["import", "--loose", singles_inbox.to_str().unwrap()]);
    let _ = ws.run_cli_ok(&[
        "import",
        "--loose",
        "--collection",
        "Road Trip",
        roadtrip_inbox.to_str().unwrap(),
    ]);

    {
        let conn = ws.open_db();
        assert_eq!(queries::count_tracks(&conn).unwrap(), 13);
        assert_eq!(queries::count_albums(&conn).unwrap(), 3);
        let collections = queries::list_collections(&conn).unwrap();
        assert_eq!(collections.len(), 1);
        assert_eq!(collections[0].name, "Road Trip");
        assert_eq!(collections[0].track_count, 2);

        // Untagged file should have fallen back to its filename stem.
        let loose = queries::list_loose_tracks(&conn, &ws.music, 0, 100).unwrap();
        assert!(
            loose.iter().any(|t| t.title == "mystery_demo"),
            "expected untagged track title fallback 'mystery_demo', got: {:?}",
            loose.iter().map(|t| &t.title).collect::<Vec<_>>()
        );
    }

    // --- Step 5: `kyoku info` reads real audio metadata ---
    let info_out = ws.run_cli_ok(&["info", flac_dir.join("raw_a.flac").to_str().unwrap()]);
    assert!(info_out.contains("Opening Signal"));
    assert!(info_out.contains("Board of Sound"));
    assert!(info_out.contains("Transmissions"));
    assert!(info_out.contains("flac"));

    // --- Step 6: `kyoku organize --pretend` makes no filesystem changes ---
    let pretend_out = ws.run_cli_ok(&["organize", "--pretend", "--details"]);
    assert!(pretend_out.contains("Organize plan"));
    assert!(flac_dir.join("raw_a.flac").exists());
    assert!(
        !ws.music
            .join("Board of Sound/Transmissions (2022)/01 Opening Signal.flac")
            .exists()
    );

    // --- Step 7: `kyoku organize --apply --yes` builds the full music_dir tree ---
    let apply_out = ws.run_cli_ok(&["organize", "--apply", "--yes"]);
    assert!(
        !apply_out.contains("error") && !apply_out.contains("Error"),
        "unexpected errors in organize output:\n{apply_out}"
    );

    // Verify single-disc FLAC album + sibling cover.jpg moved together
    let flac_album_dir = ws.music.join("Board of Sound/Transmissions (2022)");
    assert!(flac_album_dir.join("01 Opening Signal.flac").exists());
    assert!(flac_album_dir.join("02 Carrier Wave.flac").exists());
    assert!(flac_album_dir.join("03 Fade Out.flac").exists());
    assert!(flac_album_dir.join("cover.jpg").exists());
    assert!(!flac_dir.exists(), "empty inbox album dir should be pruned");

    // Verify 2-disc mixed MP3+OGG album used the multi-disc template
    let multi_album_dir = ws.music.join("Analog Drift/Double Horizon (2019)");
    assert!(multi_album_dir.join("1-01 Dawn.mp3").exists());
    assert!(multi_album_dir.join("1-02 Noon.ogg").exists());
    assert!(multi_album_dir.join("2-01 Dusk.mp3").exists());
    assert!(multi_album_dir.join("2-02 Midnight.ogg").exists());

    // Verify CJK album layout
    let cjk_album_dir = ws.music.join("ヨルシカ/だから僕は音楽を辞めた (2019)");
    assert!(cjk_album_dir.join("01 藍二乗.mp3").exists());
    assert!(cjk_album_dir.join("02 八月、某、月明かり.mp3").exists());

    // Verify loose tracks (tagged + metadata-starved filename preservation)
    assert!(
        ws.music
            .join("_loose/Solo Artist - Midnight Walk.mp3")
            .exists()
    );
    assert!(ws.music.join("_loose/mystery_demo.mp3").exists());
    // Non-audio file stays untouched in inbox
    assert!(singles_inbox.join("not_audio.txt").exists());

    // Verify collection-only loose tracks moved directly into Collections/Road Trip/
    let coll_dir = ws.music.join("Collections/Road Trip");
    assert!(
        coll_dir
            .join("01 Night Cruiser - Highway Lights.mp3")
            .exists()
    );
    assert!(coll_dir.join("02 Night Cruiser - Desert Rain.mp3").exists());

    // Verify DB integrity: all stored file_paths & cover_path are relative (portable)
    // and FTS5 finds both Latin and CJK tracks.
    {
        let conn = ws.open_db();
        let raw_paths: Vec<String> = {
            let mut stmt = conn.prepare("SELECT file_path FROM tracks").unwrap();
            stmt.query_map([], |row| row.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        assert_eq!(raw_paths.len(), 13);
        for p in &raw_paths {
            assert!(
                !PathBuf::from(p).is_absolute(),
                "expected relative DB path inside music_dir, got: {p}"
            );
        }

        let raw_cover: String = conn
            .query_row(
                "SELECT cover_art_path FROM albums WHERE title = 'Transmissions'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            !PathBuf::from(&raw_cover).is_absolute(),
            "expected relative cover_path, got: {raw_cover}"
        );
        assert!(raw_cover.ends_with("cover.jpg"));

        // FTS5 checks
        let latin_hits = queries::search_tracks(&conn, &ws.music, "Carrier", 10).unwrap();
        assert_eq!(latin_hits.len(), 1);
        assert_eq!(latin_hits[0].title, "Carrier Wave");

        let cjk_hits = queries::search_tracks(&conn, &ws.music, "藍二乗", 10).unwrap();
        assert_eq!(cjk_hits.len(), 1);
        assert_eq!(cjk_hits[0].title, "藍二乗");
    }

    // Re-running organize must now be a no-op
    let noop_out = ws.run_cli_ok(&["organize"]);
    assert!(
        noop_out.contains("Nothing to do"),
        "expected idempotent organize, got:\n{noop_out}"
    );

    // --- Step 8: Relocate music_dir on disk and verify zero-reimport portability ---
    let moved_music = ws.tmp.path().join("moved_music");
    std::fs::rename(&ws.music, &moved_music).unwrap();
    let mut relocated_settings = ws.settings();
    relocated_settings.library.music_dir = moved_music.clone();
    ws.write_config(&relocated_settings);

    let relocated_org = ws.run_cli_ok(&["organize"]);
    assert!(
        relocated_org.contains("Nothing to do"),
        "relocated library should resolve relative paths cleanly, got:\n{relocated_org}"
    );

    let play_out = ws.run_cli_ok(&["play", "--album", "Transmissions", "--dry-run"]);
    assert!(
        play_out.contains("3 playable, 0 skipped"),
        "expected 3 playable tracks after relocation, got:\n{play_out}"
    );
    let playlist_line = play_out
        .lines()
        .find_map(|l| l.strip_prefix("playlist:"))
        .map(str::trim)
        .expect("expected playlist path in `kyoku play --dry-run` output");
    assert!(
        playlist_line.starts_with(&ws.tmp.path().display().to_string()),
        "playlist must be written inside isolated temp cache, got: {playlist_line}"
    );
    let playlist_body = std::fs::read_to_string(playlist_line).unwrap();
    assert!(
        playlist_body.contains("01 Opening Signal.flac")
            && playlist_body.contains(&moved_music.display().to_string()),
        "expected relocated album paths in m3u8 playlist, got:\n{playlist_body}"
    );
}

#[test]
fn cli_organize_copy_mode_filters_and_collision_disambiguation() {
    let ws = TestWorkspace::new();

    // Configure Copy mode so inbox originals must stay intact after organize.
    let mut settings = ws.settings();
    settings.import.organize_operation = OrganizeOperation::Copy;
    ws.write_config(&settings);

    // Artist Alpha album
    let alpha_src = write_audio_file(
        &ws.inbox.join("alpha/01.mp3"),
        &TrackSpec::album_track(
            FixtureFormat::Mp3,
            "Alpha",
            "Alpha EP",
            "2021",
            1,
            "First Light",
        ),
    );

    // Artist Beta album
    let beta_src = write_audio_file(
        &ws.inbox.join("beta/01.flac"),
        &TrackSpec::album_track(FixtureFormat::Flac, "Beta", "Beta LP", "2023", 1, "Pulse"),
    );

    // Collection track
    let mix_src = write_audio_file(
        &ws.inbox.join("mix/track.ogg"),
        &TrackSpec::loose(FixtureFormat::Ogg, "Gamma", "Drift"),
    );

    // Two distinct source files whose metadata render to the exact same path
    let dup_a = write_audio_file(
        &ws.inbox.join("dups/take_a.mp3"),
        &TrackSpec::loose(FixtureFormat::Mp3, "Twin", "Echo"),
    );
    let mut dup_b_spec = TrackSpec::loose(FixtureFormat::Mp3, "Twin", "Echo");
    dup_b_spec.comment = Some("second take");
    let dup_b = write_audio_file(&ws.inbox.join("dups/take_b.mp3"), &dup_b_spec);

    // Import each batch
    ws.run_cli_ok(&["import", ws.inbox.join("alpha").to_str().unwrap()]);
    ws.run_cli_ok(&["import", ws.inbox.join("beta").to_str().unwrap()]);
    ws.run_cli_ok(&[
        "import",
        "--loose",
        "--collection",
        "Mixtape",
        ws.inbox.join("mix").to_str().unwrap(),
    ]);
    ws.run_cli_ok(&["import", "--loose", ws.inbox.join("dups").to_str().unwrap()]);

    // 1) Organize only --artist Alpha
    ws.run_cli_ok(&["organize", "--artist", "Alpha", "--apply", "--yes"]);
    assert!(
        ws.music
            .join("Alpha/Alpha EP (2021)/01 First Light.mp3")
            .exists(),
        "Alpha track should be organized"
    );
    assert!(
        alpha_src.exists(),
        "Copy mode must preserve Alpha source file in inbox"
    );
    assert!(
        !ws.music.join("Beta/Beta LP (2023)/01 Pulse.flac").exists(),
        "Beta track must not be touched by --artist Alpha"
    );

    // 2) Organize only --album "Beta LP"
    ws.run_cli_ok(&["organize", "--album", "Beta LP", "--apply", "--yes"]);
    assert!(ws.music.join("Beta/Beta LP (2023)/01 Pulse.flac").exists());
    assert!(beta_src.exists(), "Copy mode must preserve Beta source");

    // 3) Organize only --collection Mixtape
    ws.run_cli_ok(&["organize", "--collection", "Mixtape", "--apply", "--yes"]);
    assert!(
        ws.music
            .join("Collections/Mixtape/01 Gamma - Drift.ogg")
            .exists()
    );
    assert!(mix_src.exists(), "Copy mode must preserve Mixtape source");

    // 4) Organize remaining tracks (colliding Twin - Echo)
    ws.run_cli_ok(&["organize", "--apply", "--yes"]);
    let first_target = ws.music.join("_loose/Twin - Echo.mp3");
    let second_target = ws.music.join("_loose/Twin - Echo (2).mp3");
    assert!(first_target.exists(), "first colliding track missing");
    assert!(
        second_target.exists(),
        "second colliding track should receive ` (2)` disambiguation suffix"
    );
    assert!(
        dup_a.exists() && dup_b.exists(),
        "Copy mode preserves both sources"
    );

    // Verify neither file clobbered the other by checking both comments exist across the pair.
    let comments: Vec<Option<String>> = [&first_target, &second_target]
        .iter()
        .map(|p| {
            tagger::read_all_frames(p)
                .unwrap()
                .into_iter()
                .find(|f| f.display_name == "Comment")
                .and_then(|f| f.values.into_iter().next())
        })
        .collect();
    assert!(
        comments.iter().any(|c| c.is_none())
            && comments.iter().any(|c| c.as_deref() == Some("second take")),
        "both distinct takes must survive collision disambiguation, got comments: {:?}",
        comments
    );
}

#[test]
fn e2e_missing_source_prune_volume_guard_and_orphan_cleanup() {
    let ws = TestWorkspace::new();
    let settings = ws.settings();
    let roots = organizer::cleanup_roots(&settings);

    // Build and organize a 6-track album (the volume guard engages at >= 5 missing
    // files representing >20% of the candidate batch).
    let src_dir = ws.inbox.join("sextet");
    let track_defs = [
        (1, "One"),
        (2, "Two"),
        (3, "Three"),
        (4, "Four"),
        (5, "Five"),
        (6, "Six"),
    ];
    for (i, title) in track_defs {
        write_audio_file(
            &src_dir.join(format!("0{i}.flac")),
            &TrackSpec::album_track(FixtureFormat::Flac, "Sextet", "Hexad", "2024", i, title),
        );
    }
    ws.run_cli_ok(&["import", src_dir.to_str().unwrap()]);
    ws.run_cli_ok(&["organize", "--apply", "--yes"]);

    let album_dir = ws.music.join("Sextet/Hexad (2024)");
    let files: Vec<PathBuf> = track_defs
        .iter()
        .map(|(i, title)| album_dir.join(format!("0{i} {title}.flac")))
        .collect();
    for f in &files {
        assert!(f.exists(), "missing organized file {}", f.display());
    }

    // 1) Externally delete 1 of 6 files -> organize prunes that 1 dead DB row.
    std::fs::remove_file(&files[5]).unwrap();
    {
        let conn = ws.open_db();
        let plan = organizer::plan_organize(&conn, &settings, OrganizeFilter::All).unwrap();
        assert_eq!(plan.missing_sources.len(), 1);
        assert!(plan.prune_blocked_reason.is_none());

        let res =
            organizer::apply_organize(&conn, &ws.music, &plan, OrganizeOperation::Move, &roots)
                .unwrap();
        assert_eq!(res.orphans_cleaned, 1);
        assert!(res.prune_blocked_reason.is_none());
        assert_eq!(queries::count_tracks(&conn).unwrap(), 5);
    }

    // 2) Simulate an unmounted volume: remove all 5 remaining files so 100% of
    //    tracks are missing while music_dir itself exists as an empty dir.
    //    Volume guard MUST block pruning and keep all 5 DB rows intact.
    for f in &files[..5] {
        std::fs::remove_file(f).unwrap();
    }
    {
        let conn = ws.open_db();
        let plan = organizer::plan_organize(&conn, &settings, OrganizeFilter::All).unwrap();
        assert_eq!(plan.missing_sources.len(), 5);
        assert!(
            plan.prune_blocked_reason.is_some(),
            "volume guard must engage when >= 5 tracks and >20% of library are missing"
        );

        let res =
            organizer::apply_organize(&conn, &ws.music, &plan, OrganizeOperation::Move, &roots)
                .unwrap();
        assert_eq!(res.orphans_cleaned, 0);
        assert!(res.prune_blocked_reason.is_some());
        assert_eq!(
            queries::count_tracks(&conn).unwrap(),
            5,
            "volume guard must preserve DB rows"
        );
    }

    // 3) Orphaned-file cleanup: restore the 5 files and register a leftover
    //    duplicate-replaced file in `orphaned_files` inside `music_dir`.
    for (idx, (i, title)) in track_defs[..5].iter().enumerate() {
        write_audio_file(
            &files[idx],
            &TrackSpec::album_track(FixtureFormat::Flac, "Sextet", "Hexad", "2024", *i, title),
        );
    }
    let stale_orphan = album_dir.join("01 One (old bitrate).mp3");
    write_audio_file(
        &stale_orphan,
        &TrackSpec::album_track(FixtureFormat::Mp3, "Sextet", "Hexad", "2024", 1, "One"),
    );
    {
        let conn = ws.open_db();
        queries::insert_orphan(
            &conn,
            &ws.music,
            stale_orphan.to_str().unwrap(),
            Some("One"),
            Some("Sextet"),
            Some("Hexad"),
            "replaced_by_dup_import",
        )
        .unwrap();
        assert_eq!(queries::count_orphans(&conn).unwrap(), 1);

        let plan = organizer::plan_organize(&conn, &settings, OrganizeFilter::All).unwrap();
        assert_eq!(plan.file_orphans.len(), 1);
        assert!(plan.missing_sources.is_empty());

        let res =
            organizer::apply_organize(&conn, &ws.music, &plan, OrganizeOperation::Move, &roots)
                .unwrap();
        assert_eq!(res.file_orphans_removed, 1);
        assert!(res.errors.is_empty(), "unexpected errors: {:?}", res.errors);
        assert!(
            !stale_orphan.exists(),
            "orphan file inside music_dir must be deleted"
        );
        assert_eq!(queries::count_orphans(&conn).unwrap(), 0);
        for f in &files[..5] {
            assert!(f.exists());
        }
    }
}
