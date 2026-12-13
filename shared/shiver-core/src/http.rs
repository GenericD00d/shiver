//! Shiver's own http calls: one pooled client that never follows redirects, and bounded body reads.
//!
//! No redirects, because a `307` on `/login` would resend the password to wherever the server
//! names. No unbounded bodies, because every server Shiver talks to is untrusted.

use std::{sync::OnceLock, time::Duration};

use futures_util::StreamExt;
use serde_json::Value;

/// The most Shiver reads from one json answer.
pub const MAX_BODY: usize = 1024 * 1024;

/// How long any one request may take. Callers may shorten it per request.
const TIMEOUT: Duration = Duration::from_secs(20);

/// The shared client, built once so connections and TLS configuration are reused.
pub fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("Shiver/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("a client with no custom TLS configuration always builds")
    })
}

/// The body, or `None` once it exceeds `limit` bytes (declared or actual) or the stream fails.
pub async fn bytes_within_limit(response: reqwest::Response, limit: usize) -> Option<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return None;
    }

    let mut body = Vec::new();
    let mut stream = response.bytes_stream();

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.ok()?;

        if body.len() + chunk.len() > limit {
            return None;
        }

        body.extend_from_slice(&chunk);
    }

    Some(body)
}

/// The body as json, read within [`MAX_BODY`].
pub(crate) async fn json_within_limit(response: reqwest::Response) -> Option<Value> {
    serde_json::from_slice(&bytes_within_limit(response, MAX_BODY).await?).ok()
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use super::*;

    /// A one-thread http server answering each request with `answer(path)`, recording the paths.
    fn serve(answer: fn(&str) -> String) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let paths = Arc::new(Mutex::new(Vec::new()));
        let seen = paths.clone();

        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();

                reader.read_line(&mut line).unwrap();

                let path = line.split(' ').nth(1).unwrap_or_default().to_string();

                while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                    line.clear();
                }
                seen.lock().unwrap().push(path.clone());

                let _ = (&stream).write_all(answer(&path).as_bytes());
            }
        });

        (base, paths)
    }

    // AGENTS.md: "Shiver's own http calls never follow a redirect".
    #[tokio::test]
    async fn a_redirect_is_returned_not_followed() {
        let (base, paths) = serve(|path| {
            match path {
            "/login" => "HTTP/1.1 307 Temporary Redirect\r\nLocation: /elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
            _ => "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".into(),
        }
        });
        let response = client()
            .post(format!("{base}/login"))
            .body("password")
            .send()
            .await
            .unwrap();

        assert_eq!(response.status(), 307);
        assert_eq!(*paths.lock().unwrap(), ["/login"]);
    }

    // AGENTS.md: "... and read bounded bodies".
    #[tokio::test]
    async fn bodies_past_the_limit_are_refused_declared_or_not() {
        let (base, _) = serve(|path| match path {
            "/declared" => {
                "HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n".to_string()
                    + &"x".repeat(100)
            }
            "/streamed" => {
                "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_string() + &"x".repeat(100)
            }
            _ => {
                "HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n".to_string()
                    + &"x".repeat(10)
            }
        });
        let get = |path: &str| client().get(format!("{base}{path}")).send();

        assert_eq!(
            bytes_within_limit(get("/declared").await.unwrap(), 50).await,
            None
        );
        assert_eq!(
            bytes_within_limit(get("/streamed").await.unwrap(), 50).await,
            None
        );
        assert_eq!(
            bytes_within_limit(get("/small").await.unwrap(), 50).await,
            Some(b"xxxxxxxxxx".to_vec())
        );
    }
}
