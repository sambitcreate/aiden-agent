//! port-of: main/services/browser/sign-in-origin.test.ts

use aiden_browser::policies::normalize_sign_in_origin;

/// ts: a site name or https URL becomes its https origin
#[test]
fn a_site_name_or_https_url_becomes_its_https_origin() {
    for (site, expected) in [
        ("github.com", "https://github.com"),
        ("  GitHub.com  ", "https://github.com"),
        ("https://github.com/login?return_to=%2F", "https://github.com"),
        ("github.com/login", "https://github.com"),
        ("https://accounts.google.com:443/", "https://accounts.google.com"),
        ("https://github.com./", "https://github.com"),
        ("https://münchen.de", "https://xn--mnchen-3ya.de"),
    ] {
        assert_eq!(normalize_sign_in_origin(site).as_deref(), Ok(expected), "site={site}");
    }
}

/// ts: anything that isn't a public https site is refused with one plain message
#[test]
fn anything_that_isnt_a_public_https_site_is_refused_with_one_plain_message() {
    let long = format!("https://{}.com", "a".repeat(2_100));
    let refused = [
        "http://github.com",
        "ftp://github.com",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "https://ada@github.com",
        "https://ada:secret@github.com",
        "https://github.com:8443",
        "github.com:8080",
        "https://127.0.0.1",
        "https://2130706433",
        "https://0x7f000001",
        "https://0177.0.0.1",
        "https://[::1]",
        "https://[2001:db8::1]/login",
        "https://localhost",
        "localhost",
        "https://intranet.localhost",
        "https://LOCALHOST./",
        "intranet",
        "",
        "   ",
        long.as_str(),
    ];
    for site in refused {
        let err = normalize_sign_in_origin(site).expect_err(&format!("expected refusal for {site}"));
        assert_eq!(err, "Use an https site name like github.com.", "site={site}");
    }
}
