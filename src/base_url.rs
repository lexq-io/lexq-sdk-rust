//! Checks the base URL and makes the path of a request.

use std::fmt::Write as _;
use std::net::Ipv6Addr;

use hyper::Uri;
use hyper::header::HeaderValue;

use crate::error::ArgumentError;

const NOT_ABSOLUTE: ArgumentError =
    ArgumentError::new("the base URL must be an absolute URL, such as https://api.lexq.io");

/// Where the calls of a client go.
pub(crate) struct BaseUrl {
    pub(crate) https: bool,
    /// The host, without the brackets that a URL has around an IPv6 address.
    pub(crate) host: String,
    pub(crate) port: u16,
    /// The value of the `Host` header.
    pub(crate) authority: HeaderValue,
    /// The path that goes in front of the API's, with no slash at its end.
    path: String,
}

impl BaseUrl {
    /// Checks a base URL. The errors never quote it, because it could hold a password.
    pub(crate) fn read(text: &str) -> Result<BaseUrl, ArgumentError> {
        if !text.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(NOT_ABSOLUTE);
        }
        if text.contains(['?', '#']) {
            return Err(ArgumentError::new("the base URL must not have a query or a fragment"));
        }
        let (scheme, rest) = text.split_once("://").ok_or(NOT_ABSOLUTE)?;
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        if authority.contains('@') {
            return Err(ArgumentError::new(
                "the base URL must not carry credentials. Give the API key to Client::new or Client::builder",
            ));
        }

        let (host, port) = match authority.strip_prefix('[') {
            Some(rest) => {
                let (host, port) = rest.split_once(']').ok_or(NOT_ABSOLUTE)?;
                host.parse::<Ipv6Addr>().map_err(|_| NOT_ABSOLUTE)?;
                (host, port)
            }
            None => authority.split_at(authority.find(':').unwrap_or(authority.len())),
        };
        let is_name = |byte: u8| byte.is_ascii_alphanumeric() || b"-._".contains(&byte);
        if host.is_empty() || !(authority.starts_with('[') || host.bytes().all(is_name)) {
            return Err(NOT_ABSOLUTE);
        }

        let https = scheme.eq_ignore_ascii_case("https");
        let loopback =
            ["localhost", "127.0.0.1", "::1"].iter().any(|own| host.eq_ignore_ascii_case(own));
        if !https && !(scheme.eq_ignore_ascii_case("http") && loopback) {
            return Err(ArgumentError::new(
                "the base URL must use https. Plain http is accepted only for localhost, 127.0.0.1, and [::1]",
            ));
        }
        let port = match port.strip_prefix(':') {
            // A colon with no port after it means the port of the scheme.
            None if !port.is_empty() => return Err(NOT_ABSOLUTE),
            None | Some("") => {
                if https {
                    443
                } else {
                    80
                }
            }
            Some(digits) => digits
                .parse()
                .ok()
                .filter(|&port| port > 0 && digits.bytes().all(|byte| byte.is_ascii_digit()))
                .ok_or(ArgumentError::new("the base URL must have a port from 1 to 65535"))?,
        };

        let base = BaseUrl {
            https,
            host: host.to_owned(),
            port,
            authority: authority.trim_end_matches(':').try_into().map_err(|_| NOT_ABSOLUTE)?,
            path: path.trim_end_matches('/').to_owned(),
        };
        base.group("a").map_err(|_| NOT_ABSOLUTE)?;
        Ok(base)
    }

    /// Returns the target of a request that runs a policy group, with the group ID as one segment
    /// of the path.
    pub(crate) fn group(&self, group_id: &str) -> Result<Uri, ArgumentError> {
        match group_id {
            "" => return Err(ArgumentError::new("the group ID is empty")),
            "." => {
                return Err(ArgumentError::new(
                    r#"the group ID cannot be ".": in a URL it moves the request to another path"#,
                ));
            }
            ".." => {
                return Err(ArgumentError::new(
                    r#"the group ID cannot be "..": in a URL it moves the request to another path"#,
                ));
            }
            _ => {}
        }
        let mut target = format!("{}/api/v1/execution/groups/", self.path);
        for byte in group_id.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                target.push(char::from(byte));
            } else {
                // Writing to a string does not fail.
                _ = write!(target, "%{byte:02X}");
            }
        }
        // Every character is one that a path can hold, so only the length can be wrong.
        target.try_into().map_err(|_| ArgumentError::new("the group ID is too long for a URL"))
    }
}
