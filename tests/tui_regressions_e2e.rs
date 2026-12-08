//! Targeted headless TUI regression tests covering modal rendering,
//! mouse hit-testing/blocking, and sort-preservation across searches.

mod common;

use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use kyoku::db::queries::{self, AlbumSort, CollectionSort};
use kyoku::tui::app::AppView;

use common::{FixtureFormat, TestWorkspace, TrackSpec, TuiHarness, write_audio_file};

fn left_click(tui: &mut TuiHarness, column: u16, row: u16) -> String {
    let ev = Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    });
    tui.app.handle_event(ev);
    tui.render()
}

fn flush_search_debounce(tui: &mut TuiHarness) {
    tui.app.search_debounce = Some(Instant::now() - Duration::from_millis(500));
    tui.app.tick();
    tui.render();
}

#[test]
fn empty_collections_view_renders_new_collection_popup_and_creates_collection() {
    let ws = TestWorkspace::new();
    let mut tui = TuiHarness::new(ws.open_db(), ws.settings());

    // Switch to Collections while empty.
    tui.press(KeyCode::Tab);
    assert_eq!(tui.app.view, AppView::Collections);
    assert!(tui.app.collections.collections.is_empty());

    // Press 'n' to open New Collection popup; must actually render over the empty view.
    tui.press_char('n');
    let frame = tui.render();
    assert!(
        frame.contains("New Collection"),
        "expected New Collection popup to render on empty CollectionsView:\n{frame}"
    );

    // Type a name and confirm.
    tui.type_text("Night Drive");
    tui.press(KeyCode::Enter);

    assert_eq!(tui.app.collections.collections.len(), 1);
    assert_eq!(tui.app.collections.collections[0].name, "Night Drive");
}

#[test]
fn status_bar_hint_click_is_blocked_while_modal_popup_is_open() {
    let ws = TestWorkspace::new();
    let mut tui = TuiHarness::new(ws.open_db(), ws.settings());

    // Switch to Collections and open the New Collection modal popup.
    tui.press(KeyCode::Tab);
    assert_eq!(tui.app.view, AppView::Collections);
    tui.press_char('n');
    tui.render();

    // Find a status-bar hint (e.g. "Tab" or "i" or "g") and click right on it.
    let hint_rect = tui
        .app
        .mouse_areas
        .status_hints
        .iter()
        .find(|(_, label)| label == "Tab" || label == "i" || label == "g" || label == "?")
        .map(|(rect, _)| *rect)
        .expect("expected at least one status bar hint region");

    let frame = left_click(&mut tui, hint_rect.x, hint_rect.y);

    // Clicking a status-bar hint behind an open modal must NOT switch views or close the modal.
    assert_eq!(tui.app.view, AppView::Collections);
    assert!(!tui.app.help.visible);
    assert!(!tui.app.global_search_open);
    assert!(
        frame.contains("New Collection"),
        "modal popup must remain open after blocked status-bar click:\n{frame}"
    );
}

#[test]
fn library_and_collections_preserve_sort_order_while_filtering() {
    let ws = TestWorkspace::new();

    // Seed two albums sharing the word "Echo" with distinct years (1999 vs 2024)
    // and one unrelated album.
    let a1 = ws.inbox.join("echo_old");
    write_audio_file(
        &a1.join("01.mp3"),
        &TrackSpec::album_track(
            FixtureFormat::Mp3,
            "Artist",
            "Echo Old",
            "1999",
            1,
            "Track Old",
        ),
    );
    let a2 = ws.inbox.join("echo_new");
    write_audio_file(
        &a2.join("01.mp3"),
        &TrackSpec::album_track(
            FixtureFormat::Mp3,
            "Artist",
            "Echo New",
            "2024",
            1,
            "Track New",
        ),
    );
    let a3 = ws.inbox.join("other");
    write_audio_file(
        &a3.join("01.mp3"),
        &TrackSpec::album_track(FixtureFormat::Mp3, "Other", "Unrelated", "2010", 1, "Other"),
    );
    ws.run_cli_ok(&["import", a1.to_str().unwrap()]);
    ws.run_cli_ok(&["import", a2.to_str().unwrap()]);
    ws.run_cli_ok(&["import", a3.to_str().unwrap()]);

    // Seed two collections sharing "Mix" with different track counts (1 vs 2).
    {
        let conn = ws.open_db();
        let all_tracks = queries::search_tracks(&conn, &ws.music, "Track", 10).unwrap();
        assert_eq!(all_tracks.len(), 2);
        let (c_small, _) = queries::get_or_create_collection(&conn, "Mix Small").unwrap();
        let (c_big, _) = queries::get_or_create_collection(&conn, "Mix Big").unwrap();
        queries::add_track_to_collection(&conn, c_small, all_tracks[0].id).unwrap();
        queries::add_tracks_to_collection_ordered(
            &conn,
            c_big,
            &[all_tracks[0].id, all_tracks[1].id],
        )
        .unwrap();
    }

    let mut tui = TuiHarness::new(ws.open_db(), ws.settings());

    // LibraryView: filter for "Echo", then sort by Year descending.
    tui.press_char('/');
    tui.type_text("Echo");
    tui.press(KeyCode::Enter);
    flush_search_debounce(&mut tui);
    assert_eq!(tui.app.library.albums.len(), 2);

    while tui.app.library.sort != AlbumSort::Year {
        tui.press_char('s');
    }
    if tui.app.library.sort_ascending {
        tui.press_char('S');
    }
    assert_eq!(
        tui.app.library.albums.len(),
        2,
        "sort must preserve active filter"
    );
    assert_eq!(
        tui.app
            .library
            .albums
            .iter()
            .map(|a| a.title.as_str())
            .collect::<Vec<_>>(),
        vec!["Echo New", "Echo Old"]
    );

    // Flip direction to ascending: filter still active, order reverses.
    tui.press_char('S');
    assert_eq!(
        tui.app
            .library
            .albums
            .iter()
            .map(|a| a.title.as_str())
            .collect::<Vec<_>>(),
        vec!["Echo Old", "Echo New"]
    );

    // CollectionsView: filter for "Mix", then sort by TrackCount descending.
    tui.press(KeyCode::Tab);
    assert_eq!(tui.app.view, AppView::Collections);
    tui.press_char('/');
    tui.type_text("Mix");
    tui.press(KeyCode::Enter);
    flush_search_debounce(&mut tui);
    assert_eq!(tui.app.collections.collections.len(), 2);

    while tui.app.collections.sort != CollectionSort::TrackCount {
        tui.press_char('s');
    }
    if tui.app.collections.sort_ascending {
        tui.press_char('S');
    }
    assert_eq!(
        tui.app
            .collections
            .collections
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Mix Big", "Mix Small"]
    );

    tui.press_char('S');
    assert_eq!(
        tui.app
            .collections
            .collections
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Mix Small", "Mix Big"]
    );
}
