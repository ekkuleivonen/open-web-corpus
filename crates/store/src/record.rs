use minicbor::bytes::{ByteArray, ByteVec};
use minicbor::{Decode, Encode};
use sha2::{Digest, Sha256};

pub const SIGNING_LABEL: &[u8] = b"owc:capture:v2";

pub type Header = (ByteVec, ByteVec);

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CaptureRecord {
    #[n(0)]
    pub version: u32,
    #[n(1)]
    pub url: String,
    #[n(2)]
    pub requested_url: String,
    #[n(3)]
    pub observed_at: i64,
    #[n(4)]
    pub crawl: String,
    #[n(5)]
    pub fetch_method: String,
    #[n(6)]
    pub http_status: Option<u16>,
    #[n(7)]
    pub flag: Option<String>,
    #[n(8)]
    pub request_headers: Vec<Header>,
    #[n(9)]
    pub response_headers: Vec<Header>,
    #[n(10)]
    pub redirect_url: Option<String>,
    #[n(11)]
    pub follows: Option<ByteArray<32>>,
    #[n(12)]
    pub media_type: Option<String>,
    #[n(13)]
    pub format: Option<String>,
    #[n(14)]
    pub byte_length: Option<u64>,
    #[n(15)]
    pub fingerprint: Option<ByteArray<32>>,
    #[n(16)]
    pub peer: ByteArray<32>,
    #[n(17)]
    pub response_time: Option<u64>,
    #[n(18)]
    pub body_sha256: Option<ByteArray<32>>,
    #[n(19)]
    pub fetch_country: Option<(String, String)>,
    #[n(20)]
    pub fleet_id: ByteArray<32>,
    #[n(21)]
    pub network_id: ByteArray<32>,
    #[n(22)]
    pub fleet_signature: ByteArray<64>,
    #[n(23)]
    pub fetch_browser: Option<String>,
}

impl CaptureRecord {
    pub fn new(url: &str, observed_at: i64, crawl: &str) -> CaptureRecord {
        CaptureRecord {
            version: 2,
            url: url.to_owned(),
            requested_url: url.to_owned(),
            observed_at,
            crawl: crawl.to_owned(),
            fetch_method: "http".to_owned(),
            http_status: None,
            flag: None,
            request_headers: Vec::new(),
            response_headers: Vec::new(),
            redirect_url: None,
            follows: None,
            media_type: None,
            format: None,
            byte_length: None,
            fingerprint: None,
            peer: ByteArray::from([0; 32]),
            response_time: None,
            body_sha256: None,
            fetch_country: None,
            fleet_id: [0; 32].into(),
            network_id: [0; 32].into(),
            fleet_signature: [0; 64].into(),
            fetch_browser: None,
        }
    }

    pub(crate) fn has_valid_fetch_method(&self) -> bool {
        match self.fetch_method.as_str() {
            "http" => self.fetch_browser.is_none(),
            "browser" => self.fetch_browser.as_deref().is_some_and(|browser| {
                !browser.trim().is_empty() && !browser.chars().any(char::is_control)
            }),
            _ => false,
        }
    }

    pub fn fleet_binding(&self) -> std::io::Result<owc_keys::FleetBinding> {
        Ok(owc_keys::FleetBinding {
            network_id: *self.network_id,
            fleet_id: iroh_base::EndpointId::from_bytes(&self.fleet_id)
                .map_err(std::io::Error::other)?,
            signature: iroh_base::Signature::from_bytes(&self.fleet_signature),
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        minicbor::to_vec(self).expect("encoding into memory cannot fail")
    }

    pub fn decode(bytes: &[u8]) -> Option<CaptureRecord> {
        minicbor::decode(bytes).ok()
    }

    pub fn flags(&self) -> Vec<String> {
        let headers: Vec<(&[u8], &[u8])> = self
            .response_headers
            .iter()
            .map(|(k, v)| (k.as_slice(), v.as_slice()))
            .collect();
        owc_flagger::flags(self.http_status, &headers, self.flag.as_deref())
    }
}

pub fn header(name: &[u8], value: &[u8]) -> Header {
    (ByteVec::from(name.to_vec()), ByteVec::from(value.to_vec()))
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub fn signed_message(encoded: &[u8]) -> Vec<u8> {
    [SIGNING_LABEL, encoded].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> CaptureRecord {
        let mut record =
            CaptureRecord::new("https://example.com/", 1_700_000_000_123_456_789, "r1");
        record.http_status = Some(200);
        record.request_headers = vec![header(b"user-agent", b"OWCBot/0.1.0")];
        record.response_headers = vec![
            header(b"set-cookie", b"a=1"),
            header(b"set-cookie", b"b=2"),
            header(b"x-raw", b"\xff\x00"),
        ];
        record.media_type = Some("text/html".to_owned());
        record.format = Some("html".to_owned());
        record.byte_length = Some(5);
        record.fingerprint = Some(ByteArray::from(sha256(b"hello")));
        record.peer = ByteArray::from([9; 32]);
        record
    }

    fn timed_sample() -> CaptureRecord {
        let mut record = sample();
        record.response_time = Some(250);
        record
    }

    fn hex(record: &CaptureRecord) -> String {
        record
            .encode()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    #[test]
    fn the_encoding_of_version_2_never_changes() {
        assert_eq!(hex(&sample()), include_str!("record.hex").trim());
    }

    #[test]
    fn the_encoding_of_a_response_time_never_changes() {
        assert_eq!(
            hex(&timed_sample()),
            include_str!("record_response_time.hex").trim()
        );
    }

    #[test]
    fn repeated_and_raw_headers_survive_in_order() {
        let record = timed_sample();
        let decoded = CaptureRecord::decode(&record.encode()).unwrap();
        assert_eq!(decoded, record);
        assert_eq!(decoded.response_headers.len(), 3);
    }

    #[test]
    fn fetch_browser_round_trips_without_changing_records_without_one() {
        let plain = sample();
        assert_eq!(plain.fetch_browser, None);
        assert_eq!(hex(&plain), include_str!("record.hex").trim());

        let mut record = plain;
        record.fetch_method = "browser".to_owned();
        record.fetch_browser = Some("HeadlessChrome/159.0.8154.112".to_owned());
        let encoded = record.encode();
        let decoded = CaptureRecord::decode(&encoded).unwrap();
        assert_eq!(decoded, record);
        assert_eq!(decoded.fetch_method, "browser");
        assert_eq!(
            decoded.fetch_browser.as_deref(),
            Some("HeadlessChrome/159.0.8154.112")
        );
    }
}
