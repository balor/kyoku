//! Omarchy Linux system theme loader.
//!
//! Reads the active Omarchy color palette from disk so kyoku automatically
//! matches the desktop theme (and follows live `Super+Ctrl+T` theme switches).
//!
//! Supports both Omarchy layouts and `colors.toml` schemas:
//! - **Omarchy 4 (Quattro):** `$XDG_STATE_HOME/omarchy/current/theme/colors.toml`
//!   (default `~/.local/state/omarchy/current/theme/colors.toml`) with semantic
//!   keys (`mode`, `background`, `dark_background`, `lighter_background`,
//!   `foreground`, `accent`, `selection`, `muted`, `red`, `green`, `yellow`,
//!   `orange`, `cyan`, `blue`, `magenta`, ...).
//! - **Omarchy 3:** `$XDG_CONFIG_HOME/omarchy/current/theme/colors.toml`
//!   (default `~/.config/omarchy/current/theme/colors.toml`) with ANSI keys
//!   (`background`, `foreground`, `accent`, `selection_background`,
//!   `color0`..`color15`).
//!
//! If `colors.toml` is missing, falls back to matching `current/theme.name`
//! against kyoku's built-in themes.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use ratatui::style::Color;

use super::{KANAGAWA, KANAGAWA_LOTUS, TOKYO_NIGHT, TOKYO_NIGHT_LIGHT, Theme};

/// Lightweight snapshot of the active Omarchy theme file used to detect
/// theme changes without reparsing `colors.toml` on every TUI tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeFingerprint {
    path: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
}

/// Returns `true` when an Omarchy active theme directory is detected on Linux.
pub fn is_available() -> bool {
    cfg!(target_os = "linux") && active_theme_file(&candidate_current_dirs()).is_some()
}

/// Load the currently active Omarchy Linux system theme, if present and valid.
/// Returns `None` on non-Linux systems or when no Omarchy theme is installed.
pub fn load_system_theme() -> Option<Theme> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    load_from_candidate_dirs(&candidate_current_dirs())
}

/// Fingerprint the currently active Omarchy theme file on disk so the TUI can
/// notice live theme switches (`Super+Ctrl+T`) cheaply.
pub fn theme_fingerprint() -> Option<ThemeFingerprint> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let path = active_theme_file(&candidate_current_dirs())?;
    fingerprint_file(&path)
}

fn fingerprint_file(path: &Path) -> Option<ThemeFingerprint> {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let meta = std::fs::metadata(&canonical).ok()?;
    Some(ThemeFingerprint {
        path: canonical,
        modified: meta.modified().ok(),
        len: meta.len(),
    })
}

/// Standard Omarchy `current/` directories in priority order:
/// Omarchy 4 (`XDG_STATE_HOME`) first, then Omarchy 3 (`XDG_CONFIG_HOME`).
fn candidate_current_dirs() -> Vec<PathBuf> {
    let mut dirs_out = Vec::with_capacity(2);
    let home = dirs::home_dir();

    let state_base = std::env::var("XDG_STATE_HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".local").join("state")));
    if let Some(base) = state_base {
        dirs_out.push(base.join("omarchy").join("current"));
    }

    let config_base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".config")));
    if let Some(base) = config_base {
        let candidate = base.join("omarchy").join("current");
        if !dirs_out.contains(&candidate) {
            dirs_out.push(candidate);
        }
    }

    dirs_out
}

fn active_theme_file(candidate_dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in candidate_dirs {
        let colors = dir.join("theme").join("colors.toml");
        if colors.is_file() {
            return Some(colors);
        }
        let name = dir.join("theme.name");
        if name.is_file() {
            return Some(name);
        }
    }
    None
}

/// Try loading an Omarchy theme from an ordered list of `current/` directories.
pub fn load_from_candidate_dirs(candidate_dirs: &[PathBuf]) -> Option<Theme> {
    for dir in candidate_dirs {
        if let Some(theme) = load_from_current_dir(dir) {
            return Some(theme);
        }
    }
    None
}

/// Load a `Theme` from a single Omarchy `current/` directory.
///
/// Prefers `theme/colors.toml`, falling back to matching `theme.name` against
/// kyoku's built-in palettes if `colors.toml` is missing or unreadable.
pub fn load_from_current_dir(current_dir: &Path) -> Option<Theme> {
    let theme_dir = current_dir.join("theme");
    let colors_path = theme_dir.join("colors.toml");
    if let Ok(content) = std::fs::read_to_string(&colors_path) {
        let light_mode_hint = theme_dir.join("light.mode").exists();
        if let Some(theme) = parse_colors_toml(&content, light_mode_hint) {
            tracing::debug!("Loaded Omarchy theme from {}", colors_path.display());
            return Some(theme);
        }
        tracing::warn!(
            "Failed to parse Omarchy colors.toml at {}; trying fallback",
            colors_path.display()
        );
    }

    let name_path = current_dir.join("theme.name");
    if let Ok(name) = std::fs::read_to_string(&name_path)
        && let Some(theme) = match_builtin_by_omarchy_name(&name)
    {
        tracing::debug!(
            "Matched Omarchy theme.name '{}' to built-in theme",
            name.trim()
        );
        return Some(theme);
    }

    None
}

fn match_builtin_by_omarchy_name(raw: &str) -> Option<Theme> {
    let normalized: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c == '_' || c == ' ' { '-' } else { c })
        .collect();
    match normalized.as_str() {
        "tokyo-night" | "tokyonight" => Some(TOKYO_NIGHT),
        "tokyo-night-light" | "tokyonight-light" | "tokyo-night-day" => Some(TOKYO_NIGHT_LIGHT),
        "kanagawa" | "kanagawa-wave" | "kanagawa-dragon" => Some(KANAGAWA),
        "kanagawa-lotus" => Some(KANAGAWA_LOTUS),
        _ => None,
    }
}

/// Parse an Omarchy `colors.toml` document (either Omarchy 4 semantic format or
/// Omarchy 3 legacy ANSI format) into a kyoku `Theme`.
pub fn parse_colors_toml(content: &str, light_mode_hint: bool) -> Option<Theme> {
    let table: toml::Table = toml::from_str(content).ok()?;

    let bg = first_rgb(&table, &["background", "color0"])?;
    let fg = first_rgb(&table, &["foreground", "color7"])?;

    let is_light = match table.get("mode").and_then(|v| v.as_str()) {
        Some(m) if m.eq_ignore_ascii_case("light") => true,
        Some(m) if m.eq_ignore_ascii_case("dark") => false,
        _ => light_mode_hint || relative_luminance(bg) > 0.35,
    };

    let fallback = if is_light {
        TOKYO_NIGHT_LIGHT
    } else {
        TOKYO_NIGHT
    };

    let accent = first_rgb(
        &table,
        &["accent", "blue", "color4", "bright_blue", "color12"],
    )
    .unwrap_or(fg);

    let accent_alt = [
        "magenta",
        "color5",
        "bright_magenta",
        "color13",
        "cyan",
        "color6",
    ]
    .into_iter()
    .filter_map(|k| get_rgb(&table, k))
    .find(|&c| c != accent)
    .unwrap_or_else(|| mix_rgb(accent, fg, 0.25));

    let bg_alt = if is_light {
        first_rgb(&table, &["lighter_background"])
            .filter(|&c| c != bg)
            .unwrap_or_else(|| mix_rgb(bg, (0xff, 0xff, 0xff), 0.28))
    } else {
        first_rgb(&table, &["dark_background", "darker_background"])
            .filter(|&c| c != bg)
            .unwrap_or_else(|| mix_rgb(bg, (0x00, 0x00, 0x00), 0.18))
    };

    let bg_highlight = if is_light {
        first_rgb(&table, &["dark_background"])
            .filter(|&c| c != bg)
            .unwrap_or_else(|| mix_rgb(bg, fg, 0.08))
    } else {
        first_rgb(&table, &["lighter_background"])
            .filter(|&c| c != bg)
            .unwrap_or_else(|| mix_rgb(bg, fg, 0.10))
    };

    // Kyoku renders selected rows using `fg` text over `bg_selected` rather
    // than swapping to `selection_foreground`. Guard against themes whose
    // `selection_background` is equal/close to `fg` (e.g. inverted monochrome
    // palettes) so selected text always stays legible.
    let bg_selected = first_rgb(&table, &["selection", "selection_background"])
        .filter(|&sel| sel != bg && contrast_ratio(sel, fg) >= 2.2)
        .unwrap_or_else(|| mix_rgb(bg, accent, 0.28));

    let fg_dim = if is_light {
        first_rgb(&table, &["light_foreground"]).unwrap_or_else(|| mix_rgb(fg, bg, 0.18))
    } else {
        first_rgb(&table, &["dark_foreground"]).unwrap_or_else(|| mix_rgb(fg, bg, 0.18))
    };

    let muted_candidate = first_rgb(&table, &["muted", "color8"]);
    let fg_muted = muted_candidate
        .filter(|&c| contrast_ratio(c, bg) >= 1.8 && contrast_ratio(c, fg) >= 1.2)
        .unwrap_or_else(|| mix_rgb(fg, bg, 0.45));

    let border = muted_candidate
        .filter(|&c| {
            let ratio = contrast_ratio(c, bg);
            (1.2..=3.2).contains(&ratio)
        })
        .map(|c| mix_rgb(bg, c, 0.72))
        .unwrap_or_else(|| mix_rgb(bg, fg, 0.22));

    let green = first_rgb(&table, &["green", "color2", "bright_green", "color10"])
        .unwrap_or_else(|| color_to_rgb(fallback.green));
    let yellow = first_rgb(&table, &["yellow", "color3", "bright_yellow", "color11"])
        .unwrap_or_else(|| color_to_rgb(fallback.yellow));
    let red = first_rgb(&table, &["red", "color1", "bright_red", "color9"])
        .unwrap_or_else(|| color_to_rgb(fallback.red));
    let cyan = first_rgb(&table, &["cyan", "color6", "bright_cyan", "color14"])
        .unwrap_or_else(|| color_to_rgb(fallback.cyan));
    let orange =
        first_rgb(&table, &["orange", "brown"]).unwrap_or_else(|| mix_rgb(red, yellow, 0.5));

    Some(Theme {
        bg: rgb(bg),
        bg_alt: rgb(bg_alt),
        bg_highlight: rgb(bg_highlight),
        bg_selected: rgb(bg_selected),
        border: rgb(border),
        border_bright: rgb(accent),
        fg: rgb(fg),
        fg_dim: rgb(fg_dim),
        fg_muted: rgb(fg_muted),
        accent: rgb(accent),
        accent_alt: rgb(accent_alt),
        green: rgb(green),
        yellow: rgb(yellow),
        red: rgb(red),
        cyan: rgb(cyan),
        orange: rgb(orange),
    })
}

fn first_rgb(table: &toml::Table, keys: &[&str]) -> Option<(u8, u8, u8)> {
    keys.iter().find_map(|k| get_rgb(table, k))
}

fn get_rgb(table: &toml::Table, key: &str) -> Option<(u8, u8, u8)> {
    table
        .get(key)
        .and_then(|v| v.as_str())
        .and_then(parse_hex_rgb)
}

fn parse_hex_rgb(raw: &str) -> Option<(u8, u8, u8)> {
    let s = raw.trim();
    let hex = s
        .strip_prefix('#')
        .or_else(|| s.strip_prefix("0x"))
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);

    match hex.len() {
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some((r, g, b))
        }
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()?;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()?;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()?;
            Some((r * 17, g * 17, b * 17))
        }
        _ => None,
    }
}

fn rgb((r, g, b): (u8, u8, u8)) -> Color {
    Color::Rgb(r, g, b)
}

fn color_to_rgb(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => (0x80, 0x80, 0x80),
    }
}

/// Linear blend from `a` toward `b` by `t` in `0.0..=1.0`.
fn mix_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let blend = |x: u8, y: u8| -> u8 { ((x as f32) * (1.0 - t) + (y as f32) * t).round() as u8 };
    (blend(a.0, b.0), blend(a.1, b.1), blend(a.2, b.2))
}

/// WCAG 2.1 relative luminance in `0.0..=1.0`.
fn relative_luminance((r, g, b): (u8, u8, u8)) -> f32 {
    let linearize = |c: u8| -> f32 {
        let s = (c as f32) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linearize(r) + 0.7152 * linearize(g) + 0.0722 * linearize(b)
}

/// WCAG 2.1 contrast ratio in `1.0..=21.0`.
fn contrast_ratio(a: (u8, u8, u8), b: (u8, u8, u8)) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn parses_omarchy_4_semantic_dark_palette() {
        let toml = r##"
mode = "dark"
accent = "#89b4fa"
selection = "#45475a"
muted = "#6c7086"
background = "#1e1e2e"
dark_background = "#181825"
lighter_background = "#313244"
foreground = "#cdd6f4"
dark_foreground = "#bac2de"
red = "#f38ba8"
yellow = "#f9e2af"
orange = "#fab387"
green = "#a6e3a1"
cyan = "#94e2d5"
blue = "#89b4fa"
magenta = "#cba6f7"
"##;
        let theme = parse_colors_toml(toml, false).expect("valid Omarchy 4 theme");
        assert_eq!(theme.bg, Color::Rgb(0x1e, 0x1e, 0x2e));
        assert_eq!(theme.bg_alt, Color::Rgb(0x18, 0x18, 0x25));
        assert_eq!(theme.bg_highlight, Color::Rgb(0x31, 0x32, 0x44));
        assert_eq!(theme.bg_selected, Color::Rgb(0x45, 0x47, 0x5a));
        assert_eq!(theme.fg, Color::Rgb(0xcd, 0xd6, 0xf4));
        assert_eq!(theme.fg_dim, Color::Rgb(0xba, 0xc2, 0xde));
        assert_eq!(theme.fg_muted, Color::Rgb(0x6c, 0x70, 0x86));
        assert_eq!(theme.accent, Color::Rgb(0x89, 0xb4, 0xfa));
        assert_eq!(theme.accent_alt, Color::Rgb(0xcb, 0xa6, 0xf7));
        assert_eq!(theme.border_bright, Color::Rgb(0x89, 0xb4, 0xfa));
        assert_eq!(theme.green, Color::Rgb(0xa6, 0xe3, 0xa1));
        assert_eq!(theme.yellow, Color::Rgb(0xf9, 0xe2, 0xaf));
        assert_eq!(theme.red, Color::Rgb(0xf3, 0x8b, 0xa8));
        assert_eq!(theme.cyan, Color::Rgb(0x94, 0xe2, 0xd5));
        assert_eq!(theme.orange, Color::Rgb(0xfa, 0xb3, 0x87));
    }

    #[test]
    fn parses_omarchy_4_semantic_light_palette() {
        let toml = r##"
mode = "light"
accent = "#1e66f5"
selection = "#acb0be"
muted = "#8c8fa1"
background = "#eff1f5"
dark_background = "#dce0e8"
lighter_background = "#ffffff"
foreground = "#4c4f69"
light_foreground = "#6c6f85"
red = "#d20f39"
yellow = "#df8e1d"
orange = "#fe640b"
green = "#40a02b"
cyan = "#179299"
blue = "#1e66f5"
magenta = "#8839ef"
"##;
        let theme = parse_colors_toml(toml, false).expect("valid light theme");
        assert_eq!(theme.bg, Color::Rgb(0xef, 0xf1, 0xf5));
        assert_eq!(theme.bg_alt, Color::Rgb(0xff, 0xff, 0xff));
        assert_eq!(theme.bg_highlight, Color::Rgb(0xdc, 0xe0, 0xe8));
        assert_eq!(theme.bg_selected, Color::Rgb(0xac, 0xb0, 0xbe));
        assert_eq!(theme.fg, Color::Rgb(0x4c, 0x4f, 0x69));
        assert_eq!(theme.fg_dim, Color::Rgb(0x6c, 0x6f, 0x85));
        assert_eq!(theme.accent, Color::Rgb(0x1e, 0x66, 0xf5));
        assert_eq!(theme.accent_alt, Color::Rgb(0x88, 0x39, 0xef));
    }

    #[test]
    fn parses_omarchy_3_legacy_ansi_palette() {
        // Gruvbox-style Omarchy 3 colors.toml
        let toml = r##"
accent = "#d79921"
cursor = "#ebdbb2"
foreground = "#ebdbb2"
background = "#282828"
selection_foreground = "#282828"
selection_background = "#504945"

color0 = "#282828"
color1 = "#cc241d"
color2 = "#98971a"
color3 = "#d79921"
color4 = "#458588"
color5 = "#b16286"
color6 = "#689d6a"
color7 = "#a89984"
color8 = "#928374"
color9 = "#fb4934"
color10 = "#b8bb26"
color11 = "#fabd2f"
color12 = "#83a598"
color13 = "#d3869b"
color14 = "#8ec07c"
color15 = "#ebdbb2"
"##;
        let theme = parse_colors_toml(toml, false).expect("valid Omarchy 3 theme");
        assert_eq!(theme.bg, Color::Rgb(0x28, 0x28, 0x28));
        assert_eq!(theme.fg, Color::Rgb(0xeb, 0xdb, 0xb2));
        assert_eq!(theme.bg_selected, Color::Rgb(0x50, 0x49, 0x45));
        assert_eq!(theme.accent, Color::Rgb(0xd7, 0x99, 0x21));
        assert_eq!(theme.accent_alt, Color::Rgb(0xb1, 0x62, 0x86));
        assert_eq!(theme.red, Color::Rgb(0xcc, 0x24, 0x1d));
        assert_eq!(theme.green, Color::Rgb(0x98, 0x97, 0x1a));
        assert_eq!(theme.yellow, Color::Rgb(0xd7, 0x99, 0x21));
        assert_eq!(theme.cyan, Color::Rgb(0x68, 0x9d, 0x6a));
        // Orange is derived by blending red + yellow when absent from ANSI keys
        assert_eq!(theme.orange, Color::Rgb(0xd2, 0x5f, 0x1f));
        // Derived backgrounds remain distinct from base bg
        assert_ne!(theme.bg_alt, theme.bg);
        assert_ne!(theme.bg_highlight, theme.bg);
    }

    #[test]
    fn unreadable_selection_background_falls_back_to_readable_tint() {
        // Monochrome theme where selection_background == foreground (relies on
        // inverted selection_foreground in terminals, which kyoku does not use).
        let toml = r##"
background = "#121212"
foreground = "#eaeaea"
accent = "#6699cc"
selection_background = "#eaeaea"
"##;
        let theme = parse_colors_toml(toml, false).unwrap();
        let bg_sel = color_to_rgb(theme.bg_selected);
        let fg = color_to_rgb(theme.fg);
        assert!(
            contrast_ratio(bg_sel, fg) >= 3.0,
            "expected readable contrast between fg and bg_selected, got {}",
            contrast_ratio(bg_sel, fg)
        );
    }

    #[test]
    fn prefers_state_dir_over_config_dir() {
        let tmp = TempDir::new().unwrap();
        let state_current = tmp.path().join("state/omarchy/current");
        let config_current = tmp.path().join("config/omarchy/current");
        std::fs::create_dir_all(state_current.join("theme")).unwrap();
        std::fs::create_dir_all(config_current.join("theme")).unwrap();

        std::fs::write(
            state_current.join("theme/colors.toml"),
            "background = \"#111111\"\nforeground = \"#eeeeee\"\naccent = \"#ff0000\"\n",
        )
        .unwrap();
        std::fs::write(
            config_current.join("theme/colors.toml"),
            "background = \"#222222\"\nforeground = \"#dddddd\"\naccent = \"#0000ff\"\n",
        )
        .unwrap();

        let theme = load_from_candidate_dirs(&[state_current, config_current]).unwrap();
        assert_eq!(theme.accent, Color::Rgb(0xff, 0x00, 0x00));
    }

    #[test]
    fn falls_back_to_theme_name_when_colors_toml_missing() {
        let tmp = TempDir::new().unwrap();
        let current = tmp.path().join("current");
        std::fs::create_dir_all(&current).unwrap();
        std::fs::write(current.join("theme.name"), "kanagawa\n").unwrap();

        let theme = load_from_current_dir(&current).unwrap();
        assert_eq!(theme, KANAGAWA);
    }

    #[test]
    fn rejects_malformed_or_incomplete_colors_toml() {
        assert!(parse_colors_toml("not valid toml {{{", false).is_none());
        assert!(parse_colors_toml("accent = \"#ffffff\"\n", false).is_none());
        assert!(
            parse_colors_toml("background = \"not-a-hex\"\nforeground = \"#fff\"\n", false)
                .is_none()
        );
    }

    #[test]
    fn parses_hex_variants() {
        assert_eq!(parse_hex_rgb("#1a2b3c"), Some((0x1a, 0x2b, 0x3c)));
        assert_eq!(parse_hex_rgb("1A2B3C"), Some((0x1a, 0x2b, 0x3c)));
        assert_eq!(parse_hex_rgb("0x1a2b3c"), Some((0x1a, 0x2b, 0x3c)));
        assert_eq!(parse_hex_rgb("#abc"), Some((0xaa, 0xbb, 0xcc)));
        assert_eq!(parse_hex_rgb(" #ff00aa "), Some((0xff, 0x00, 0xaa)));
        assert_eq!(parse_hex_rgb("#12345"), None);
        assert_eq!(parse_hex_rgb("#gggggg"), None);
    }

    #[test]
    fn ignores_unknown_non_string_keys_in_colors_toml() {
        let toml = r##"
version = 4
opacity = 0.95
background = "#1a1b26"
foreground = "#c0caf5"
[extra]
nested = true
"##;
        let theme = parse_colors_toml(toml, false).unwrap();
        assert_eq!(theme.bg, Color::Rgb(0x1a, 0x1b, 0x26));
        assert_eq!(theme.fg, Color::Rgb(0xc0, 0xca, 0xf5));
    }

    #[test]
    fn light_mode_marker_file_hints_light_palette() {
        let tmp = TempDir::new().unwrap();
        let current = tmp.path().join("current");
        let theme_dir = current.join("theme");
        std::fs::create_dir_all(&theme_dir).unwrap();
        std::fs::write(theme_dir.join("light.mode"), "").unwrap();
        // Mid-tone background where luminance alone is below threshold, so
        // `light.mode` flips derivation to light mode (lighter bg_alt).
        std::fs::write(
            theme_dir.join("colors.toml"),
            "background = \"#888888\"\nforeground = \"#111111\"\n",
        )
        .unwrap();

        let theme = load_from_current_dir(&current).unwrap();
        let (r_alt, _, _) = color_to_rgb(theme.bg_alt);
        let (r_bg, _, _) = color_to_rgb(theme.bg);
        assert!(r_alt > r_bg, "light mode should produce lighter bg_alt");
    }

    #[cfg(unix)]
    #[test]
    fn fingerprint_detects_symlink_theme_switch() {
        use std::os::unix::fs::symlink;

        let tmp = TempDir::new().unwrap();
        let theme_a = tmp.path().join("themes/a");
        let theme_b = tmp.path().join("themes/b");
        let current = tmp.path().join("current");
        std::fs::create_dir_all(&theme_a).unwrap();
        std::fs::create_dir_all(&theme_b).unwrap();
        std::fs::create_dir_all(&current).unwrap();

        let body_a = "background = \"#111111\"\nforeground = \"#eeeeee\"\naccent = \"#ff0000\"\n";
        let body_b = "background = \"#222222\"\nforeground = \"#dddddd\"\naccent = \"#00ff00\"\n";
        std::fs::write(theme_a.join("colors.toml"), body_a).unwrap();
        std::fs::write(theme_b.join("colors.toml"), body_b).unwrap();

        let link = current.join("theme");
        symlink(&theme_a, &link).unwrap();
        let fp_a = fingerprint_file(&link.join("colors.toml")).unwrap();
        let loaded_a = load_from_current_dir(&current).unwrap();

        std::fs::remove_file(&link).unwrap();
        symlink(&theme_b, &link).unwrap();
        let fp_b = fingerprint_file(&link.join("colors.toml")).unwrap();
        let loaded_b = load_from_current_dir(&current).unwrap();

        assert_ne!(fp_a, fp_b);
        assert_eq!(loaded_a.accent, Color::Rgb(0xff, 0x00, 0x00));
        assert_eq!(loaded_b.accent, Color::Rgb(0x00, 0xff, 0x00));
    }
}
