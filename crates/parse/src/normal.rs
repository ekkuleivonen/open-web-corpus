use url::Url;

const TRACKING: [&str; 5] = ["gclid", "fbclid", "msclkid", "mc_eid", "mc_cid"];
const SESSION: [&str; 4] = ["phpsessid", "jsessionid", "cfid", "cftoken"];

pub fn normal_form(address: &Url) -> Url {
    let mut normal = address.clone();
    normal.set_fragment(None);
    let path = without_jsessionid(&consistent_percent(normal.path()));
    normal.set_path(&path);
    let query = normal
        .query()
        .map(normal_query)
        .filter(|query| !query.is_empty());
    normal.set_query(query.as_deref());
    normal
}

fn without_jsessionid(path: &str) -> String {
    path.split('/')
        .map(|segment| {
            let mut kept = segment.split(';').take(1).collect::<Vec<_>>();
            kept.extend(
                segment
                    .split(';')
                    .skip(1)
                    .filter(|parameter| !parameter.to_ascii_lowercase().starts_with("jsessionid=")),
            );
            kept.join(";")
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn is_dropped(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("utm_")
        || name.starts_with("aspsessionid")
        || TRACKING.contains(&name.as_str())
        || SESSION.contains(&name.as_str())
}

fn normal_query(query: &str) -> String {
    let mut settings: Vec<String> = query
        .split('&')
        .filter(|setting| !setting.is_empty())
        .map(consistent_percent)
        .filter(|setting| !is_dropped(setting.split('=').next().unwrap_or_default()))
        .collect();
    settings.sort_by(|a, b| {
        let name = |setting: &str| setting.split('=').next().unwrap_or_default().to_owned();
        name(a).cmp(&name(b))
    });
    settings.join("&")
}

pub fn consistent_percent(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = (bytes[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten()
            .filter(|hex| hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) => {
                out.push(byte as char);
                at += 3;
            }
            Some(byte) => {
                out.push_str(&format!("%{byte:02X}"));
                at += 3;
            }
            None => {
                let character = text[at..]
                    .chars()
                    .next()
                    .expect("at is on a character boundary");
                out.push(character);
                at += character.len_utf8();
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normal(text: &str) -> String {
        normal_form(&Url::parse(text).unwrap()).to_string()
    }

    #[test]
    fn spellings_of_one_page_meet_in_one_normal_form() {
        for text in [
            "https://example.com/shoes",
            "HTTPS://EXAMPLE.com:443/shoes",
            "https://example.com/shoes#reviews",
            "https://example.com/./shop/../shoes",
            "https://example.com/sh%6Fes",
            "https://example.com/shoes?",
            "https://example.com/shoes?utm_source=mail&utm_medium=x",
            "https://example.com/shoes?gclid=1&FBCLID=2&msclkid=3&mc_eid=4&mc_cid=5",
            "https://example.com/shoes?PHPSESSID=a&jsessionid=b&ASPSESSIONIDQA=c&CFID=d&CFTOKEN=e",
            "https://example.com/shoes;jsessionid=ABC123",
            "https://example.com/shoes;JSESSIONID=ABC123?utm_campaign=x#top",
        ] {
            assert_eq!(normal(text), "https://example.com/shoes", "{text}");
        }
    }

    #[test]
    fn query_settings_are_sorted_by_name_keeping_repeated_names_in_order() {
        assert_eq!(
            normal("https://example.com/?b=2&a=1&c=3&a=0"),
            "https://example.com/?a=1&a=0&b=2&c=3"
        );
        assert_eq!(
            normal("https://example.com/?flag&b=2"),
            "https://example.com/?b=2&flag"
        );
        assert_eq!(
            normal("https://example.com/?a=1&&b=2"),
            "https://example.com/?a=1&b=2"
        );
    }

    #[test]
    fn percent_escapes_are_made_consistent_and_nothing_else_is_rewritten() {
        assert_eq!(
            normal("https://example.com/%7euser"),
            "https://example.com/~user"
        );
        assert_eq!(
            normal("https://example.com/a%2fb"),
            "https://example.com/a%2Fb"
        );
        assert_eq!(
            normal("https://example.com/?q=a%2bb"),
            "https://example.com/?q=a%2Bb"
        );
        assert_eq!(
            normal("https://example.com/?q=a+b"),
            "https://example.com/?q=a+b"
        );
        assert_eq!(
            normal("https://example.com/?q=%7E"),
            "https://example.com/?q=~"
        );
        assert_eq!(
            normal("https://example.com/café"),
            "https://example.com/caf%C3%A9"
        );
        assert_eq!(
            normal("https://example.com/?q=50%+1"),
            "https://example.com/?q=50%+1"
        );
        assert_eq!(
            normal("https://example.com/a%+fb"),
            "https://example.com/a%+fb"
        );
        assert_eq!(
            normal("https://example.com/shoes;%6asessionid=ABC"),
            "https://example.com/shoes"
        );
        assert_eq!(
            normal("https://example.com/a;jsessionid=1;keep=2"),
            "https://example.com/a;keep=2"
        );
    }

    #[test]
    fn case_trailing_slashes_www_and_other_ports_are_left_as_written() {
        for text in [
            "https://example.com/wiki/Red_Dwarf",
            "https://example.com/wiki/Red_dwarf",
            "https://example.com/shoes/",
            "https://www.example.com/shoes",
            "https://example.com/?Q=Red",
            "http://example.com:8080/shoes",
            "https://example.com/?session=keep&sid=keep",
        ] {
            assert_eq!(normal(text), text, "{text}");
        }
    }
}
