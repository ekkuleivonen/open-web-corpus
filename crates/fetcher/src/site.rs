use url::Url;

pub fn site(url: &Url) -> Option<String> {
    url.host_str().and_then(owc_address::site)
}
