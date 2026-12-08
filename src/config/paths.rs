use std::path::{Path, PathBuf};

/// Resolve the config directory for kyoku — `$XDG_CONFIG_HOME/kyoku`
/// when set, otherwise `~/.config/kyoku` on every platform.
///
/// We deliberately don't follow `dirs::config_dir()` here, which would
/// route macOS to `~/Library/Application Support/kyoku` and Windows to
/// `%APPDATA%\kyoku`. Keeping a single XDG-style path makes config
/// portable across machines and matches what most TUI tools (neovim,
/// helix, fish, starship, …) do on macOS anyway.
pub fn config_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("kyoku");
    }
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("~"));
    home.join(".config").join("kyoku")
}

/// Platform-default data directory for kyoku — `$XDG_DATA_HOME/kyoku` on
/// Linux, `~/Library/Application Support/kyoku` on macOS, `%APPDATA%\kyoku`
/// on Windows. Used as the fallback when the user hasn't set
/// `[library] data_dir` in config.toml. Most callers should go through
/// `Settings::data_dir()` / `Settings::database_file()` instead so the
/// user's override wins.
pub fn default_data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("~/.local/share"))
        .join("kyoku")
}

/// Resolve the cache directory for kyoku.
pub fn cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("~/.cache"))
        .join("kyoku")
}

/// Path to the config file.
pub fn config_file() -> PathBuf {
    config_dir().join("config.toml")
}

/// Filename of the SQLite database inside whichever directory the user (or
/// the default) has chosen.
pub const DATABASE_FILENAME: &str = "library.db";

/// Expand `~` at the start of a path to the user's home directory.
pub fn expand_tilde(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    if let Ok(stripped) = path.strip_prefix("~")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(stripped);
    }
    path.to_path_buf()
}

/// Verify that `path` is usable as the managed music library: it must
/// exist, be a directory, and accept writes. Returns a short reason on
/// failure. We actually try to create-and-remove a probe file because
/// `Permissions::readonly()` misses macOS ACLs and POSIX group/other
/// bits that apply only to our effective uid.
pub fn validate_library_dir(path: &Path) -> std::result::Result<(), String> {
    if !path.exists() {
        return Err(format!("does not exist: {}", path.display()));
    }
    if !path.is_dir() {
        return Err(format!("not a directory: {}", path.display()));
    }
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let probe = path.join(format!(".kyoku-write-probe-{pid}-{nanos}"));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
            Ok(())
        }
        Err(e) => Err(format!("not writable ({})", e)),
    }
}
