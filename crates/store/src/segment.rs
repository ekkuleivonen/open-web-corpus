use std::fmt;
use std::path::PathBuf;

const UNVERSIONED_INPUT: u32 = 2;

#[derive(
    Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, minicbor::Encode, minicbor::Decode,
)]
pub struct Segment {
    #[n(0)]
    pub site: String,
    #[n(1)]
    pub prefix: String,
}

impl Segment {
    pub fn of(address: &url::Url) -> std::io::Result<Self> {
        let site = address
            .host_str()
            .and_then(owc_address::site)
            .ok_or_else(|| std::io::Error::other("capture has no site"))?;
        Ok(Self::from_key(&site))
    }

    pub fn from_key(site: &str) -> Segment {
        Self::for_parser(site, owc_parse::PARSER_VERSION)
    }

    pub fn for_parser(site: &str, version: u32) -> Segment {
        Segment {
            site: site.to_owned(),
            prefix: if version == UNVERSIONED_INPUT {
                String::new()
            } else {
                format!("parsed-v{version}")
            },
        }
    }

    pub(crate) fn parser(&self) -> Option<u32> {
        if self.prefix.is_empty() {
            return Some(UNVERSIONED_INPUT);
        }
        self.prefix.strip_prefix("parsed-v")?.parse().ok()
    }

    pub(crate) fn dir(&self) -> PathBuf {
        PathBuf::from(format!("-{}", escape(&self.site))).join(format!("-{}", escape(&self.prefix)))
    }

    pub(crate) fn from_dir(site: &str, prefix: &str) -> Option<Segment> {
        Some(Segment {
            site: unescape(site.strip_prefix('-')?)?,
            prefix: unescape(prefix.strip_prefix('-')?)?,
        })
    }
}

impl fmt::Display for Segment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.site, self.prefix)
    }
}

fn escape(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn unescape(text: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        if first == b'%' {
            let hex = std::str::from_utf8(tail.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = &tail[2..];
        } else {
            bytes.push(first);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_site_and_prefix_make_a_safe_directory_and_come_back_unchanged() {
        for (site, prefix) in [
            ("example.com", ""),
            ("2606:4700::1", ""),
            ("bbc.co.uk", "a/../../x"),
            ("EXAMPLE.com", "%41"),
            ("..", ".."),
            (".", ""),
            ("", ""),
        ] {
            let segment = Segment {
                site: site.to_owned(),
                prefix: prefix.to_owned(),
            };
            let dir = segment.dir();
            let names: Vec<&str> = dir.iter().map(|name| name.to_str().unwrap()).collect();
            assert_eq!(names.len(), 2, "{dir:?}");
            assert!(
                names
                    .iter()
                    .all(|name| name.starts_with('-') && !name.contains('/'))
            );
            assert_eq!(Segment::from_dir(names[0], names[1]), Some(segment));
        }
    }
}
