use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use owc_diary::{NEWEST, OLDER};
use serde::Serialize;
use serde_json::Value;

const TAIL_BYTES: u64 = 256 * 1024;
const MAX_LINES: usize = 250;

#[derive(Serialize)]
pub struct Entry {
    id: String,
    fields: Value,
}

#[tauri::command]
pub async fn diary(network: String) -> Result<Vec<Entry>, String> {
    let (selected, folder) = crate::selected_peer()?;
    if network != selected {
        return Err("The selected network changed.".into());
    }
    tokio::task::spawn_blocking(move || recent(&folder))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

fn recent(folder: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut previous = None;
    for name in [NEWEST, OLDER] {
        let mut file = match File::open(folder.join(name)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let metadata = file.metadata()?;
        let inode = metadata.ino();
        if previous == Some(inode) {
            break;
        }
        previous = Some(inode);
        let start = metadata.len().saturating_sub(TAIL_BYTES);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.take(TAIL_BYTES).read_to_end(&mut bytes)?;
        let mut end = bytes.len();
        for line in bytes.split_inclusive(|byte| *byte == b'\n').rev() {
            end -= line.len();
            if !line.ends_with(b"\n") || (end == 0 && start != 0) {
                continue;
            }
            if let Ok(fields) = serde_json::from_slice::<Value>(line)
                && fields["time"].is_string()
                && fields["what"].is_string()
            {
                entries.push(Entry {
                    id: format!("{inode}:{}", start + end as u64),
                    fields,
                });
                if entries.len() == MAX_LINES {
                    return Ok(entries);
                }
            }
        }
        if start != 0 {
            break;
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn rotation_preserves_selection_and_partial_writes_do_not_hide_earlier_lines() {
        let dir = tempfile::tempdir().unwrap();
        let newest = dir.path().join(NEWEST);
        fs::write(&newest, "{\"time\":\"a\",\"what\":\"first\"}\n").unwrap();
        let first = recent(dir.path()).unwrap();
        fs::rename(&newest, dir.path().join(OLDER)).unwrap();
        fs::write(newest, "{broken\n{\"time\":\"b\",\"what\":\"second\"}\n{\"time\":\"c\",\"what\":\"unfinished\"}").unwrap();
        let rows = recent(dir.path()).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].fields["what"], "second");
        assert_eq!(rows[1].id, first[0].id);
    }
}
