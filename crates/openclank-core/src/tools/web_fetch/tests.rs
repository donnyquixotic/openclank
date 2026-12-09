use serde_json::{Value, json};

use super::*;

fn validate(url: &str) -> Result<WebFetchArgs, Refused> {
    match json!({ "url": url }) {
        Value::Object(args) => WebFetchArgs::validate(&args),
        _ => unreachable!(),
    }
}

#[test]
fn http_is_upgraded_and_public_hosts_pass() {
    let call = validate("http://docs.rs/serde?x=1#top").unwrap();
    assert_eq!(call.url().as_str(), "https://docs.rs/serde?x=1#top");
    assert_eq!(call.host(), "docs.rs");
    for url in [
        "https://example.com",
        "https://192.168.1.10/x",
        "https://[2001:db8::1]/",
    ] {
        assert!(validate(url).is_ok(), "{url}");
    }
}

#[test]
fn local_hosts_credentials_and_other_schemes_are_refused() {
    for (url, refused) in [
        ("https://localhost:8080/", Refused::Local),
        ("https://LOCALHOST./", Refused::Local),
        ("https://app.localhost/", Refused::Local),
        ("https://intranet/", Refused::Local),
        ("https://user:secret@example.com/", Refused::Credentials),
        ("https://token@example.com/", Refused::Credentials),
        ("ftp://example.com/", Refused::NotUrl),
        ("file:///etc/passwd", Refused::NotUrl),
        ("example.com", Refused::NotUrl),
    ] {
        assert_eq!(validate(url), Err(refused), "{url}");
    }
    let extra = json!({ "url": "https://example.com", "prompt": "x" });
    assert_eq!(
        WebFetchArgs::validate(extra.as_object().unwrap())
            .unwrap_err()
            .to_string(),
        "`prompt` is not an argument this tool takes"
    );
}

fn page(text: &str, cut: bool) -> Fetched {
    Fetched::Page(Page {
        url: Url::parse("https://example.com/final").unwrap(),
        text: text.to_owned(),
        cut,
    })
}

#[test]
fn a_result_names_the_page_and_notes_a_cut() {
    let asked = Url::parse("https://example.com/").unwrap();
    let redactor = Redactor::default();
    assert_eq!(
        result(&asked, &page("Hello", false), &redactor),
        "Fetched https://example.com/final.\n\nHello"
    );
    assert!(
        result(&asked, &page("Hello", true), &redactor)
            .ends_with("[The download stopped at 5 MB.]")
    );
    let long = "é".repeat(MAX_TEXT_BYTES);
    let shown = result(&asked, &page(&long, true), &redactor);
    assert!(
        shown.ends_with("[Cut at 100 KB of 200 KB of text; web_fetch can't return the rest.]"),
        "{}",
        &shown[shown.len() - 60..]
    );
    // The heading and the note are all that is added to the cut text.
    assert!(shown.len() < MAX_TEXT_BYTES + 150);
    let target = Url::parse("https://other.example/").unwrap();
    assert_eq!(
        result(&asked, &Fetched::Redirect(target), &redactor),
        "https://example.com/ redirects to https://other.example/, on another host; fetch that URL to follow it."
    );
}

#[test]
fn a_key_across_the_cut_is_redacted_before_the_text_is_cut() {
    let key = "fixture-key-0123456789abcdefghijklmnop";
    let mut redactor = Redactor::new();
    redactor.add_key(key).unwrap();
    let text = format!(
        "{}{key}{}",
        "a".repeat(MAX_TEXT_BYTES - 10),
        "b".repeat(100)
    );
    let asked = Url::parse("https://example.com/").unwrap();
    let shown = result(&asked, &page(&text, false), &redactor);
    assert!(!shown.contains(&key[..6]), "{}", &shown[shown.len() - 80..]);
}
