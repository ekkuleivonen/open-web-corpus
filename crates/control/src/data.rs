use std::path::{Path, PathBuf};

pub const MAX_INVITATION: usize = 8192;
pub const MAX_INVITATION_INPUT: usize = MAX_INVITATION * 2;

#[cfg(unix)]
pub fn suggested_network_name() -> Option<String> {
    use nix::unistd::{Uid, User};
    let user = User::from_uid(Uid::current()).ok()??;
    account_network_name(user.gecos.to_str().unwrap_or_default(), &user.name)
}

#[cfg(not(unix))]
pub fn suggested_network_name() -> Option<String> {
    let login = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .ok()?;
    account_network_name("", &login)
}

fn account_network_name(full: &str, login: &str) -> Option<String> {
    let first = full
        .split(',')
        .next()?
        .split_whitespace()
        .next()
        .unwrap_or_default();
    [first, login.trim()].into_iter().find_map(|part| {
        if matches!(
            part.to_ascii_lowercase().as_str(),
            "" | "root" | "admin" | "user"
        ) || !part.chars().any(char::is_alphabetic)
        {
            return None;
        }
        let name = format!("{part}’s network");
        check_network_name(&name).ok().map(|_| name)
    })
}

pub fn check_network_name(name: &str) -> Result<(), &'static str> {
    if name.len() > 128
        || name
            .chars()
            .all(|ch| ch.is_whitespace() || matches!(ch, '\u{200c}' | '\u{200d}'))
        || name.chars().any(|ch| {
            ch.is_control()
                || matches!(
                    ch,
                    '\u{061c}'
                        | '\u{200b}'
                        | '\u{200e}'
                        | '\u{200f}'
                        | '\u{2028}'..='\u{202e}'
                        | '\u{2060}'..='\u{2069}'
                        | '\u{feff}'
                )
        })
    {
        return Err(
            "Use a non-blank network name of at most 128 bytes without control characters.",
        );
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn default_data_dir(home: Option<&Path>) -> Option<PathBuf> {
    home.filter(|home| !home.as_os_str().is_empty())
        .map(|home| home.join(".local/share/owc"))
}

#[cfg(windows)]
pub fn default_data_dir(local_app_data: Option<&Path>) -> Option<PathBuf> {
    local_app_data
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join("owc"))
}

pub fn is_default_data_dir(data: &Path, home: Option<&Path>) -> bool {
    let Some(default) = default_data_dir(home) else {
        return false;
    };
    if data == default {
        return true;
    }
    match (std::fs::canonicalize(data), std::fs::canonicalize(&default)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

pub fn data_dir(given: Option<PathBuf>, home: Option<String>) -> Result<PathBuf, String> {
    given
        .or_else(|| default_data_dir(home.as_deref().map(Path::new)))
        .ok_or_else(|| {
            if cfg!(windows) {
                "no --data given, and LOCALAPPDATA is not set".to_owned()
            } else {
                "no --data given, and HOME is not set".to_owned()
            }
        })
}

pub fn resolve_data_dir(given: Option<PathBuf>) -> Result<PathBuf, String> {
    #[cfg(windows)]
    let base = std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| {
            std::env::var("USERPROFILE")
                .ok()
                .filter(|value| !value.is_empty())
                .map(|profile| {
                    PathBuf::from(profile)
                        .join("AppData")
                        .join("Local")
                        .to_string_lossy()
                        .into_owned()
                })
        });
    #[cfg(not(windows))]
    let base = std::env::var("HOME").ok();
    data_dir(given, base)
}

pub fn peer_dir(data: &Path) -> PathBuf {
    data.join("peer")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_network_suggestion_uses_only_a_personal_first_name_or_login() {
        let name = |full, login| account_network_name(full, login);
        assert_eq!(
            name("  Alice Brown,Room 5,123", "ab").as_deref(),
            Some("Alice’s network")
        );
        assert_eq!(name(",Room 5", "bob").as_deref(), Some("bob’s network"));
        assert_eq!(name("User", "olivia").as_deref(), Some("olivia’s network"));
        for generic in ["root", "Admin", "USER", "", "   "] {
            assert_eq!(name(generic, generic), None);
        }
        assert_eq!(name(&"a".repeat(128), "root"), None);
    }

    #[test]
    fn network_names_reject_direction_marks_but_allow_joiners_in_words_and_emoji() {
        for name in [
            "\u{200b}",
            "\u{200c} \u{200d}",
            "a\u{061c}b",
            "a\u{200e}b",
            "a\u{200f}b",
            "a\u{2060}b",
            "a\u{feff}b",
        ] {
            assert!(check_network_name(name).is_err(), "{name:?}");
        }
        assert!(check_network_name("وب\u{200c}سایت 👩‍💻").is_ok());
    }

    #[test]
    fn the_data_folder_follows_the_flag_then_home() {
        let some = |text: &str| Some(text.to_owned());
        assert_eq!(
            data_dir(Some("/given".into()), some("/h")),
            Ok("/given".into())
        );
        let expected = if cfg!(windows) {
            PathBuf::from("/h").join("owc")
        } else {
            PathBuf::from("/h/.local/share/owc")
        };
        assert_eq!(data_dir(None, some("/h")), Ok(expected));
        assert!(data_dir(None, some("")).is_err());
        assert!(data_dir(None, None).is_err());
    }
}
