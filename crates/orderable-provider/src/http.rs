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

/// An outgoing request. `Debug` hides the values of `authorization` and any
/// header whose name contains `secret`, `token`, `key` or `signature`.
///
/// ```
/// use orderable_provider::http::{HttpRequest, Method};
///
/// let request = HttpRequest::new(Method::Get, "https://api.test/v1/x").header("Authorization", "Bearer sk_live");
/// assert!(!format!("{request:?}").contains("sk_live"));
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
    name == "authorization"
        || ["secret", "token", "key", "signature"]
            .iter()
            .any(|part| name.contains(part))
}

impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let headers: Vec<(&str, &str)> = self
            .headers
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str(),
                    if is_sensitive(name) {
                        "<redacted>"
                    } else {
                        value.as_str()
                    },
                )
            })
            .collect();
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("headers", &headers)
            .field("body_len", &self.body.len())
            .finish()
    }
}

/// A response with any status. Adapters decide what a status means.
///
/// ```
/// use orderable_provider::http::HttpResponse;
///
/// let response = HttpResponse { status: 200, headers: vec![], body: b"{}".to_vec() };
/// assert!(response.is_success());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// Status code.
    pub status: u16,
    /// Header names and values.
    pub headers: Vec<(String, String)>,
    /// Body bytes.
    pub body: Vec<u8>,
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

    /// [`HttpClient`] over `reqwest` with rustls, `https` only and a total
    /// timeout per request.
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
                let response = builder.body(request.body).send().await.map_err(classify)?;
                let status = response.status().as_u16();
                let headers = response
                    .headers()
                    .iter()
                    .filter_map(|(name, value)| {
                        Some((name.to_string(), value.to_str().ok()?.to_owned()))
                    })
                    .collect();
                // The server answered, but losing the body leaves the outcome unknown.
                let body = response
                    .bytes()
                    .await
                    .map_err(|_| ProviderError::Ambiguous)?
                    .to_vec();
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
