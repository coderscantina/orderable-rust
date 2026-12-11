//! Provider webhook, confirmation and customer return routes.

use laravel::container::Inject;
use laravel::http::middleware::Throttle;
use laravel::http::{IntoResponse, Method, Redirect, Request, Response};
use laravel::routing::{Params, Router};
use orderable::lifecycle::TransitionError;
use orderable_provider::{ProviderError, Webhook};

use crate::Checkout;
use crate::checkout::{CheckoutError, encode, provider_failed};

/// Return route requests each client address may make a minute. Every one
/// looks a payment up with its provider, so the limit keeps anyone who knows
/// or guesses session ids from spending the provider's API quota. A customer
/// returns once or twice; the headroom is for visitors behind one address.
const RETURNS_PER_MINUTE: u32 = 30;

/// Registers the routes outside the `web` and `api` groups: no session, no
/// CSRF check, no prefix.
pub(crate) fn routes(route: &mut Router) {
    route.post("/orderable/webhooks/{provider}", webhook);
    route.on(
        &[Method::GET, Method::POST],
        "/orderable/confirm/{provider}",
        webhook,
    );
    route
        .get("/orderable/return/{provider}", customer_return)
        .middleware(Throttle::per_minute(RETURNS_PER_MINUTE).bucket("orderable-return"));
}

/// `POST /orderable/webhooks/{provider}` and `GET|POST
/// /orderable/confirm/{provider}`: verifies a provider notification, looks
/// the payment up and applies what the provider reports.
///
/// Answers 400 for an invalid webhook, 503 when the provider could not be
/// asked or other writers kept changing the session (so it retries), 404
/// for an unknown provider and 200 otherwise.
/// Evidence only ever comes from the provider lookup, never from the
/// request.
///
/// ```no_run
/// # fn link() -> laravel::Result<String> {
/// let url = laravel::url::route(orderable_laravel::webhook, "stripe")?;
/// # Ok(url) }
/// ```
pub async fn webhook(
    Params(provider_id): Params<String>,
    checkout: Inject<Checkout>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(provider) = checkout.providers.get(&provider_id) else {
        return Err(laravel::abort(404));
    };
    let ip = request.ip();
    let webhook = Webhook {
        headers: request
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                let value = value.to_str().ok()?;
                Some((name.as_str().to_owned(), value.to_owned()))
            })
            .collect(),
        body: request
            .content()
            .map(|body| body.to_vec())
            .unwrap_or_default(),
        query: request.uri().query().unwrap_or_default().to_owned(),
        remote_addr: (!ip.is_unspecified()).then_some(ip),
    };
    let reference = match provider.verify_webhook(&webhook).await {
        Ok(Some(reference)) => reference,
        Ok(None) => return Ok(ok()),
        Err(ProviderError::InvalidWebhook) => return Ok("Invalid webhook".with_status(400)),
        Err(error) => {
            laravel::report(provider_failed(error));
            return Ok(retry_later());
        }
    };
    match checkout
        .refresh_payment(&provider_id, &reference.provider_ref)
        .await
    {
        Ok(()) => Ok(ok()),
        Err(error) if error.downcast_ref::<ProviderError>().is_some() => {
            laravel::report(error);
            Ok(retry_later())
        }
        Err(error)
            if error.downcast_ref::<CheckoutError>() == Some(&CheckoutError::VersionConflict) =>
        {
            Ok(retry_later())
        }
        Err(error) if error.downcast_ref::<TransitionError>().is_some() => {
            laravel::report(error);
            Ok(ok())
        }
        Err(error) => Err(error),
    }
}

/// `GET /orderable/return/{provider}?session={id}`: the customer came back
/// from the provider. Looks the last attempt up, confirms an approval the
/// provider still waits for, then redirects to `ORDERABLE_RETURN_REDIRECT`.
///
/// The route is public, so each client address may call it 30 times a
/// minute, counted in the default cache store; more get a `429`. An unknown
/// session is a `404` and a known one a redirect, which tells a caller
/// whether an id exists. Session ids are the app's, so make them hard to
/// guess.
///
/// ```no_run
/// # fn link() -> laravel::Result<String> {
/// let url = laravel::url::route(orderable_laravel::customer_return, "paypal")?;
/// # Ok(url) }
/// ```
pub async fn customer_return(
    Params(_provider): Params<String>,
    checkout: Inject<Checkout>,
    request: Request,
) -> laravel::Result<Redirect> {
    let session_id = request
        .uri()
        .query()
        .and_then(|query| query_value(query, "session"))
        .ok_or_else(|| laravel::abort(404))?;
    if let Err(error) = checkout.refresh_last(&session_id, true).await {
        if error.downcast_ref::<CheckoutError>() == Some(&CheckoutError::SessionNotFound) {
            return Err(error);
        }
        laravel::report(error);
    }
    let target = checkout
        .config
        .return_redirect
        .replace("{session}", &encode(&session_id));
    Ok(Redirect::to(target))
}

fn ok() -> Response {
    "OK".into_response()
}

fn retry_later() -> Response {
    "Try again later".with_status(503)
}

/// The decoded value of `name` in a query string.
fn query_value(query: &str, name: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (decode(key)? == name).then(|| decode(value)).flatten()
    })
}

/// Decodes `+` and `%XX` escapes. Returns `None` for a broken escape or
/// bytes that aren't UTF-8.
fn decode(value: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(value.len());
    let mut input = value.bytes();
    while let Some(byte) = input.next() {
        bytes.push(match byte {
            b'+' => b' ',
            b'%' => {
                let high = char::from(input.next()?).to_digit(16)?;
                let low = char::from(input.next()?).to_digit(16)?;
                u8::try_from(high * 16 + low).ok()?
            }
            byte => byte,
        });
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_values_are_decoded() {
        let query = "provider=fake&session=checkout+17%2F%C3%A4";
        assert_eq!(
            query_value(query, "session").as_deref(),
            Some("checkout 17/ä")
        );
        assert_eq!(query_value(query, "missing"), None);
        assert_eq!(query_value("session=%G1", "session"), None);
    }
}
