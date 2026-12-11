//! A small HTTP seam for adapters, so they share one rule for telling a
//! request that never left ([`ProviderError::NotSent`]) from one whose
//! outcome is unknown ([`ProviderError::Ambiguous`]), and so tests can swap
//! the network for recorded fixtures.

use std::fmt;

use crate::{BoxFuture, ProviderError};

/// HTTP method.
///
/// ```
/// use orderable_provider::http::Method;
///
/// assert_eq!(Method::Post.as_str(), "POST");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Method {
    /// `GET`
    Get,
    /// `POST`
    Post,
    /// `PATCH`
    Patch,
    /// `DELETE`
    Delete,
}

impl Method {
    /// The method name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
}

/// An outgoing request. `Debug` hides the value of any header whose name
/// contains `authorization`, `cookie`, `password`, `secret`, `token`, `key`
/// or `signature`, prints the URL without its query string and shows the
/// body length instead of the body.
///
/// ```
/// use orderable_provider::http::{HttpRequest, Method};
///
/// let request = HttpRequest::new(Method::Get, "https://api.test/v1/x?token=abc").header("Authorization", "Bearer sk_live");
/// let shown = format!("{request:?}");
/// assert!(!shown.contains("sk_live") && !shown.contains("abc"));
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct HttpRequest {
    /// Method.
    pub method: Method,
    /// Absolute `https` URL.
    pub url: String,
    /// Header names and values.
    pub headers: Vec<(String, String)>,
    /// Body bytes.
    pub body: Vec<u8>,
}

impl HttpRequest {
    /// A request without headers or body.
    pub fn new(method: Method, url: impl Into<String>) -> Self {
        Self {
            method,
            url: url.into(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// Adds a header.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Sets the body.
    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }
}

fn is_sensitive(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "authorization",
        "cookie",
        "password",
        "secret",
        "token",
        "key",
        "signature",
    ]
    .iter()
    .any(|part| name.contains(part))
}

/// Header pairs with sensitive values replaced, for `Debug` output.
pub(crate) fn redacted(headers: &[(String, String)]) -> Vec<(&str, &str)> {
    headers
        .iter()
        .map(|(name, value)| {
            let shown = if is_sensitive(name) {
                "<redacted>"
            } else {
                value.as_str()
            };
            (name.as_str(), shown)
        })
        .collect()
}

impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let url = self.url.split(['?', '#']).next().unwrap_or_default();
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("url", &url)
            .field("headers", &redacted(&self.headers))
            .field("body_len", &self.body.len())
            .finish()
    }
}

/// A response with any status. Adapters decide what a status means. `Debug`
/// redacts headers like [`HttpRequest`] (and `set-cookie`) and shows the body
/// length instead of the body.
///
/// ```
/// use orderable_provider::http::HttpResponse;
///
/// let response = HttpResponse { status: 200, headers: vec![("Set-Cookie".into(), "sid=1".into())], body: b"{}".to_vec() };
/// assert!(response.is_success());
/// assert!(!format!("{response:?}").contains("sid=1"));
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// Status code.
    pub status: u16,
    /// Header names and values.
    pub headers: Vec<(String, String)>,
    /// Body bytes.
    pub body: Vec<u8>,
}

impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("headers", &redacted(&self.headers))
            .field("body_len", &self.body.len())
            .finish()
    }
}

impl HttpResponse {
    /// Status is 2xx.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Sends requests. A transport returns `Err` only for
/// [`ProviderError::NotSent`] (the request certainly never reached the
/// server) or [`ProviderError::Ambiguous`] (it may have); every HTTP status
/// comes back as `Ok`.
///
/// ```
/// use orderable_provider::BoxFuture;
/// use orderable_provider::ProviderError;
/// use orderable_provider::http::{HttpClient, HttpRequest, HttpResponse};
///
/// struct Offline;
/// impl HttpClient for Offline {
///     fn send<'a>(&'a self, _: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, ProviderError>> {
///         Box::pin(async { Err(ProviderError::NotSent) })
///     }
/// }
/// ```
pub trait HttpClient: Send + Sync {
    /// Sends one request.
    fn send<'a>(
        &'a self,
        request: HttpRequest,
    ) -> BoxFuture<'a, Result<HttpResponse, ProviderError>>;
}

#[cfg(feature = "reqwest")]
pub use self::reqwest_client::ReqwestClient;

#[cfg(feature = "reqwest")]
mod reqwest_client {
    use std::time::Duration;

    use super::{HttpClient, HttpRequest, HttpResponse, Method};
    use crate::{BoxFuture, ProviderError};

    /// Largest response body the client reads.
    const MAX_BODY: usize = 1 << 20;

    /// [`HttpClient`] over `reqwest` with rustls, `https` only and a total
    /// timeout per request. Response bodies are capped at 1 MiB; a longer
    /// body is [`ProviderError::Ambiguous`], since the server did answer.
    ///
    /// ```
    /// use std::time::Duration;
    /// use orderable_provider::http::ReqwestClient;
    ///
    /// let client = ReqwestClient::new(Duration::from_secs(30));
    /// assert!(client.is_ok());
    /// ```
    #[derive(Debug, Clone)]
    pub struct ReqwestClient {
        client: reqwest::Client,
    }

    impl ReqwestClient {
        /// Builds a client whose requests time out after `timeout`.
        ///
        /// # Errors
        ///
        /// [`ProviderError::InvalidRequest`] when the TLS backend cannot
        /// start.
        pub fn new(timeout: Duration) -> Result<Self, ProviderError> {
            let client = reqwest::Client::builder()
                .timeout(timeout)
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| ProviderError::InvalidRequest)?;
            Ok(Self { client })
        }
    }

    impl HttpClient for ReqwestClient {
        fn send<'a>(
            &'a self,
            request: HttpRequest,
        ) -> BoxFuture<'a, Result<HttpResponse, ProviderError>> {
            Box::pin(async move {
                let method = match request.method {
                    Method::Get => reqwest::Method::GET,
                    Method::Post => reqwest::Method::POST,
                    Method::Patch => reqwest::Method::PATCH,
                    Method::Delete => reqwest::Method::DELETE,
                };
                let mut builder = self.client.request(method, &request.url);
                for (name, value) in &request.headers {
                    builder = builder.header(name, value);
                }
                let mut response = builder.body(request.body).send().await.map_err(classify)?;
                let status = response.status().as_u16();
                let headers = response
                    .headers()
                    .iter()
                    .filter_map(|(name, value)| {
                        Some((name.to_string(), value.to_str().ok()?.to_owned()))
                    })
                    .collect();
                // The server answered, but losing or refusing the body leaves the outcome unknown.
                let mut body = Vec::new();
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|_| ProviderError::Ambiguous)?
                {
                    if body.len() + chunk.len() > MAX_BODY {
                        return Err(ProviderError::Ambiguous);
                    }
                    body.extend_from_slice(&chunk);
                }
                Ok(HttpResponse {
                    status,
                    headers,
                    body,
                })
            })
        }
    }

    /// A request that failed to build or to connect never reached the
    /// server; anything later may have.
    fn classify(error: reqwest::Error) -> ProviderError {
        if error.is_builder() || error.is_connect() {
            ProviderError::NotSent
        } else {
            ProviderError::Ambiguous
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_debug_hides_credentials_and_the_query() {
        let request = HttpRequest::new(Method::Get, "https://api.test/x?api_key=q1#frag")
            .header("Authorization", "Bearer a1")
            .header("Cookie", "c1")
            .header("X-Password", "p1")
            .header("Accept", "json");
        let shown = format!("{request:?}");
        for secret in ["a1", "c1", "p1", "q1", "frag"] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
        assert!(shown.contains("https://api.test/x") && shown.contains("json"));
    }

    #[test]
    fn response_debug_hides_cookies_and_the_body() {
        let response = HttpResponse {
            status: 200,
            headers: vec![("Set-Cookie".into(), "sid=s1".into())],
            body: b"card 4242".to_vec(),
        };
        let shown = format!("{response:?}");
        assert!(!shown.contains("s1") && !shown.contains("4242"));
        assert!(shown.contains("body_len: 9"));
    }
}
