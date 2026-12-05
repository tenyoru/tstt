//! Where the database lives, and what the environment may supply.

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use etcetera::base_strategy::{BaseStrategy as _, choose_native_strategy};

use crate::store::Credentials;

pub const API_ID_VAR: &str = "TG_API_ID";
pub const API_HASH_VAR: &str = "TG_API_HASH";
pub const DATABASE_VAR: &str = "TSTT_DATABASE";

/// The database's default place, as the help shows it for this system.
pub const DEFAULT_DATABASE: &str = if cfg!(windows) {
    r"%APPDATA%\tstt\tstt.sqlite"
} else if cfg!(target_os = "macos") {
    "~/Library/Application Support/tstt/tstt.sqlite"
} else {
    "$XDG_DATA_HOME/tstt/tstt.sqlite; without that variable,\n                   ~/.local/share/tstt/tstt.sqlite"
};

pub fn database_path() -> Result<PathBuf, String> {
    database_path_from(env::var_os(DATABASE_VAR), data_dir())
        .ok_or_else(|| format!("set {DATABASE_VAR} to say where the database goes"))
}

/// Where the system keeps a user's application data: the XDG data directory
/// (`$XDG_DATA_HOME`, or `~/.local/share`), `~/Library/Application Support` on macOS, and
/// `%APPDATA%` on Windows.
fn data_dir() -> Option<PathBuf> {
    Some(choose_native_strategy().ok()?.data_dir())
}

fn home_dir() -> Option<PathBuf> {
    Some(choose_native_strategy().ok()?.home_dir().to_path_buf())
}

/// The application's credentials when the environment gives both. `tstt login` stores them, so
/// that a first sign-in can be set up without typing them.
pub fn environment_credentials() -> Option<Credentials> {
    credentials_from(env::var(API_ID_VAR).ok(), env::var(API_HASH_VAR).ok())
}

/// The directory for the socket that stops a dictation: `$XDG_RUNTIME_DIR`.
#[cfg(unix)]
pub fn runtime_dir() -> Result<PathBuf, String> {
    match choose_native_strategy()
        .ok()
        .and_then(|dirs| dirs.runtime_dir())
    {
        Some(directory) => Ok(directory),
        // macOS has no such directory; its temporary one is the user's own.
        None if cfg!(target_os = "macos") => Ok(env::temp_dir()),
        None => Err("XDG_RUNTIME_DIR is not set".to_string()),
    }
}

/// Turns a leading `~/` into the home directory, as a shell would have.
pub fn expand_home(path: &Path) -> PathBuf {
    expand_home_with(path, home_dir())
}

fn set(value: Option<OsString>) -> Option<OsString> {
    value.filter(|value| !value.is_empty())
}

fn credentials_from(api_id: Option<String>, api_hash: Option<String>) -> Option<Credentials> {
    let api_id = api_id?.trim().parse().ok()?;
    let api_hash = api_hash?.trim().to_string();
    (!api_hash.is_empty()).then_some(Credentials { api_id, api_hash })
}

fn expand_home_with(path: &Path, home: Option<PathBuf>) -> PathBuf {
    match (path.strip_prefix("~"), home) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path.to_path_buf(),
    }
}

fn database_path_from(explicit: Option<OsString>, data: Option<PathBuf>) -> Option<PathBuf> {
    match set(explicit) {
        Some(path) => Some(PathBuf::from(path)),
        None => Some(data?.join("tstt/tstt.sqlite")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(value: &str) -> Option<OsString> {
        Some(OsString::from(value))
    }

    fn text(value: &str) -> Option<String> {
        Some(value.to_string())
    }

    fn path(value: &str) -> Option<PathBuf> {
        Some(PathBuf::from(value))
    }

    #[test]
    fn explicit_path_wins() {
        assert_eq!(
            database_path_from(os("/tmp/s.sqlite"), path("/data")),
            path("/tmp/s.sqlite")
        );
    }

    #[test]
    fn the_database_goes_under_the_data_directory() {
        let default = Some(Path::new("/data").join("tstt/tstt.sqlite"));
        assert_eq!(database_path_from(None, path("/data")), default);
        assert_eq!(database_path_from(os(""), path("/data")), default);
        assert_eq!(database_path_from(None, None), None);
    }

    #[test]
    fn tilde_expands_only_as_a_whole_first_component() {
        let expand = |file: &str| expand_home_with(Path::new(file), path("/home/u"));
        assert_eq!(expand("~/a.ogg"), PathBuf::from("/home/u/a.ogg"));
        assert_eq!(expand("~"), PathBuf::from("/home/u"));
        assert_eq!(expand("~other/a.ogg"), PathBuf::from("~other/a.ogg"));
        assert_eq!(expand("/tmp/~/a.ogg"), PathBuf::from("/tmp/~/a.ogg"));
        assert_eq!(
            expand_home_with(Path::new("~/a.ogg"), None),
            PathBuf::from("~/a.ogg")
        );
    }

    #[test]
    fn environment_credentials_need_a_number_and_a_hash() {
        assert_eq!(
            credentials_from(text(" 123 "), text(" abc ")),
            Some(Credentials {
                api_id: 123,
                api_hash: "abc".to_string()
            })
        );
        assert_eq!(credentials_from(text("abc"), text("abc")), None);
        assert_eq!(credentials_from(text("123"), text(" ")), None);
        assert_eq!(credentials_from(text("123"), None), None);
        assert_eq!(credentials_from(None, text("abc")), None);
    }
}
