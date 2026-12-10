pub mod omarchy;

use ratatui::style::Color;

use crate::config::settings::UiSettings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    // Backgrounds
    pub bg: Color,
    pub bg_alt: Color,
    pub bg_highlight: Color,
    pub bg_selected: Color,

    // Borders
    pub border: Color,
    pub border_bright: Color,

    // Text
    pub fg: Color,
    pub fg_dim: Color,
    pub fg_muted: Color,

    // Semantic colors
    pub accent: Color,
    pub accent_alt: Color,
    pub green: Color,
    pub yellow: Color,
    pub red: Color,
    pub cyan: Color,
    pub orange: Color,
}

pub const TOKYO_NIGHT: Theme = Theme {
    bg: Color::Rgb(0x1a, 0x1b, 0x26),
    bg_alt: Color::Rgb(0x16, 0x16, 0x1e),
    bg_highlight: Color::Rgb(0x29, 0x2e, 0x42),
    bg_selected: Color::Rgb(0x33, 0x46, 0x7c),
    border: Color::Rgb(0x3b, 0x40, 0x48),
    border_bright: Color::Rgb(0x7a, 0xa2, 0xf7),
    fg: Color::Rgb(0xc0, 0xca, 0xf5),
    fg_dim: Color::Rgb(0xa9, 0xb1, 0xd6),
    fg_muted: Color::Rgb(0x56, 0x5f, 0x89),
    accent: Color::Rgb(0x7a, 0xa2, 0xf7),
    accent_alt: Color::Rgb(0xbb, 0x9a, 0xf7),
    green: Color::Rgb(0x9e, 0xce, 0x6a),
    yellow: Color::Rgb(0xe0, 0xaf, 0x68),
    red: Color::Rgb(0xf7, 0x76, 0x8e),
    cyan: Color::Rgb(0x7d, 0xcf, 0xff),
    orange: Color::Rgb(0xff, 0x9e, 0x64),
};

pub const TOKYO_NIGHT_LIGHT: Theme = Theme {
    bg: Color::Rgb(0xd5, 0xd6, 0xdb),
    bg_alt: Color::Rgb(0xe1, 0xe2, 0xe7),
    bg_highlight: Color::Rgb(0xc4, 0xc8, 0xda),
    bg_selected: Color::Rgb(0x99, 0xa7, 0xdf),
    border: Color::Rgb(0xa8, 0xae, 0xc1),
    border_bright: Color::Rgb(0x34, 0x54, 0x8a),
    fg: Color::Rgb(0x34, 0x3b, 0x58),
    fg_dim: Color::Rgb(0x4c, 0x50, 0x5e),
    fg_muted: Color::Rgb(0x8c, 0x91, 0xa5),
    accent: Color::Rgb(0x34, 0x54, 0x8a),
    accent_alt: Color::Rgb(0x78, 0x47, 0xbd),
    green: Color::Rgb(0x48, 0x7e, 0x02),
    yellow: Color::Rgb(0x8f, 0x5e, 0x15),
    red: Color::Rgb(0x8c, 0x43, 0x51),
    cyan: Color::Rgb(0x00, 0x6a, 0x83),
    orange: Color::Rgb(0xb1, 0x5c, 0x00),
};

pub const KANAGAWA: Theme = Theme {
    bg: Color::Rgb(0x1f, 0x1f, 0x28),
    bg_alt: Color::Rgb(0x16, 0x16, 0x1d),
    bg_highlight: Color::Rgb(0x2a, 0x2a, 0x37),
    bg_selected: Color::Rgb(0x36, 0x36, 0x46),
    border: Color::Rgb(0x54, 0x54, 0x6d),
    border_bright: Color::Rgb(0x7e, 0x9c, 0xd8),
    fg: Color::Rgb(0xdc, 0xd7, 0xba),
    fg_dim: Color::Rgb(0xc8, 0xc0, 0x93),
    fg_muted: Color::Rgb(0x72, 0x73, 0x69),
    accent: Color::Rgb(0x7e, 0x9c, 0xd8),
    accent_alt: Color::Rgb(0x95, 0x7f, 0xb8),
    green: Color::Rgb(0x76, 0x94, 0x6a),
    yellow: Color::Rgb(0xc0, 0xa3, 0x6e),
    red: Color::Rgb(0xc3, 0x40, 0x43),
    cyan: Color::Rgb(0x6a, 0x95, 0x89),
    orange: Color::Rgb(0xff, 0xa0, 0x66),
};

pub const KANAGAWA_LOTUS: Theme = Theme {
    bg: Color::Rgb(0xf2, 0xec, 0xbc),
    bg_alt: Color::Rgb(0xe7, 0xdf, 0xa8),
    bg_highlight: Color::Rgb(0xd9, 0xd2, 0x9b),
    bg_selected: Color::Rgb(0xc9, 0xc2, 0x8b),
    border: Color::Rgb(0x8a, 0x83, 0x80),
    border_bright: Color::Rgb(0x4d, 0x69, 0x9b),
    fg: Color::Rgb(0x54, 0x54, 0x64),
    fg_dim: Color::Rgb(0x71, 0x6e, 0x61),
    fg_muted: Color::Rgb(0x8a, 0x83, 0x80),
    accent: Color::Rgb(0x4d, 0x69, 0x9b),
    accent_alt: Color::Rgb(0x62, 0x4c, 0x83),
    green: Color::Rgb(0x6f, 0x89, 0x4e),
    yellow: Color::Rgb(0x77, 0x71, 0x3f),
    red: Color::Rgb(0xc8, 0x46, 0x48),
    cyan: Color::Rgb(0x59, 0x7b, 0x75),
    orange: Color::Rgb(0xcc, 0x69, 0x0e),
};

/// Resolve a built-in theme name without probing the system environment.
pub fn builtin_theme_by_name(name: &str) -> Theme {
    match name.trim().to_ascii_lowercase().as_str() {
        "tokyo-night-light" => TOKYO_NIGHT_LIGHT,
        "kanagawa" => KANAGAWA,
        "kanagawa-lotus" => KANAGAWA_LOTUS,
        _ => TOKYO_NIGHT,
    }
}

/// Returns `true` when the user configured kyoku to follow the Omarchy Linux
/// system theme (either via `ui.omarchy_theme = true` or `ui.theme = "omarchy"`).
pub fn uses_omarchy_theme(ui: &UiSettings) -> bool {
    ui.omarchy_theme
        || ui.theme.eq_ignore_ascii_case("omarchy")
        || ui.theme.eq_ignore_ascii_case("auto")
}

/// Resolve the active theme from a theme name alone. `"omarchy"` and `"auto"`
/// read the Omarchy system theme when available and fall back to Tokyo Night.
pub fn theme_by_name(name: &str) -> Theme {
    if name.eq_ignore_ascii_case("omarchy") || name.eq_ignore_ascii_case("auto") {
        omarchy::load_system_theme().unwrap_or(TOKYO_NIGHT)
    } else {
        builtin_theme_by_name(name)
    }
}

/// Resolve the active theme from `[ui]` settings. When `ui.omarchy_theme` is
/// enabled (or `ui.theme` is `"omarchy"` / `"auto"`), loads the Omarchy Linux
/// system theme if present and falls back to `ui.theme` (or Tokyo Night).
pub fn resolve_theme(ui: &UiSettings) -> Theme {
    resolve_theme_with_loader(ui, omarchy::load_system_theme)
}

fn resolve_theme_with_loader(
    ui: &UiSettings,
    load_omarchy: impl FnOnce() -> Option<Theme>,
) -> Theme {
    if uses_omarchy_theme(ui)
        && let Some(system_theme) = load_omarchy()
    {
        return system_theme;
    }
    builtin_theme_by_name(&ui.theme)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_theme_uses_omarchy_when_flag_enabled_and_available() {
        let ui = UiSettings {
            theme: "kanagawa".to_string(),
            omarchy_theme: true,
            ..UiSettings::default()
        };
        let resolved = resolve_theme_with_loader(&ui, || Some(KANAGAWA_LOTUS));
        assert_eq!(resolved, KANAGAWA_LOTUS);
    }

    #[test]
    fn resolve_theme_falls_back_to_configured_theme_when_omarchy_absent() {
        let ui = UiSettings {
            theme: "kanagawa".to_string(),
            omarchy_theme: true,
            ..UiSettings::default()
        };
        let resolved = resolve_theme_with_loader(&ui, || None);
        assert_eq!(resolved, KANAGAWA);
    }

    #[test]
    fn resolve_theme_uses_omarchy_when_theme_name_is_omarchy() {
        let ui = UiSettings {
            theme: "omarchy".to_string(),
            omarchy_theme: false,
            ..UiSettings::default()
        };
        assert_eq!(resolve_theme_with_loader(&ui, || Some(KANAGAWA)), KANAGAWA);
        assert_eq!(resolve_theme_with_loader(&ui, || None), TOKYO_NIGHT);
    }

    #[test]
    fn resolve_theme_does_not_probe_omarchy_when_disabled() {
        let ui = UiSettings {
            theme: "tokyo-night-light".to_string(),
            omarchy_theme: false,
            ..UiSettings::default()
        };
        let resolved = resolve_theme_with_loader(&ui, || {
            panic!("omarchy loader must not be called when disabled")
        });
        assert_eq!(resolved, TOKYO_NIGHT_LIGHT);
    }
}
