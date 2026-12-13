use std::path::{Path, PathBuf};

pub const OLDER_LAYOUT_EXIT: u8 = 3;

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
