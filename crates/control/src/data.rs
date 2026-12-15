use std::path::{Path, PathBuf};

pub const OLDER_LAYOUT_EXIT: u8 = 3;
pub const MAX_INVITATION: usize = 8192;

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

pub fn data_dir(given: Option<PathBuf>, home: Option<String>) -> Result<PathBuf, String> {
    given
        .or_else(|| {
            home.filter(|home| !home.is_empty())
                .map(|home| PathBuf::from(home).join(".local/share/owc"))
        })
        .ok_or_else(|| "no --data given, and HOME is not set".to_owned())
}

pub fn resolve_data_dir(given: Option<PathBuf>) -> Result<PathBuf, String> {
    data_dir(given, std::env::var("HOME").ok())
}

pub fn peer_dir(data: &Path) -> PathBuf {
    data.join("peer")
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(data_dir(None, some("/h")), Ok("/h/.local/share/owc".into()));
        assert!(data_dir(None, some("")).is_err());
        assert!(data_dir(None, None).is_err());
    }
}
