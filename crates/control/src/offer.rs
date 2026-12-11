use std::fs;
use std::io;
use std::path::Path;

use minicbor::{Decode, Encode};

pub const OFFER_FILE: &str = "offer.cbor";

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Offer {
    #[n(0)]
    pub storage_bytes: Option<u64>,
    #[n(1)]
    pub bandwidth_bytes_per_day: Option<u64>,
    #[n(2)]
    pub cores: Option<u32>,
    #[n(3)]
    pub memory_bytes: Option<u64>,
    #[n(4)]
    pub linking_sites: Option<u64>,
    #[n(5)]
    pub asking_members: Option<u64>,
}

impl Offer {
    pub fn load(network_dir: &Path) -> Result<Offer, String> {
        let path = network_dir.join(OFFER_FILE);
        match fs::read(&path) {
            Ok(bytes) => {
                minicbor::decode(&bytes).map_err(|error| format!("{}: {error}", path.display()))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Offer::default()),
            Err(error) => Err(format!("{}: {error}", path.display())),
        }
    }

    pub fn save(&self, network_dir: &Path) -> Result<(), String> {
        let path = network_dir.join(OFFER_FILE);
        let written = network_dir.join(format!("{OFFER_FILE}.new"));
        let bytes = minicbor::to_vec(self).expect("encoding CBOR into memory cannot fail");
        fs::write(&written, bytes)
            .and_then(|()| fs::rename(&written, &path))
            .map_err(|error| format!("{}: {error}", path.display()))
    }

    pub fn summary(&self) -> String {
        let stated: Vec<String> = [
            self.storage_bytes
                .map(|bytes| format!("{} storage", size(bytes))),
            self.bandwidth_bytes_per_day
                .map(|bytes| format!("{} per day", size(bytes))),
            self.cores.map(|cores| format!("{cores} cores")),
            self.memory_bytes
                .map(|bytes| format!("{} memory", size(bytes))),
        ]
        .into_iter()
        .flatten()
        .collect();
        if stated.is_empty() {
            "offering nothing stated; state it with `owc peer offer`".to_owned()
        } else {
            format!("offering {}", stated.join(", "))
        }
    }

    pub fn lines(&self) -> Vec<String> {
        let stated = |value: Option<String>, what: &str| {
            value.map_or_else(
                || format!("{what}: not stated"),
                |value| format!("{what}: {value}"),
            )
        };
        vec![
            stated(self.storage_bytes.map(size), "storage"),
            stated(
                self.bandwidth_bytes_per_day
                    .map(|bytes| format!("{} per day", size(bytes))),
                "bandwidth",
            ),
            stated(self.cores.map(|cores| cores.to_string()), "cores"),
            stated(self.memory_bytes.map(size), "memory"),
            format!("linking sites: {}", self.linking_sites.unwrap_or(0)),
            format!("asking members: {}", self.asking_members.unwrap_or(0)),
        ]
    }
}

const UNITS: [(&str, u64); 5] = [
    ("TB", 1_000_000_000_000),
    ("GB", 1_000_000_000),
    ("MB", 1_000_000),
    ("KB", 1_000),
    ("B", 1),
];

pub fn parse_size(written: &str) -> Result<u64, String> {
    let upper = written.trim().to_ascii_uppercase();
    let (number, scale) = UNITS
        .iter()
        .find_map(|(unit, scale)| upper.strip_suffix(unit).map(|number| (number, *scale)))
        .ok_or_else(|| format!("{written}: give a size such as 500GB, in B, KB, MB, GB or TB"))?;
    let number: u64 = number
        .trim()
        .parse()
        .map_err(|_| format!("{written}: give a whole number before the unit, such as 500GB"))?;
    let bytes = number
        .checked_mul(scale)
        .ok_or_else(|| format!("{written}: too large"))?;
    if bytes == 0 {
        return Err(format!("{written}: must be more than nothing"));
    }
    Ok(bytes)
}

pub fn parse_bandwidth(written: &str) -> Result<u64, String> {
    let per_day = written
        .trim()
        .to_ascii_lowercase()
        .strip_suffix("/day")
        .map(str::to_owned)
        .ok_or_else(|| format!("{written}: give an amount per day, such as 50GB/day"))?;
    parse_size(&per_day).map_err(|_| format!("{written}: give an amount per day, such as 50GB/day"))
}

pub fn size(bytes: u64) -> String {
    let (unit, scale) = UNITS
        .iter()
        .find(|(_, scale)| bytes >= *scale && bytes.is_multiple_of(*scale))
        .copied()
        .unwrap_or(("B", 1));
    format!("{} {unit}", bytes / scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_read_and_written_in_powers_of_a_thousand() {
        assert_eq!(parse_size("500GB"), Ok(500_000_000_000));
        assert_eq!(parse_size("8 gb"), Ok(8_000_000_000));
        assert_eq!(parse_size("2TB"), Ok(2_000_000_000_000));
        assert_eq!(parse_bandwidth("50GB/day"), Ok(50_000_000_000));
        for refused in ["500", "0GB", "1.5GB", "500GiB", "-1GB", "99999999999TB"] {
            assert!(parse_size(refused).is_err(), "{refused}");
        }
        assert!(parse_bandwidth("50GB").is_err());
        assert_eq!(size(500_000_000_000), "500 GB");
        assert_eq!(size(1_500_000_000), "1500 MB");
        assert_eq!(size(7), "7 B");
    }
}
