//! The relay on a domain: TLS on port 443 with a certificate from Let's
//! Encrypt, kept in the relay's folder and renewed as it nears its end, and
//! port 80 sending every request to the same address over HTTPS. The
//! certificate is proved with the TLS-ALPN-01 challenge, answered on 443.

use std::io::{self, Write as _};
use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::StreamExt as _;
use http_body_util::Empty;
use hyper::header::{self, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls_acme::caches::DirCache;
use rustls_acme::{AcmeConfig, is_tls_alpn_challenge};
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio_rustls::LazyConfigAcceptor;
use tokio_rustls::rustls::server::Acceptor;

use super::RelayError;
use super::http;
use super::rooms::Rooms;

/// Serves `domain` on `secure`, port 443, and `plain`, port 80, keeping
/// its certificate in `cache`.
///
/// # Errors
///
/// Returns why a connection couldn't be accepted.
pub(super) async fn serve(
    domain: &str,
    cache: &Path,
    secure: TcpListener,
    plain: TcpListener,
    rooms: Arc<Rooms>,
) -> Result<(), RelayError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut state = AcmeConfig::new([domain])
        .cache(DirCache::new(cache.to_owned()))
        .directory_lets_encrypt(true)
        .state();
    let challenge = state.challenge_rustls_config_with_provider(Arc::clone(&provider));
    let configured = state.default_rustls_config_with_provider(provider);
    tokio::spawn(async move {
        while let Some(event) = state.next().await {
            if let Err(error) = event {
                // Best effort: the relay goes on, retrying by itself.
                let _ = writeln!(
                    io::stderr().lock(),
                    "openclank relay: the certificate: {error}"
                );
            }
        }
    });
    let open = http::connections();
    tokio::spawn(redirect(
        plain,
        format!("https://{domain}"),
        Arc::clone(&open),
    ));
    loop {
        let (stream, _) = secure.accept().await?;
        let Ok(permit) = Arc::clone(&open).try_acquire_owned() else {
            continue;
        };
        let (challenge, configured, rooms) = (
            Arc::clone(&challenge),
            Arc::clone(&configured),
            Arc::clone(&rooms),
        );
        tokio::spawn(async move {
            let handshake = async {
                let start = LazyConfigAcceptor::new(Acceptor::default(), stream).await?;
                if is_tls_alpn_challenge(&start.client_hello()) {
                    let mut answered = start.into_stream(challenge).await?;
                    answered.shutdown().await?;
                    return Ok(None);
                }
                start.into_stream(configured).await.map(Some)
            };
            if let Ok(Ok(Some(tls))) = tokio::time::timeout(http::REQUEST_WITHIN, handshake).await {
                http::serve(tls, rooms, Arc::new(permit)).await;
            }
        });
    }
}

/// Answers every request on `plain` with a permanent redirect to the same
/// path at `secure`, within the connections `open` allows.
async fn redirect(plain: TcpListener, secure: String, open: Arc<Semaphore>) {
    let secure: Arc<str> = secure.into();
    while let Ok((stream, _)) = plain.accept().await {
        let Ok(permit) = Arc::clone(&open).try_acquire_owned() else {
            continue;
        };
        let secure = Arc::clone(&secure);
        tokio::spawn(async move {
            let service = service_fn(move |request: hyper::Request<hyper::body::Incoming>| {
                let path = request
                    .uri()
                    .path_and_query()
                    .map_or("/", |path| path.as_str());
                let mut response = Response::new(Empty::<Bytes>::new());
                *response.status_mut() = StatusCode::PERMANENT_REDIRECT;
                if let Ok(to) = HeaderValue::from_str(&format!("{secure}{path}")) {
                    response.headers_mut().insert(header::LOCATION, to);
                }
                async move { Ok::<_, std::convert::Infallible>(response) }
            });
            let _ = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(http::REQUEST_WITHIN)
                .serve_connection(TokioIo::new(stream), service)
                .await;
            drop(permit);
        });
    }
}
