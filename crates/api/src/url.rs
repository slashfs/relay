//! Provider base URLs, checked so credentials only travel over TLS.

use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;

use url::{Host, Url};

/// A URL that this crate won't send credentials to.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid provider URL {url:?}: {reason}")]
pub struct InvalidUrl {
    url: String,
    reason: &'static str,
}

/// A provider's base URL: `https://`, or `http://` on a loopback address.
///
/// Every sync API path is resolved against it, so
/// `https://example.com/slashfs` serves discovery at
/// `https://example.com/slashfs/.well-known/slashfs-provider`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProviderUrl(Url);

impl ProviderUrl {
    /// Parses and checks a base URL.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidUrl`] if `url` doesn't parse, carries a query,
    /// fragment or user name, or uses plain HTTP to a host that isn't
    /// loopback.
    pub fn parse(url: &str) -> Result<Self, InvalidUrl> {
        let invalid = |reason| InvalidUrl {
            url: url.to_owned(),
            reason,
        };
        let mut parsed = Url::parse(url).map_err(|_| invalid("not a URL"))?;
        check_transport(&parsed).map_err(invalid)?;
        if parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(invalid("a base URL can't have a query or fragment"));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(invalid("a base URL can't carry a user name or password"));
        }
        if !parsed.path().ends_with('/') {
            let path = format!("{}/", parsed.path());
            parsed.set_path(&path);
        }
        Ok(Self(parsed))
    }

    /// The URL of `path`, which must be relative (no leading `/`) and may
    /// end with a `?query`.
    pub(crate) fn join(&self, path: &str) -> Url {
        let (path, query) = match path.split_once('?') {
            Some((path, query)) => (path, Some(query)),
            None => (path, None),
        };
        let mut url = self.0.clone();
        let joined = format!("{}{path}", self.0.path());
        url.set_path(&joined);
        url.set_query(query);
        url
    }

    /// The base URL as text, always ending with `/`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl FromStr for ProviderUrl {
    type Err = InvalidUrl;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for ProviderUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.as_str())
    }
}

/// Checks a storage endpoint from a drive record against the same transport rule.
pub(crate) fn check_endpoint(endpoint: &str) -> Result<(), InvalidUrl> {
    let invalid = |reason| InvalidUrl {
        url: endpoint.to_owned(),
        reason,
    };
    let parsed = Url::parse(endpoint).map_err(|_| invalid("not a URL"))?;
    check_transport(&parsed).map_err(invalid)
}

fn check_transport(url: &Url) -> Result<(), &'static str> {
    match url.scheme() {
        "https" => Ok(()),
        "http" if is_loopback(url) => Ok(()),
        "http" => Err("plain HTTP is allowed only on a loopback address"),
        _ => Err("use https://"),
    }
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_https_and_loopback_http() {
        for url in [
            "https://fs.example.com",
            "http://127.0.0.1:8080",
            "http://[::1]:9000/",
            "http://localhost:3000",
        ] {
            assert!(ProviderUrl::parse(url).is_ok(), "{url}");
        }
    }

    #[test]
    fn refuses_plain_http_to_remote_hosts_and_other_schemes() {
        for url in [
            "http://fs.example.com",
            "http://10.0.0.1",
            "ftp://fs.example.com",
            "https://user:pw@fs.example.com",
            "https://fs.example.com/?x=1",
            "not a url",
        ] {
            assert!(ProviderUrl::parse(url).is_err(), "{url}");
        }
    }

    #[test]
    fn paths_are_resolved_below_the_base_path() {
        let base = ProviderUrl::parse("https://example.com/slashfs").expect("valid");

        assert_eq!(
            base.join("v1/drives").as_str(),
            "https://example.com/slashfs/v1/drives"
        );
        assert_eq!(
            base.join("v1/drives/d1/entries?after=0&kind=log").as_str(),
            "https://example.com/slashfs/v1/drives/d1/entries?after=0&kind=log"
        );
        assert_eq!(
            ProviderUrl::parse("https://example.com")
                .expect("valid")
                .join(".well-known/slashfs-provider")
                .as_str(),
            "https://example.com/.well-known/slashfs-provider"
        );
    }
}
