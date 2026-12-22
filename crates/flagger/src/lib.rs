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
    pub fn holds<K: AsRef<[u8]>, V: AsRef<[u8]>>(
        &self,
        http_status: Option<u16>,
        response_headers: &[(K, V)],
    ) -> bool {
        let status_holds = self.statuses.is_empty()
            || http_status.is_some_and(|status| self.statuses.contains(&status));
        status_holds
            && self
                .headers
                .iter()
                .all(|(name, value)| has_header(response_headers, name, value))
    }
}

fn has_header<K: AsRef<[u8]>, V: AsRef<[u8]>>(
    response_headers: &[(K, V)],
    name: &str,
    value: &str,
) -> bool {
    response_headers.iter().any(|(header, given)| {
        header.as_ref().eq_ignore_ascii_case(name.as_bytes())
            && given
                .as_ref()
                .trim_ascii()
                .eq_ignore_ascii_case(value.as_bytes())
    })
}

pub fn flagger_flags<K: AsRef<[u8]>, V: AsRef<[u8]>>(
    http_status: Option<u16>,
    response_headers: &[(K, V)],
) -> Vec<Flag> {
    let mut flags = Vec::new();
    for rule in RULES {
        if !flags.contains(&rule.flag) && rule.holds(http_status, response_headers) {
            flags.push(rule.flag);
        }
    }
    flags
}

pub fn flags<K: AsRef<[u8]>, V: AsRef<[u8]>>(
    http_status: Option<u16>,
    response_headers: &[(K, V)],
    flag: Option<&str>,
) -> Vec<String> {
    flag.into_iter()
        .map(str::to_owned)
        .chain(
            flagger_flags(http_status, response_headers)
                .into_iter()
                .map(|flag| flag.as_str().to_owned()),
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_rules_with_the_same_flag_give_it_once() {
        let headers = [
            ("cf-mitigated", "challenge"),
            ("x-amzn-waf-action", "challenge"),
        ];
        assert_eq!(flagger_flags(Some(403), &headers), [Flag::Blocked]);
    }

    #[test]
    fn a_rule_on_a_status_never_holds_without_one() {
        let headers = [("x-datadome", "protected")];
        assert!(flagger_flags(None, &headers).is_empty());
    }
}
