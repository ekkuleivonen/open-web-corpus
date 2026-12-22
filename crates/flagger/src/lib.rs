use owc_store::CaptureRecord;

pub const FLAGGER_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    Blocked,
    LoginWall,
    Paywall,
    EmptyShell,
}

impl Flag {
    pub fn as_str(self) -> &'static str {
        match self {
            Flag::Blocked => "blocked",
            Flag::LoginWall => "login_wall",
            Flag::Paywall => "paywall",
            Flag::EmptyShell => "empty_shell",
        }
    }
}

pub struct Rule {
    pub flag: Flag,
    pub statuses: &'static [u16],
    pub headers: &'static [(&'static str, &'static str)],
}

pub const RULES: &[Rule] = &[
    Rule {
        flag: Flag::Blocked,
        statuses: &[],
        headers: &[("cf-mitigated", "challenge")],
    },
    Rule {
        flag: Flag::Blocked,
        statuses: &[],
        headers: &[("x-amzn-waf-action", "challenge")],
    },
    Rule {
        flag: Flag::Blocked,
        statuses: &[403],
        headers: &[("x-datadome", "protected")],
    },
];

impl Rule {
    pub fn holds(&self, record: &CaptureRecord) -> bool {
        let status_holds = self.statuses.is_empty()
            || record
                .http_status
                .is_some_and(|status| self.statuses.contains(&status));
        status_holds
            && self
                .headers
                .iter()
                .all(|(name, value)| has_header(record, name, value))
    }
}

fn has_header(record: &CaptureRecord, name: &str, value: &str) -> bool {
    record.response_headers.iter().any(|(header, given)| {
        header.eq_ignore_ascii_case(name.as_bytes())
            && given.trim_ascii().eq_ignore_ascii_case(value.as_bytes())
    })
}

pub fn flagger_flags(record: &CaptureRecord) -> Vec<Flag> {
    let mut flags = Vec::new();
    for rule in RULES {
        if !flags.contains(&rule.flag) && rule.holds(record) {
            flags.push(rule.flag);
        }
    }
    flags
}

pub fn flags(record: &CaptureRecord) -> Vec<String> {
    let mut result = Vec::new();
    if let Some(flag) = &record.flag {
        result.push(flag.clone());
    }
    for flag in flagger_flags(record) {
        let name = flag.as_str();
        if !result.iter().any(|existing| existing == name) {
            result.push(name.to_owned());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use owc_store::header;

    fn answered(status: Option<u16>, headers: &[(&str, &str)]) -> CaptureRecord {
        let mut record = CaptureRecord::new("https://example.com/", 0, "crawl");
        record.http_status = status;
        record.response_headers = headers
            .iter()
            .map(|(name, value)| header(name.as_bytes(), value.as_bytes()))
            .collect();
        record
    }

    #[test]
    fn two_rules_with_the_same_flag_give_it_once() {
        let record = answered(
            Some(403),
            &[
                ("cf-mitigated", "challenge"),
                ("x-amzn-waf-action", "challenge"),
            ],
        );
        assert_eq!(flagger_flags(&record), [Flag::Blocked]);
    }

    #[test]
    fn a_rule_on_a_status_never_holds_without_one() {
        let record = answered(None, &[("x-datadome", "protected")]);
        assert!(flagger_flags(&record).is_empty());
    }

    #[test]
    fn duplicate_blocked_flag_is_deduplicated() {
        let mut record = answered(Some(403), &[("cf-mitigated", "challenge")]);
        record.flag = Some("blocked".to_owned());
        assert_eq!(flags(&record), ["blocked"]);

        let mut other = answered(Some(403), &[("cf-mitigated", "challenge")]);
        other.flag = Some("http_error".to_owned());
        assert_eq!(flags(&other), ["http_error", "blocked"]);
    }
}
