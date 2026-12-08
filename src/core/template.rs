use std::path::PathBuf;

/// All variables available for path template rendering.
#[derive(Debug, Clone, Default)]
pub struct TemplateVars {
    pub artist: String,
    pub album_artist: String,
    pub album: String,
    pub year: String,
    pub title: String,
    pub track: u32,
    pub disc: u32,
    pub genre: String,
    pub ext: String,
    pub label: String,
    pub collection: String,
    pub position: u32,
}

/// Render a path template by replacing `{variable}` and `{variable:format}`
/// placeholders with sanitized values from `vars`.
///
/// Supported format specifiers:
/// - `{track:02}`    → zero-padded track number to 2 digits
/// - `{position:02}` → zero-padded collection position to 2 digits
/// - `{disc:0}`      → plain number (no padding)
/// - `{year:4}`      → 4-digit year
pub fn render_path(template: &str, vars: &TemplateVars) -> PathBuf {
    let mut result = template.to_string();

    // Process each {var} or {var:format} placeholder
    result = replace_var(
        &result,
        "album_artist",
        fallback(&vars.album_artist, &vars.artist),
    );
    result = replace_var(&result, "artist", fallback(&vars.artist, "Unknown"));
    result = replace_var(&result, "album", fallback(&vars.album, "Unknown Album"));
    result = replace_var(&result, "year", fallback(&vars.year, "0000"));
    result = replace_var(&result, "title", fallback(&vars.title, "Unknown"));
    result = replace_var(&result, "genre", fallback(&vars.genre, "Unknown"));
    result = replace_var(&result, "label", fallback(&vars.label, "Unknown"));
    result = replace_var(&result, "collection", fallback(&vars.collection, ""));
    result = replace_var(&result, "ext", &vars.ext.to_lowercase());

    // Numeric variables with format specifiers
    result = replace_num_var(&result, "track", vars.track);
    result = replace_num_var(&result, "position", vars.position);
    result = replace_num_var(&result, "disc", vars.disc);

    // Normalize rendered components: reject RootDir/Prefix/ParentDir/CurDir
    // so a custom template can never escape `music_dir`, and enforce the
    // 255-byte per-component cap on the combined filename (not just each var).
    let mut safe = PathBuf::new();
    for seg in result.split(['/', '\\']) {
        let seg = seg.trim();
        if seg.is_empty() || seg == "." || seg == ".." {
            continue;
        }
        // Reject Windows drive prefixes like "C:" in custom templates.
        let cleaned = if seg.len() >= 2
            && seg.as_bytes()[0].is_ascii_alphabetic()
            && seg.as_bytes()[1] == b':'
        {
            sanitize_path_component(seg)
        } else {
            truncate_component_bytes(dodge_reserved_name(strip_control_chars(seg)))
        };
        if !cleaned.is_empty() && cleaned != "." && cleaned != ".." {
            safe.push(cleaned);
        }
    }
    safe
}

fn strip_control_chars(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

fn truncate_component_bytes(mut s: String) -> String {
    if s.len() <= 255 {
        return s;
    }
    // Preserve file extension when truncating a combined filename.
    let (base, ext_suffix) = match s.rfind('.') {
        Some(dot) if dot > 0 && s.len() - dot <= 16 => (&s[..dot], &s[dot..]),
        _ => (s.as_str(), ""),
    };
    let hash = simple_hash(&s);
    let suffix = format!("_{:08x}{}", hash, ext_suffix);
    let budget = 255usize.saturating_sub(suffix.len());
    let mut byte_count = 0;
    let mut char_end = 0;
    for (i, c) in base.char_indices() {
        if byte_count + c.len_utf8() > budget {
            break;
        }
        byte_count += c.len_utf8();
        char_end = i + c.len_utf8();
    }
    s = format!("{}{}", &base[..char_end], suffix);
    s
}

fn fallback<'a>(val: &'a str, default: &'a str) -> &'a str {
    if val.is_empty() { default } else { val }
}

/// Replace `{name}` with the sanitized value.
fn replace_var(template: &str, name: &str, value: &str) -> String {
    let sanitized = sanitize_path_component(value);
    let plain = format!("{{{}}}", name);
    template.replace(&plain, &sanitized)
}

/// Replace `{name}` and `{name:NN}` with a formatted number.
fn replace_num_var(template: &str, name: &str, value: u32) -> String {
    let mut result = template.to_string();

    // Look for {name:NN} patterns
    let prefix = format!("{{{}:", name);
    while let Some(start) = result.find(&prefix) {
        let rest = &result[start + prefix.len()..];
        if let Some(end) = rest.find('}') {
            let format_spec = &rest[..end];
            let formatted = format_number(value, format_spec);
            let full_pattern = format!("{}{}}}", prefix, format_spec);
            result = result.replacen(&full_pattern, &formatted, 1);
        } else {
            break;
        }
    }

    // Plain {name}
    let plain = format!("{{{}}}", name);
    result = result.replace(&plain, &value.to_string());

    result
}

fn format_number(value: u32, spec: &str) -> String {
    // "02" → zero-pad to 2, "0" → plain, "4" → pad to 4
    if spec == "0" {
        return value.to_string();
    }
    if let Some(stripped) = spec.strip_prefix('0')
        && let Ok(width) = stripped.parse::<usize>()
    {
        return format!("{:0>width$}", value, width = width);
    }
    if let Ok(width) = spec.parse::<usize>() {
        return format!("{:>width$}", value, width = width);
    }
    value.to_string()
}

/// Sanitize a string for use as a filesystem path component.
///
/// Rules from spec §7:
/// 1. Strip ASCII/Unicode control characters
/// 2. Replace / \ : * ? " < > | with _
/// 3. Trim leading/trailing whitespace and dots
/// 4. Collapse multiple consecutive underscores
/// 5. Dodge Windows reserved device names (NUL, CON, AUX, COM1–9, LPT1–9)
/// 6. Truncate to 255 bytes (with hash suffix if needed)
/// 7. Handle Unicode correctly (no ASCII folding)
pub fn sanitize_path_component(s: &str) -> String {
    let mut result = String::with_capacity(s.len());

    for c in s.chars() {
        if c.is_control() {
            continue;
        }
        match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => result.push('_'),
            _ => result.push(c),
        }
    }

    // Trim leading/trailing whitespace and dots
    let trimmed = result.trim_matches(|c: char| c.is_whitespace() || c == '.');

    // Collapse consecutive underscores
    let mut collapsed = String::with_capacity(trimmed.len());
    let mut last_was_underscore = false;
    for c in trimmed.chars() {
        if c == '_' {
            if !last_was_underscore {
                collapsed.push('_');
            }
            last_was_underscore = true;
        } else {
            collapsed.push(c);
            last_was_underscore = false;
        }
    }

    let collapsed = dodge_reserved_name(collapsed);
    let collapsed = truncate_component_bytes(collapsed);

    if collapsed.is_empty() {
        return "Unknown".to_string();
    }

    collapsed
}

/// Windows reserves CON, PRN, AUX, NUL, COM1–COM9, LPT1–LPT9 as whole
/// stems (case-insensitive, before the first dot, ignoring trailing spaces):
/// `NUL.flac` and `NUL .flac` are as un-creatable as `NUL`. Insert an
/// underscore after the stem (`NUL_.flac`) so the name works everywhere.
///
/// Applied unconditionally (not cfg-gated): a library organized on Linux
/// or macOS stays movable to NTFS later — renaming is exactly the class
/// of surprise kyoku's relative-path DB is built to avoid.
fn dodge_reserved_name(name: String) -> String {
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let (stem, rest) = match name.find('.') {
        Some(i) => (&name[..i], &name[i..]),
        None => (name.as_str(), ""),
    };
    let trimmed_stem = stem.trim_end();
    if RESERVED.contains(&trimmed_stem.to_ascii_uppercase().as_str()) {
        format!("{trimmed_stem}_{rest}")
    } else {
        name
    }
}

fn simple_hash(s: &str) -> u32 {
    let mut hash: u32 = 0;
    for b in s.bytes() {
        hash = hash.wrapping_mul(31).wrapping_add(b as u32);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_template() {
        let vars = TemplateVars {
            album_artist: "Radiohead".to_string(),
            album: "OK Computer".to_string(),
            year: "1997".to_string(),
            title: "Paranoid Android".to_string(),
            track: 2,
            disc: 1,
            ext: "flac".to_string(),
            ..Default::default()
        };
        let path = render_path(
            "{album_artist}/{album} ({year})/{track:02} {title}.{ext}",
            &vars,
        );
        assert_eq!(
            path,
            PathBuf::from("Radiohead/OK Computer (1997)/02 Paranoid Android.flac")
        );
    }

    #[test]
    fn missing_vars_use_fallbacks() {
        let vars = TemplateVars {
            title: "Song".to_string(),
            track: 1,
            ext: "mp3".to_string(),
            ..Default::default()
        };
        let path = render_path("{album_artist}/{album}/{track:02} {title}.{ext}", &vars);
        assert_eq!(path, PathBuf::from("Unknown/Unknown Album/01 Song.mp3"));
    }

    #[test]
    fn album_artist_falls_back_to_artist() {
        let vars = TemplateVars {
            artist: "Björk".to_string(),
            album: "Homogenic".to_string(),
            title: "Joga".to_string(),
            track: 1,
            ext: "flac".to_string(),
            ..Default::default()
        };
        let path = render_path("{album_artist}/{title}.{ext}", &vars);
        assert_eq!(path, PathBuf::from("Björk/Joga.flac"));
    }

    #[test]
    fn sanitizes_dangerous_chars() {
        let vars = TemplateVars {
            artist: "AC/DC".to_string(),
            title: "What's Next?".to_string(),
            ext: "mp3".to_string(),
            ..Default::default()
        };
        let path = render_path("{artist}/{title}.{ext}", &vars);
        assert_eq!(path, PathBuf::from("AC_DC/What's Next_.mp3"));
    }

    #[test]
    fn dodges_windows_reserved_device_names() {
        assert_eq!(sanitize_path_component("NUL"), "NUL_");
        assert_eq!(sanitize_path_component("aux"), "aux_");
        assert_eq!(sanitize_path_component("Com3.flac"), "Com3_.flac");
        assert_eq!(sanitize_path_component("lpt9"), "lpt9_");
        // Lookalikes must pass through untouched.
        assert_eq!(sanitize_path_component("console"), "console");
        assert_eq!(sanitize_path_component("COM10"), "COM10");
        assert_eq!(sanitize_path_component("Nullo"), "Nullo");
        // Trimmed trailing dot first turns "NUL ."-style tricks into the
        // reserved stem.
        assert_eq!(sanitize_path_component("NUL ."), "NUL_");
    }

    #[test]
    fn cjk_characters_preserved() {
        let vars = TemplateVars {
            album_artist: "初音ミク".to_string(),
            album: "VOCALOID BEST".to_string(),
            title: "千本桜".to_string(),
            track: 3,
            ext: "mp3".to_string(),
            ..Default::default()
        };
        let path = render_path("{album_artist}/{album}/{track:02} {title}.{ext}", &vars);
        assert_eq!(path, PathBuf::from("初音ミク/VOCALOID BEST/03 千本桜.mp3"));
    }

    #[test]
    fn format_specifiers() {
        let vars = TemplateVars {
            track: 7,
            disc: 2,
            ..Default::default()
        };
        assert_eq!(
            render_path("{disc:0}-{track:02}", &vars),
            PathBuf::from("2-07")
        );
    }

    #[test]
    fn position_format_specifier() {
        let vars = TemplateVars {
            position: 7,
            ..Default::default()
        };
        assert_eq!(render_path("{position:02}", &vars), PathBuf::from("07"));
    }
}
