//! Signing in to a Sharkord server with `POST /login`, on the user's behalf.

use std::time::Duration;

use serde_json::Value;

use crate::{
    error::{Error, Result},
    http,
    text::presentable,
};

const LOGIN_TIMEOUT: Duration = Duration::from_secs(20);

/// Sharkord's codes are 34 characters; anything much longer is not one.
const RECOVERY_CODE_LIMIT: usize = 64;

/// What signing in gave. No `Debug`: both are secrets.
pub struct SignedIn {
    pub token: String,
    /// Only when the sign-in made the account (Sharkord 0.0.35 and newer): the one way to reset a
    /// forgotten password, answered this once, so it must reach the user.
    pub recovery_code: Option<String>,
}

/// A rail entry just added, and its new account's [`SignedIn::recovery_code`].
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Added<Entry> {
    #[serde(flatten)]
    pub entry: Entry,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_code: Option<String>,
}

/// `origin` plus the innermost cause of a transport failure (a certificate or DNS problem, say),
/// so "could not reach" says why.
pub(crate) fn unreachable(origin: &str, error: &(dyn std::error::Error + 'static)) -> Error {
    let mut cause = error;

    while let Some(inner) = cause.source() {
        cause = inner;
    }

    Error::Unreachable(format!("{origin} ({cause})"))
}

/// Exchanges a username and password for a session token. Refuses anything but https.
///
/// The body is serialised straight from the borrowed password (no `Value` holding a copy) and moved
/// into the request, so Shiver holds no second copy of it; reqwest's own buffer is outside its
/// control.
pub async fn sign_in(origin: &str, identity: &str, password: &str) -> Result<SignedIn> {
    if !origin.starts_with("https://") {
        return Err(Error::Refused(
            "Shiver will not send a password over http. Use an https address for this server."
                .into(),
        ));
    }

    #[derive(serde::Serialize)]
    struct Login<'a> {
        identity: &'a str,
        password: &'a str,
    }

    let body = serde_json::to_vec(&Login { identity, password })
        .map_err(|error| Error::InvalidInput(error.to_string()))?;

    let response = http::client()
        .post(format!("{origin}/login"))
        .timeout(LOGIN_TIMEOUT)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body)
        .send()
        .await
        .map_err(|error| unreachable(origin, &error))?;

    let status = response.status();
    let body = http::json_within_limit(response).await;

    if !status.is_success() {
        return Err(failure(origin, status, body));
    }

    body.as_ref()
        .and_then(signed_in)
        .ok_or_else(|| Error::NotSharkord(origin.to_string()))
}

/// The answer to a sign-in that worked. The code is shown to the user as Shiver's own words, so a
/// server only gets to put a code there.
fn signed_in(body: &Value) -> Option<SignedIn> {
    let is_code = |code: &&str| {
        (1..=RECOVERY_CODE_LIMIT).contains(&code.len())
            && code
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };

    Some(SignedIn {
        token: body.get("token")?.as_str()?.to_string(),
        recovery_code: body
            .get("recoveryCode")
            .and_then(Value::as_str)
            .filter(is_code)
            .map(str::to_string),
    })
}

/// Only a 4xx (bar 408 and 429) refuses the credentials; anything else is the server's trouble.
fn failure(origin: &str, status: reqwest::StatusCode, body: Option<Value>) -> Error {
    if !status.is_client_error() || matches!(status.as_u16(), 408 | 429) {
        return Error::Unreachable(format!("{origin} (it answered {status})"));
    }

    Error::Refused(body.map_or_else(
        || format!("The server refused the sign-in ({status})"),
        |body| login_error_message(&body),
    ))
}

/// Sharkord's `{ errors: { field: msg } }` or `{ error: msg }`, made presentable.
fn login_error_message(body: &Value) -> String {
    body.get("errors")
        .and_then(Value::as_object)
        .and_then(|errors| errors.values().find_map(Value::as_str))
        .or_else(|| body.get("error").and_then(Value::as_str))
        .and_then(presentable)
        .unwrap_or_else(|| "Could not sign in".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn refuses_to_send_a_password_over_http() {
        let refused = sign_in("http://chat.example.com", "someone", "hunter2").await;

        assert!(matches!(refused, Err(Error::Refused(message)) if message.contains("https")));
    }

    #[test]
    fn a_new_accounts_recovery_code_is_kept_if_it_is_one() {
        let code = |body: Value| signed_in(&body).map(|signed_in| signed_in.recovery_code);
        let real = "MRAK-2Z9D-XV8N-S1JW-62KN-GE53-01YS";

        assert_eq!(
            code(serde_json::json!({ "token": "t", "recoveryCode": real })),
            Some(Some(real.to_string()))
        );
        assert_eq!(code(serde_json::json!({ "token": "t" })), Some(None));

        for not_one in ["", "call 555 0100 to keep your account", &"A".repeat(65)] {
            assert_eq!(
                code(serde_json::json!({ "token": "t", "recoveryCode": not_one })),
                Some(None)
            );
        }

        assert_eq!(code(serde_json::json!({ "recoveryCode": real })), None);
    }

    #[test]
    fn only_a_client_error_refuses_the_credentials() {
        use reqwest::StatusCode;

        for (status, refused) in [
            (StatusCode::UNAUTHORIZED, true),
            (StatusCode::BAD_REQUEST, true),
            (StatusCode::TOO_MANY_REQUESTS, false),
            (StatusCode::BAD_GATEWAY, false),
            (StatusCode::FOUND, false),
        ] {
            let error = failure("https://chat.example.com", status, None);

            assert_eq!(matches!(error, Error::Refused(_)), refused, "{status}");
        }
    }

    #[test]
    fn a_refusal_uses_the_servers_own_wording() {
        let body = serde_json::json!({ "errors": { "identity": "Invalid credentials" } });

        assert_eq!(login_error_message(&body), "Invalid credentials");
        assert_eq!(
            login_error_message(&serde_json::json!({ "error": "Server is full" })),
            "Server is full"
        );
        assert_eq!(
            login_error_message(&serde_json::json!({})),
            "Could not sign in"
        );
    }
}
