use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use owc_parse::Format;
use serde_json::Value;
use url::Url;

pub struct Saved {
    pub id: String,
    pub url: String,
    pub status: Option<u16>,
    pub response_headers: Vec<(String, String)>,
    pub actual: Option<String>,
    pub declared: Option<String>,
    pub content_type: Option<String>,
    pub charset: Option<String>,
    pub tags: Vec<String>,
    pub body: Vec<u8>,
}

impl Saved {
    pub fn is_text(&self) -> bool {
        !self.tags.iter().any(|tag| tag == "not-text")
    }

    pub fn format(&self) -> Format {
        owc_parse::format(
            &self.body,
            self.declared.as_deref(),
            &Url::parse(&self.url).unwrap(),
        )
    }
}

fn unpacked_batches() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let into = root
        .join("target/test-batches")
        .join(std::process::id().to_string());
    std::fs::create_dir_all(&into).unwrap();
    let mut archives: Vec<PathBuf> = std::fs::read_dir(root.join("testdata"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            name.starts_with("batch-") && name.ends_with(".tar.gz")
        })
        .collect();
    archives.sort();
    archives
        .iter()
        .map(|archive| {
            let status = Command::new("tar")
                .arg("-xzf")
                .arg(archive)
                .arg("-C")
                .arg(&into)
                .status()
                .unwrap();
            assert!(status.success());
            let name = archive.file_name().unwrap().to_str().unwrap();
            into.join(name.strip_suffix(".tar.gz").unwrap())
        })
        .collect()
}

pub fn saved_responses() -> &'static [Saved] {
    static SAVED: OnceLock<Vec<Saved>> = OnceLock::new();
    SAVED.get_or_init(read_saved_responses)
}

fn read_saved_responses() -> Vec<Saved> {
    let batches = unpacked_batches();
    let saved = batches
        .iter()
        .map(PathBuf::as_path)
        .flat_map(read_batch)
        .collect();
    std::fs::remove_dir_all(batches[0].parent().unwrap()).unwrap();
    saved
}

fn read_batch(batch: &Path) -> Vec<Saved> {
    let name = batch.file_name().unwrap().to_str().unwrap();
    let manifest = std::fs::read_to_string(batch.join("manifest.jsonl")).unwrap();
    manifest
        .lines()
        .map(|line| {
            let entry: Value = serde_json::from_str(line).unwrap();
            let text = |field: &str| entry[field].as_str().map(str::to_owned);
            let response_headers: Vec<(String, String)> = entry["response_headers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|header| {
                    (
                        header[0].as_str().unwrap().to_owned(),
                        header[1].as_str().unwrap().to_owned(),
                    )
                })
                .collect();
            Saved {
                id: format!("{name}/{}", text("id").unwrap()),
                url: text("requested_url").unwrap(),
                status: entry["status"].as_u64().map(|status| status as u16),
                actual: text("actual_format"),
                declared: text("declared_media_type"),
                content_type: response_headers
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                    .map(|(_, value)| value.clone()),
                charset: text("charset_actual"),
                tags: entry["tags"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|tag| tag.as_str().unwrap().to_owned())
                    .collect(),
                body: text("body_file")
                    .map(|file| std::fs::read(batch.join(file)).unwrap())
                    .unwrap_or_default(),
                response_headers,
            }
        })
        .collect()
}
