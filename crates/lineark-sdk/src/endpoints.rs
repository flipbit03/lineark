//! Every URL the SDK talks to, in one type.
//!
//! [`Endpoints::linear`] is Linear's production API. [`Endpoints::from_api_base`]
//! points the SDK at another host (an egress proxy, a mock server in tests), and
//! [`Endpoints::with_uploads_origin`] sets the file host that is trusted with the
//! token on downloads.
//!
//! A URL must be `https`, except on a loopback host (`localhost`, `127.0.0.0/8`,
//! `::1`), where plain `http` is allowed for mock servers: a typo must not send the
//! token in clear text. URLs with a username, password, query or fragment are
//! refused.

use crate::error::LinearError;
use url::{Host, Url};

/// The URLs the SDK talks to: GraphQL, OAuth, and the file host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    graphql: Url,
    api_base: Url,
    uploads_origin: Url,
}

impl Endpoints {
    /// Linear's production endpoints: `https://api.linear.app/graphql`,
    /// `https://api.linear.app/oauth/…`, and the file host `https://uploads.linear.app`.
    pub fn linear() -> Self {
        let api_base = Url::parse("https://api.linear.app/").expect("valid URL");
        Self {
            graphql: api_base.join("graphql").expect("valid URL"),
            api_base,
            uploads_origin: Url::parse("https://uploads.linear.app").expect("valid URL"),
        }
    }

    /// Endpoints under another API base: `{base}/graphql`, `{base}/oauth/token` and
    /// `{base}/oauth/revoke`. A path in `base` is kept
    /// (`https://proxy.example.com/linear` gives `…/linear/graphql`). The file host
    /// stays Linear's; change it with [`with_uploads_origin`](Self::with_uploads_origin).
    ///
    /// `base` is the API base, not the GraphQL URL: a path ending in `graphql` is
    /// refused (it would give `…/graphql/graphql`).
    pub fn from_api_base(base: &str) -> Result<Self, LinearError> {
        let mut api_base = parse_checked(base)?;
        if api_base.query().is_some() || api_base.fragment().is_some() {
            return Err(LinearError::Config(format!(
                "invalid API base {}: no query or fragment allowed",
                shown(&api_base)
            )));
        }
        if api_base.path().trim_end_matches('/').ends_with("/graphql") {
            return Err(LinearError::Config(format!(
                "invalid API base {}: its path ends in /graphql; pass the base URL, not \
                 the GraphQL endpoint (GraphQL is at {{base}}/graphql)",
                shown(&api_base)
            )));
        }
        if !api_base.path().ends_with('/') {
            let path = format!("{}/", api_base.path());
            api_base.set_path(&path);
        }
        let graphql = join(&api_base, "graphql");
        Ok(Self {
            graphql,
            api_base,
            uploads_origin: Self::linear().uploads_origin,
        })
    }

    /// Set the file host trusted with the token on downloads (its scheme, host and
    /// port; a path is ignored).
    pub fn with_uploads_origin(mut self, origin: &str) -> Result<Self, LinearError> {
        let mut url = parse_checked(origin)?;
        url.set_path("");
        url.set_query(None);
        url.set_fragment(None);
        self.uploads_origin = url;
        Ok(self)
    }

    /// The GraphQL endpoint.
    pub fn graphql(&self) -> &Url {
        &self.graphql
    }

    /// The OAuth token endpoint (`{base}/oauth/token`).
    pub fn oauth_token(&self) -> Url {
        join(&self.api_base, "oauth/token")
    }

    /// The OAuth revoke endpoint (`{base}/oauth/revoke`).
    pub fn oauth_revoke(&self) -> Url {
        join(&self.api_base, "oauth/revoke")
    }

    /// The file host trusted with the token on downloads.
    pub fn uploads_origin(&self) -> &Url {
        &self.uploads_origin
    }
}

impl Default for Endpoints {
    fn default() -> Self {
        Self::linear()
    }
}

fn join(base: &Url, path: &str) -> Url {
    base.join(path)
        .expect("a relative path joins onto a base URL")
}

/// A URL for an error message: scheme, host and port only, since a rejected URL may
/// hold credentials or a token in its userinfo, path or query.
fn shown(url: &Url) -> String {
    match url.host_str() {
        Some(host) => match url.port() {
            Some(port) => format!("'{}://{}:{}'", url.scheme(), host, port),
            None => format!("'{}://{}'", url.scheme(), host),
        },
        None => format!("'{}:…'", url.scheme()),
    }
}

/// Parse `s`, accepting `https` anywhere and `http` only on a loopback host. Errors
/// never echo `s` whole (see [`shown`]).
fn parse_checked(s: &str) -> Result<Url, LinearError> {
    let url = Url::parse(s).map_err(|e| LinearError::Config(format!("invalid URL: {e}")))?;
    if url.cannot_be_a_base() || url.host().is_none() {
        return Err(LinearError::Config(format!(
            "invalid URL {}: no host",
            shown(&url)
        )));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(LinearError::Config(format!(
            "invalid URL {}: credentials in the URL aren't allowed",
            shown(&url)
        )));
    }
    let loopback = match url.host() {
        Some(Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    match url.scheme() {
        "https" => Ok(url),
        "http" if loopback => Ok(url),
        "http" => Err(LinearError::Config(format!(
            "refusing plain http for {}: use https (http is allowed only for localhost, 127.0.0.0/8 and ::1)",
            shown(&url)
        ))),
        other => Err(LinearError::Config(format!(
            "unsupported URL scheme '{other}' in {}: use https",
            shown(&url)
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_endpoints() {
        let e = Endpoints::linear();
        assert_eq!(e.graphql().as_str(), "https://api.linear.app/graphql");
        assert_eq!(
            e.oauth_token().as_str(),
            "https://api.linear.app/oauth/token"
        );
        assert_eq!(
            e.oauth_revoke().as_str(),
            "https://api.linear.app/oauth/revoke"
        );
        assert_eq!(e.uploads_origin().as_str(), "https://uploads.linear.app/");
        assert_eq!(Endpoints::default(), e);
    }

    #[test]
    fn api_base_joins_paths() {
        for base in [
            "https://p.example.com/linear",
            "https://p.example.com/linear/",
        ] {
            let e = Endpoints::from_api_base(base).unwrap();
            assert_eq!(e.graphql().as_str(), "https://p.example.com/linear/graphql");
            assert_eq!(
                e.oauth_token().as_str(),
                "https://p.example.com/linear/oauth/token"
            );
            assert_eq!(
                e.oauth_revoke().as_str(),
                "https://p.example.com/linear/oauth/revoke"
            );
        }
        let e = Endpoints::from_api_base("https://p.example.com").unwrap();
        assert_eq!(e.graphql().as_str(), "https://p.example.com/graphql");
        assert_eq!(e.uploads_origin(), Endpoints::linear().uploads_origin());
    }

    #[test]
    fn api_base_refuses_plain_http_off_loopback() {
        for bad in [
            "http://example.com",
            "http://10.0.0.1:8080",
            "ftp://example.com",
            "not a url",
            "mailto:x@example.com",
            "https://user:pass@example.com",
            "https://example.com/?x=1",
            "https://example.com/#f",
            "https://api.linear.app/graphql",
            "https://p.example.com/linear/graphql/",
        ] {
            assert!(
                matches!(Endpoints::from_api_base(bad), Err(LinearError::Config(_))),
                "{bad}"
            );
        }
        for ok in [
            "http://127.0.0.1:1234",
            "http://localhost:1234",
            "http://[::1]:1234",
            "https://example.com",
        ] {
            assert!(Endpoints::from_api_base(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn config_errors_never_echo_secrets() {
        for bad in [
            "https://user:SECRET@proxy.example.com",
            "https://proxy.example.com/?token=SECRET",
            "http://example.com/SECRET",
            "https://proxy.example.com/SECRET/graphql",
            "ftp://SECRET@example.com",
        ] {
            let err = Endpoints::from_api_base(bad).unwrap_err().to_string();
            assert!(!err.contains("SECRET"), "{bad} -> {err}");
        }
    }

    #[test]
    fn uploads_origin_is_checked_and_trimmed() {
        let e = Endpoints::linear()
            .with_uploads_origin("http://127.0.0.1:9/some/path?x=1")
            .unwrap();
        assert_eq!(e.uploads_origin().as_str(), "http://127.0.0.1:9/");
        assert!(matches!(
            Endpoints::linear().with_uploads_origin("http://files.example.com"),
            Err(LinearError::Config(_))
        ));
    }
}
