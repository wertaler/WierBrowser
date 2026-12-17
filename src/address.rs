//! Разбор ввода адресной строки. Вызывается только после нажатия Enter:
//! пока пользователь печатает, никаких сетевых запросов нет.

use url::Url;

pub fn resolve(input: &str) -> Option<Url> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if lower == "about:blank" {
        return Url::parse(text).ok();
    }
    if ["http://", "https://", "file://"]
        .iter()
        .any(|p| lower.starts_with(p))
    {
        return Url::parse(text).ok();
    }
    if !text.contains(char::is_whitespace) {
        let authority = text.split(['/', '?', '#']).next().unwrap_or("");
        if !authority.contains('@') {
            if let Ok(probe) = Url::parse(&format!("http://{text}")) {
                match probe.host() {
                    Some(url::Host::Ipv6(_)) => return Some(probe),
                    Some(url::Host::Ipv4(_)) if authority.matches('.').count() == 3 => {
                        return Some(probe);
                    }
                    Some(url::Host::Domain("localhost")) => return Some(probe),
                    Some(url::Host::Domain(d)) if looks_like_domain(d) => {
                        return Url::parse(&format!("https://{text}")).ok();
                    }
                    _ => {}
                }
            }
        }
    }
    let mut search = Url::parse("https://www.google.com/search").ok()?;
    search.query_pairs_mut().append_pair("q", text);
    Some(search)
}

fn looks_like_domain(host: &str) -> bool {
    match host.trim_end_matches('.').rsplit_once('.') {
        Some((name, tld)) => {
            !name.is_empty()
                && tld.len() >= 2
                && (tld.starts_with("xn--") || tld.chars().all(|c| c.is_ascii_alphabetic()))
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::resolve;

    fn r(s: &str) -> String {
        resolve(s).unwrap().to_string()
    }

    #[test]
    fn full_urls() {
        assert_eq!(r("https://servo.org/a?b=1"), "https://servo.org/a?b=1");
        assert_eq!(r("HTTP://Example.com"), "http://example.com/");
        assert_eq!(r("about:blank"), "about:blank");
    }

    #[test]
    fn bare_domains_get_https() {
        assert_eq!(r("servo.org"), "https://servo.org/");
        assert_eq!(
            r("  github.com/servo/servo "),
            "https://github.com/servo/servo"
        );
        assert_eq!(r("кремль.рф"), "https://xn--e1ajeds9e.xn--p1ai/");
    }

    #[test]
    fn local_addresses_stay_http() {
        assert_eq!(r("localhost:8000/x"), "http://localhost:8000/x");
        assert_eq!(r("192.168.1.1"), "http://192.168.1.1/");
        assert_eq!(r("[::1]:8080"), "http://[::1]:8080/");
    }

    #[test]
    fn everything_else_is_search() {
        assert!(r("погода завтра").starts_with("https://www.google.com/search?q="));
        assert!(r("rust").starts_with("https://www.google.com/search?q=rust"));
        assert!(r("3.14").starts_with("https://www.google.com/search?q=3.14"));
        assert!(r("user@mail.com").starts_with("https://www.google.com/search?q="));
    }

    #[test]
    fn script_schemes_are_not_executed() {
        assert!(r("javascript:alert(1)").starts_with("https://www.google.com/search?q="));
        assert!(r("data:text/html,hi").starts_with("https://www.google.com/search?q="));
    }

    #[test]
    fn empty() {
        assert!(resolve("   ").is_none());
    }
}
