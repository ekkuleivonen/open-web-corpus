use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use owc_parse::Format;
use serde_json::Value;
use url::Url;

pub struct Saved {
    pub id: String,
    pub url: String,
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

fn unpacked_batch() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let into = root
        .join("target/test-batches")
        .join(std::process::id().to_string());
    std::fs::create_dir_all(&into).unwrap();
    let status = Command::new("tar")
        .arg("-xzf")
        .arg(root.join("testdata/batch-001.tar.gz"))
        .arg("-C")
        .arg(&into)
        .status()
        .unwrap();
    assert!(status.success());
    into.join("batch-001")
}

pub fn saved_responses() -> &'static [Saved] {
    static SAVED: OnceLock<Vec<Saved>> = OnceLock::new();
    SAVED.get_or_init(read_saved_responses)
}

fn read_saved_responses() -> Vec<Saved> {
    let batch = unpacked_batch();
    let manifest = std::fs::read_to_string(batch.join("manifest.jsonl")).unwrap();
    let saved = manifest
        .lines()
        .map(|line| {
            let entry: Value = serde_json::from_str(line).unwrap();
            let text = |field: &str| entry[field].as_str().map(str::to_owned);
            Saved {
                id: text("id").unwrap(),
                url: text("requested_url").unwrap(),
                actual: text("actual_format"),
                declared: text("declared_media_type"),
                content_type: entry["response_headers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|header| {
                        header[0]
                            .as_str()
                            .unwrap()
                            .eq_ignore_ascii_case("content-type")
                    })
                    .map(|header| header[1].as_str().unwrap().to_owned()),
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
            }
        })
        .collect();
    std::fs::remove_dir_all(batch.parent().unwrap()).unwrap();
    saved
}
