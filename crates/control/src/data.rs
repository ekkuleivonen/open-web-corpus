use std::path::{Path, PathBuf};

pub const OLDER_LAYOUT_EXIT: u8 = 3;
pub const MAX_INVITATION: usize = 8192;

pub fn check_network_name(name: &str) -> Result<(), &'static str> {
    if name.trim().is_empty()
        || name.len() > 128
        || name.chars().any(|ch| {
            ch.is_control() || matches!(ch, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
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
