//! Google Meet addresses in the forms people and Google write them.
//!
//! A meeting must open only in Protokol's Meet window, never in a browser,
//! however its link is written: https:// or http://, without a scheme
//! («meet.google.com/abc-defg-hij»), Google's short link
//! («g.co/meet/abc-defg-hij») or wrapped in Google's redirect
//! («https://www.google.com/url?q=https://meet.google.com/…», as links in
//! Meet's chat and in mail often are). Each comes back as
//! https://meet.google.com/…; anything else is not a Meet address.

use url::Url;

/// The https://meet.google.com/… address `text` leads to (a meeting or
/// Meet's start page), or None when it is not a Google Meet address
pub fn meet_link(text: &str) -> Option<Url> {
    link_in(text.trim(), 2)
}

fn link_in(text: &str, redirects: u8) -> Option<Url> {
    let lower = text.to_ascii_lowercase();
    let full = if lower.starts_with("https://") || lower.starts_with("http://") {
        text.to_string()
    } else if lower == "meet.google.com" || lower.starts_with("meet.google.com/") || lower.starts_with("g.co/meet/") {
        format!("https://{text}")
    } else {
        return None;
    };
    let url = Url::parse(&full).ok()?;
    if !matches!(url.scheme(), "https" | "http") || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    match url.host_str()? {
        "meet.google.com" => {
            let mut link = Url::parse("https://meet.google.com/").ok()?;
            link.set_path(url.path());
            link.set_query(url.query());
            link.set_fragment(url.fragment());
            Some(link)
        }
        "g.co" => {
            let code = url.path().strip_prefix("/meet/")?.trim_end_matches('/');
            is_meeting_code(code).then(|| Url::parse(&format!("https://meet.google.com/{}", code.to_ascii_lowercase())).ok())?
        }
        host if redirects > 0 && url.path() == "/url" && is_google_com(host) => {
            let target = url.query_pairs().find(|(k, _)| k == "q" || k == "url").map(|(_, v)| v.into_owned())?;
            link_in(target.trim(), redirects - 1)
        }
        _ => None,
    }
}

/// google.com and its subdomains (www.google.com), the hosts of Google's redirect
fn is_google_com(host: &str) -> bool {
    host == "google.com" || host.ends_with(".google.com")
}

/// «abc-defg-hij»: a meeting's code
pub fn is_meeting_code(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    parts.len() == 3
        && [3, 4, 3].iter().zip(&parts).all(|(n, p)| p.len() == *n && p.chars().all(|c| c.is_ascii_alphabetic()))
}

/// The meeting's code in a window title («Meet – abc-defg-hij»). Codes are
/// written in small letters, so words like «One-Time-Use» are not taken for one.
pub fn code_in(title: &str) -> Option<String> {
    title
        .split(|c: char| !(c.is_ascii_alphabetic() || c == '-'))
        .find(|w| is_meeting_code(w) && w.chars().all(|c| c == '-' || c.is_ascii_lowercase()))
        .map(str::to_string)
}

/// A browser window (its tab) showing Google Meet: Meet titles its tab
/// «Meet – abc-defg-hij» or «Meet – <the meeting's name>», and its start
/// page «Google Meet»
pub fn is_meet_title(title: &str) -> bool {
    let t = title.trim();
    t.starts_with("Meet –") || t.starts_with("Meet -") || t.starts_with("Meet:") || t.contains("Google Meet") || code_in(t).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(s: &str) -> Option<String> {
        meet_link(s).map(|u| u.to_string())
    }

    #[test]
    fn every_way_of_writing_a_meet_link_leads_to_the_meet_window() {
        let want = Some("https://meet.google.com/abc-defg-hij".to_string());
        assert_eq!(link("https://meet.google.com/abc-defg-hij"), want);
        assert_eq!(link("http://meet.google.com/abc-defg-hij"), want);
        assert_eq!(link("  meet.google.com/abc-defg-hij "), want);
        assert_eq!(link("HTTPS://Meet.Google.com/abc-defg-hij"), want);
        assert_eq!(link("https://g.co/meet/abc-defg-hij"), want);
        assert_eq!(link("g.co/meet/ABC-DEFG-HIJ"), want);
        assert_eq!(link("https://www.google.com/url?q=https://meet.google.com/abc-defg-hij&sa=D&source=calendar"), want);
        assert_eq!(link("https://www.google.com/url?q=https%3A%2F%2Fmeet.google.com%2Fabc-defg-hij%3Fhs%3D224"), Some("https://meet.google.com/abc-defg-hij?hs=224".to_string()));
        assert_eq!(link("https://meet.google.com/abc-defg-hij?authuser=1"), Some("https://meet.google.com/abc-defg-hij?authuser=1".to_string()));
        assert_eq!(link("https://meet.google.com/"), Some("https://meet.google.com/".to_string()));
    }

    #[test]
    fn other_addresses_are_not_meet() {
        assert_eq!(link("https://meet.google.com.evil.example/abc-defg-hij"), None);
        assert_eq!(link("https://evil.example/meet.google.com/abc-defg-hij"), None);
        assert_eq!(link("https://user@meet.google.com/abc-defg-hij"), None);
        assert_eq!(link("https://zoom.us/j/123"), None);
        assert_eq!(link("https://g.co/kgs/abc"), None);
        assert_eq!(link("https://g.co/meet/not-a-code-here"), None);
        assert_eq!(link("https://www.google.com/url?q=https://example.com/"), None);
        assert_eq!(link("https://evil.example/url?q=https://meet.google.com/abc-defg-hij"), None);
        assert_eq!(link("ftp://meet.google.com/abc-defg-hij"), None);
        assert_eq!(link("abc-defg-hij"), None);
        assert_eq!(link(""), None);
    }

    #[test]
    fn a_meeting_is_seen_in_a_browser_window_title() {
        assert_eq!(code_in("Meet – abc-defg-hij"), Some("abc-defg-hij".into()));
        assert_eq!(code_in("Meet - abc-defg-hij - Google Chrome - Робочий"), Some("abc-defg-hij".into()));
        assert_eq!(code_in("One-Time-Use codes"), None);
        assert_eq!(code_in("Документи"), None);
        assert!(is_meet_title("Meet – abc-defg-hij"));
        assert!(is_meet_title("Meet – Щотижнева нарада"));
        assert!(is_meet_title("Google Meet"));
        assert!(!is_meet_title("Meeting notes - Google Docs"));
        assert!(!is_meet_title("Пошта"));
    }
}
