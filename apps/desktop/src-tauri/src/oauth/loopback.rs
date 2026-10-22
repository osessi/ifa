//! One-shot loopback redirect (RFC 8252 §7.3): a listener on `127.0.0.1:<random port>` that
//! takes one `GET /callback`, then closes. Never logs the request (it carries the code).

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;
use zeroize::{Zeroize, Zeroizing};

/// Longest request head read from the browser.
const MAX_HEAD: usize = 8 * 1024;
/// A connection that sends nothing (a browser's pre-connection) is dropped after this.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

const PAGE_OK: &str = "<!doctype html><meta charset=\"utf-8\"><title>Ifa</title>\
<p>Connexion réussie, vous pouvez fermer cet onglet.</p>";
const PAGE_FAILED: &str = "<!doctype html><meta charset=\"utf-8\"><title>Ifa</title>\
<p>La connexion a échoué. Revenez dans les réglages d’Ifa pour réessayer.</p>";
const PAGE_NOT_FOUND: &str = "<!doctype html><meta charset=\"utf-8\"><title>Ifa</title>";

pub struct Loopback {
    listener: TcpListener,
    port: u16,
}

/// A valid callback: the authorization code, and the browser's connection, answered once the
/// code is exchanged.
pub struct Callback {
    pub code: Zeroizing<String>,
    stream: TcpStream,
}

impl Callback {
    /// Answers the browser with the fixed success or failure page.
    pub async fn finish(self, ok: bool) {
        let (status, page) = if ok {
            ("200 OK", PAGE_OK)
        } else {
            ("400 Bad Request", PAGE_FAILED)
        };
        write_page(self.stream, status, page).await;
    }
}

impl Loopback {
    pub async fn bind() -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        Ok(Self { listener, port })
    }

    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}/callback", self.port)
    }

    /// Waits at most `timeout` for `GET /callback`. Any other request gets a 404 and the wait
    /// goes on. The first callback ends it: with the expected `state` and a code, `Ok`;
    /// otherwise (wrong or missing state, an `error` from the server) the failure page and
    /// `Err`. The listener is closed when this returns.
    pub async fn wait(self, state: &str, timeout: Duration) -> Result<Callback, String> {
        tokio::time::timeout(timeout, async {
            loop {
                let (mut stream, _) = self
                    .listener
                    .accept()
                    .await
                    .map_err(|_| "sign-in callback failed".to_string())?;
                let Some(target) = read_get_target(&mut stream).await else {
                    write_page(stream, "404 Not Found", PAGE_NOT_FOUND).await;
                    continue;
                };
                let url = Url::parse(&format!("http://127.0.0.1{}", *target)).ok();
                let Some(url) = url.filter(|u| u.path() == "/callback") else {
                    write_page(stream, "404 Not Found", PAGE_NOT_FOUND).await;
                    continue;
                };
                let (mut code, mut got_state, mut error) = (None, None, false);
                for (k, v) in url.query_pairs() {
                    match &*k {
                        "code" => code = Some(Zeroizing::new(v.into_owned())),
                        "state" => got_state = Some(Zeroizing::new(v.into_owned())),
                        "error" => error = true,
                        _ => {}
                    }
                }
                let state_ok = got_state.is_some_and(|s| same(s.as_bytes(), state.as_bytes()));
                return match code.filter(|c| state_ok && !error && !c.is_empty()) {
                    Some(code) => Ok(Callback { code, stream }),
                    None => {
                        write_page(stream, "400 Bad Request", PAGE_FAILED).await;
                        Err("sign-in refused or state mismatch".to_string())
                    }
                };
            }
        })
        .await
        .map_err(|_| "sign-in timed out".to_string())?
    }
}

/// The request target of a `GET` (anything else: `None`), from a head of at most
/// [`MAX_HEAD`] bytes read within [`READ_TIMEOUT`]. The buffer is wiped.
async fn read_get_target(stream: &mut TcpStream) -> Option<Zeroizing<String>> {
    let mut buf = Zeroizing::new(Vec::with_capacity(1024));
    let read = tokio::time::timeout(READ_TIMEOUT, async {
        let mut chunk = [0u8; 1024];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < MAX_HEAD {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        chunk.zeroize();
        Some(())
    })
    .await;
    read.ok().flatten()?;
    let head = std::str::from_utf8(&buf).ok()?;
    let mut parts = head.lines().next()?.split(' ');
    match (parts.next(), parts.next(), parts.next()) {
        (Some("GET"), Some(target), Some(v))
            if target.starts_with('/') && v.starts_with("HTTP/") =>
        {
            Some(Zeroizing::new(target.to_string()))
        }
        _ => None,
    }
}

async fn write_page(mut stream: TcpStream, status: &str, page: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// Comparison whose time does not depend on where the values differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
