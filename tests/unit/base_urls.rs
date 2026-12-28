//! Which base URLs a client takes.

use super::support::API_KEY;
use crate::Client;
use crate::base_url::BaseUrl;
use crate::contract::BASE_URL;

#[test]
fn base_urls() {
    const ABSOLUTE: &str = "must be an absolute URL, such as https://api.lexq.io";
    const HTTPS: &str =
        "must use https. Plain http is accepted only for localhost, 127.0.0.1, and [::1]";
    const QUERY: &str = "must not have a query or a fragment";
    const PORT: &str = "must have a port from 1 to 65535";
    const CREDENTIALS: &str =
        "must not carry credentials. Give the API key to Client::new or Client::builder";
    for (url, problem) in [
        ("https://api.lexq.io", ""),
        ("HTTPS://API.LEXQ.IO:8443/prefix", ""),
        ("https://203.0.113.7", ""),
        ("https://[2001:db8::1]", ""),
        ("http://localhost", ""),
        ("HTTP://LOCALHOST:8080", ""),
        ("http://127.0.0.1:1", ""),
        ("http://[::1]:65535/", ""),
        ("http://api.lexq.io", HTTPS),
        ("http://127.0.0.2", HTTPS),
        ("http://[::2]", HTTPS),
        ("http://localhost.example.com", HTTPS),
        ("ftp://api.lexq.io", HTTPS),
        ("api.lexq.io", ABSOLUTE),
        ("//api.lexq.io", ABSOLUTE),
        ("https:api.lexq.io", ABSOLUTE),
        ("https://", ABSOLUTE),
        ("https:///path", ABSOLUTE),
        ("https://:443", ABSOLUTE),
        ("", ABSOLUTE),
        ("https://api.lexq.io/a b", ABSOLUTE),
        ("https://api.lexq.io\n", ABSOLUTE),
        ("https://api.lexq.io/\u{20ac}", ABSOLUTE),
        ("https://api,lexq.io", ABSOLUTE),
        ("https://[::1", ABSOLUTE),
        ("https://[::1]x", ABSOLUTE),
        ("https://[localhost]", ABSOLUTE),
        ("https://[]", ABSOLUTE),
        ("https://api.lexq.io:port", PORT),
        ("https://api.lexq.io:+80", PORT),
        ("https://api.lexq.io:0", PORT),
        ("https://api.lexq.io:65536", PORT),
        ("https://api.lexq.io:443:443", PORT),
        ("https://api.lexq.io/?q=1", QUERY),
        ("https://api.lexq.io?", QUERY),
        ("https://api.lexq.io/#top", QUERY),
        ("https://user:secret@api.lexq.io", CREDENTIALS),
    ] {
        let want =
            if problem.is_empty() { String::new() } else { format!("the base URL {problem}") };
        let got = BaseUrl::read(url).err().map(|error| error.to_string()).unwrap_or_default();
        assert_eq!(got, want, "{url}");
    }
}

#[test]
fn ports() {
    for (url, port) in [
        ("https://api.lexq.io", 443),
        ("https://api.lexq.io:/", 443),
        ("https://api.lexq.io:8443", 8443),
        ("http://localhost", 80),
        ("http://[::1]:08080", 8080),
    ] {
        assert_eq!(BaseUrl::read(url).ok().map(|base| base.port), Some(port), "{url}");
    }
}

#[test]
fn a_client_goes_to_lexq_unless_it_is_told_otherwise() {
    let client = Client::new(API_KEY).unwrap();
    assert_eq!((client.0.base.host.as_str(), client.0.base.port), ("api.lexq.io", 443));
    assert!(client.0.base.https && BASE_URL == "https://api.lexq.io");
}
