//! Host tests for the HTTPS URL boundary used by shell wget.
extern crate alloc;
#[path = "../kernel/src/https_url.rs"]
mod https_url;

#[test]
fn accepts_host_port_path_and_query() {
    let url = https_url::parse_url("https://Example.COM:8443/a?x=1").unwrap();
    assert_eq!(url.host, "example.com");
    assert_eq!(url.port, 8443);
    assert_eq!(url.path, "/a?x=1");
    assert_eq!(https_url::parse_url("https://github.com").unwrap().path, "/");
    assert_eq!(https_url::parse_url("https://example.com?q=1").unwrap().path, "/?q=1");
}

#[test]
fn rejects_plaintext_credentials_and_header_injection() {
    for url in [
        "http://example.com/", "https://user@example.com/", "https://example.com/a\r\nHost:evil",
        "https://example.com/#fragment", "https://example.com:0/", "https://example.com:99999/",
        "https://-example.com/", "https://example..com/", "https://[::1]/",
    ] {
        assert!(https_url::parse_url(url).is_err(), "accepted {url}");
    }
}
