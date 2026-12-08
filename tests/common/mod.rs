//! Shared harness for end-to-end library build & edit tests.
//!
//! Provides:
//! - [`TestWorkspace`]: isolated temp `inbox/`, `music/`, `data/library.db`, and
//!   `config.toml`, plus a runner for the real compiled `kyoku` CLI binary.
//! - [`TrackSpec`] / [`write_audio_file`]: builds real MP3/FLAC/OGG files with
//!   arbitrary metadata by cloning checked-in audio fixtures and rewriting
//!   their tags through `kyoku::core::tagger::write_tags`.
//! - [`TuiHarness`]: drives the real `kyoku::tui::app::App` headlessly with
//!   synthetic `crossterm` key events and renders frames onto ratatui's
//!   `TestBackend` so every UI state transition and render path is exercised.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use lofty::tag::ItemKey;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use rusqlite::Connection;

use kyoku::config::Settings;
use kyoku::core::tagger::{self, TagChanges, TagValue};
use kyoku::db;
use kyoku::tui::app::App;
use kyoku::tui::themes;

pub fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample_library")
}

#[derive(Debug, Clone, Copy)]
pub enum FixtureFormat {
    Mp3,
    Flac,
    Ogg,
}

impl FixtureFormat {
    fn source_filename(self) -> &'static str {
        match self {
            FixtureFormat::Mp3 => "tagged.mp3",
            FixtureFormat::Flac => "tagged.flac",
            FixtureFormat::Ogg => "tagged.ogg",
        }
    }
}

/// Specification for synthesizing a real tagged audio file on disk.
#[derive(Debug, Clone)]
pub struct TrackSpec<'a> {
    pub format: FixtureFormat,
    pub title: Option<&'a str>,
    pub artist: Option<&'a str>,
    pub album: Option<&'a str>,
    pub album_artist: Option<&'a str>,
    pub year: Option<&'a str>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub genre: Option<&'a str>,
    pub comment: Option<&'a str>,
}

impl<'a> TrackSpec<'a> {
    pub fn album_track(
        format: FixtureFormat,
        album_artist: &'a str,
        album: &'a str,
        year: &'a str,
        track_number: u32,
        title: &'a str,
    ) -> Self {
        Self {
            format,
            title: Some(title),
            artist: Some(album_artist),
            album: Some(album),
            album_artist: Some(album_artist),
            year: Some(year),
            track_number: Some(track_number),
            disc_number: Some(1),
            genre: Some("Electronic"),
            comment: None,
        }
    }

    pub fn loose(format: FixtureFormat, artist: &'a str, title: &'a str) -> Self {
        Self {
            format,
            title: Some(title),
            artist: Some(artist),
            album: None,
            album_artist: None,
            year: None,
            track_number: None,
            disc_number: None,
            genre: None,
            comment: None,
        }
    }
}

/// Create a real audio file at `dest` (creating parent dirs) by copying a real
/// audio fixture and writing the requested tags with `tagger::write_tags`.
pub fn write_audio_file(dest: &Path, spec: &TrackSpec<'_>) -> PathBuf {
    let src = fixtures_dir().join(spec.format.source_filename());
    assert!(
        src.exists(),
        "missing audio fixture {} — see tests/fixtures/README.md",
        src.display()
    );
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::copy(&src, dest).unwrap();

    // Clear all inherited fixture tags first so every field reflects `spec` cleanly.
    let mut changes = TagChanges {
        unset: vec![
            ItemKey::TrackTitle,
            ItemKey::TrackArtist,
            ItemKey::AlbumTitle,
            ItemKey::AlbumArtist,
            ItemKey::Year,
            ItemKey::RecordingDate,
            ItemKey::ReleaseDate,
            ItemKey::TrackNumber,
            ItemKey::TrackTotal,
            ItemKey::DiscNumber,
            ItemKey::DiscTotal,
            ItemKey::Genre,
            ItemKey::Comment,
        ],
        set: Vec::new(),
    };

    let mut push_opt = |key: ItemKey, val: Option<&str>| {
        if let Some(v) = val {
            changes.set.push((key, TagValue::Text(v.to_string())));
        }
    };
    push_opt(ItemKey::TrackTitle, spec.title);
    push_opt(ItemKey::TrackArtist, spec.artist);
    push_opt(ItemKey::AlbumTitle, spec.album);
    push_opt(ItemKey::AlbumArtist, spec.album_artist);
    // RecordingDate maps to TDRC in ID3v2.4 (MP3) and DATE in Vorbis/FLAC,
    // whereas ItemKey::Year is dropped by lofty's ID3v2.4 writer.
    push_opt(ItemKey::RecordingDate, spec.year);
    push_opt(ItemKey::Genre, spec.genre);
    push_opt(ItemKey::Comment, spec.comment);
    if let Some(n) = spec.track_number {
        changes
            .set
            .push((ItemKey::TrackNumber, TagValue::Text(n.to_string())));
    }
    if let Some(d) = spec.disc_number {
        changes
            .set
            .push((ItemKey::DiscNumber, TagValue::Text(d.to_string())));
    }

    tagger::write_tags(dest, &changes).expect("write_audio_file tagger::write_tags should succeed");
    dest.to_path_buf()
}

/// Write a tiny valid 1x1 JPEG-like placeholder cover image (non-empty bytes).
pub fn write_dummy_cover(dest: &Path) -> PathBuf {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    // Minimal 1x1 RGB PNG via the `image` crate (already a dependency) so it is
    // even a real valid image if anything inspects it.
    std::fs::write(
        dest,
        b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00\xff\xd9",
    )
    .unwrap();
    dest.to_path_buf()
}

/// Self-contained temporary workspace for CLI and TUI E2E tests.
pub struct TestWorkspace {
    pub tmp: tempfile::TempDir,
    pub inbox: PathBuf,
    pub music: PathBuf,
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
}

impl TestWorkspace {
    pub fn new() -> Self {
        let tmp = tempfile::TempDir::new().unwrap();
        let inbox = tmp.path().join("inbox");
        let music = tmp.path().join("music");
        let data_dir = tmp.path().join("data");
        let config_path = tmp.path().join("config.toml");

        std::fs::create_dir_all(&inbox).unwrap();
        std::fs::create_dir_all(&music).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();

        let ws = Self {
            tmp,
            inbox,
            music,
            data_dir,
            config_path,
        };
        ws.write_config(&ws.settings());
        ws
    }

    pub fn settings(&self) -> Settings {
        let mut s = Settings::default();
        s.library.music_dir = self.music.clone();
        s.library.inbox_dirs = vec![self.inbox.clone()];
        s.library.data_dir = self.data_dir.clone();
        s
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join(kyoku::config::paths::DATABASE_FILENAME)
    }

    pub fn open_db(&self) -> Connection {
        db::open_database(self.db_path(), &self.music).expect("open workspace DB")
    }

    /// Serialize `settings` to the workspace's `config.toml` for the compiled `kyoku` CLI.
    pub fn write_config(&self, settings: &Settings) {
        let content = toml::to_string_pretty(settings).expect("serialize Settings to TOML");
        std::fs::write(&self.config_path, content).unwrap();
    }

    /// Run the real compiled `kyoku` binary with `--config <workspace config>`
    /// and isolated XDG directories inside this workspace's temp dir so tests
    /// never read or write the host user's `~/.cache` or `~/.config`.
    pub fn run_cli(&self, args: &[&str]) -> Output {
        let xdg_cache = self.tmp.path().join("xdg_cache");
        let xdg_config = self.tmp.path().join("xdg_config");
        let xdg_data = self.tmp.path().join("xdg_data");
        std::fs::create_dir_all(&xdg_cache).unwrap();
        std::fs::create_dir_all(&xdg_config).unwrap();
        std::fs::create_dir_all(&xdg_data).unwrap();

        Command::new(env!("CARGO_BIN_EXE_kyoku"))
            .env("XDG_CACHE_HOME", &xdg_cache)
            .env("XDG_CONFIG_HOME", &xdg_config)
            .env("XDG_DATA_HOME", &xdg_data)
            .arg("--config")
            .arg(&self.config_path)
            .args(args)
            .output()
            .expect("failed to execute kyoku binary")
    }

    /// Run the real `kyoku` binary and assert exit code 0, returning stdout.
    pub fn run_cli_ok(&self, args: &[&str]) -> String {
        let out = self.run_cli(args);
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(
            out.status.success(),
            "kyoku {:?} failed (status {:?})\n--- stdout ---\n{}\n--- stderr ---\n{}",
            args,
            out.status,
            stdout,
            stderr
        );
        stdout
    }
}

/// Headless TUI driver combining the real `App` with ratatui's `TestBackend`.
pub struct TuiHarness {
    pub app: App,
    pub terminal: Terminal<TestBackend>,
}

impl TuiHarness {
    pub fn new(conn: Connection, settings: Settings) -> Self {
        let app = App::new_headless(conn, settings, themes::theme_by_name("catppuccin"));
        let backend = TestBackend::new(120, 36);
        let terminal = Terminal::new(backend).unwrap();
        let mut h = Self { app, terminal };
        h.render();
        h
    }

    pub fn render(&mut self) -> String {
        let app = &mut self.app;
        self.terminal.draw(|frame| app.render(frame)).unwrap();
        buffer_to_string(self.terminal.backend().buffer())
    }

    pub fn press(&mut self, code: KeyCode) {
        self.press_mod(code, KeyModifiers::NONE);
    }

    pub fn press_mod(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        let key = KeyEvent::new(code, modifiers);
        self.app.handle_event(Event::Key(key));
        self.render();
    }

    pub fn press_char(&mut self, c: char) {
        self.press(KeyCode::Char(c));
    }

    pub fn press_ctrl(&mut self, c: char) {
        self.press_mod(KeyCode::Char(c), KeyModifiers::CONTROL);
    }

    pub fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.press_char(c);
        }
    }

    /// Clear an active text input by sending Backspace `count` times.
    pub fn backspace(&mut self, count: usize) {
        for _ in 0..count {
            self.press(KeyCode::Backspace);
        }
    }

    /// Replace the value of the currently selected frame in `EditorView` by
    /// pressing Enter, clearing the existing text, typing `new_val`, and
    /// pressing Enter to commit the field edit.
    pub fn editor_replace_field(&mut self, field_name: &str, new_val: &str) {
        let idx = self
            .app
            .editor
            .frames
            .iter()
            .position(|f| f.display_name == field_name)
            .unwrap_or_else(|| {
                let names: Vec<&str> = self
                    .app
                    .editor
                    .frames
                    .iter()
                    .map(|f| f.display_name.as_str())
                    .collect();
                panic!(
                    "editor field {:?} not found; available: {:?}",
                    field_name, names
                );
            });

        // Navigate via real Down/Up keys so scrolling & cursor logic run too.
        while self.app.editor.selected < idx {
            self.press(KeyCode::Down);
        }
        while self.app.editor.selected > idx {
            self.press(KeyCode::Up);
        }
        assert_eq!(self.app.editor.selected, idx);

        self.press(KeyCode::Enter);
        assert!(self.app.editor.is_editing(), "Enter should enter edit mode");

        let old_chars = self.app.editor.input.value.chars().count();
        self.backspace(old_chars);
        self.type_text(new_val);
        self.press(KeyCode::Enter);
        assert!(
            !self.app.editor.is_editing(),
            "Enter should commit inline edit"
        );
    }
}

fn buffer_to_string(buf: &ratatui::buffer::Buffer) -> String {
    use unicode_width::UnicodeWidthStr;

    let area = buf.area;
    let mut lines = Vec::with_capacity(area.height as usize);
    for y in area.y..area.bottom() {
        let mut line = String::with_capacity(area.width as usize);
        let mut x = area.x;
        while x < area.right() {
            let sym = buf[(x, y)].symbol();
            line.push_str(sym);
            let w = sym.width().max(1) as u16;
            x = x.saturating_add(w);
        }
        lines.push(line.trim_end().to_string());
    }
    lines.join("\n")
}
