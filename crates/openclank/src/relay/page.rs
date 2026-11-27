//! The phone's page as the relay serves it: its HTML, stylesheet, scripts,
//! WebAssembly and font, embedded in the binary, under a security policy
//! that allows its own files alone. The script and the
//! WebAssembly are kept gzipped and served so; each file carries a tag of
//! its bytes, so a browser that has it already is told it hasn't changed.

use bytes::Bytes;
use http_body_util::Full;
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};

/// The page's security policy: its own files and nothing else, its
/// WebAssembly allowed to compile.
const POLICY: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; \
    style-src 'self'; font-src 'self'; connect-src 'self'; base-uri 'none'; \
    form-action 'none'; frame-ancestors 'none'";

/// A file of the page.
struct File {
    path: &'static str,
    kind: &'static str,
    gzipped: bool,
    bytes: &'static [u8],
    /// A tag of its bytes, for a browser to ask whether it changed.
    tag: u64,
}

/// FNV-1a of `bytes`: enough to tell one build's file from another's.
const fn tag(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut at = 0;
    while at < bytes.len() {
        hash = (hash ^ bytes[at] as u64).wrapping_mul(0x0100_0000_01b3);
        at += 1;
    }
    hash
}

/// The page's file at `path`, as `kind`, embedded as it's sent.
macro_rules! file {
    ($path:literal, $kind:literal, $gzipped:literal, $source:literal) => {{
        const BYTES: &[u8] = include_bytes!($source);
        File {
            path: $path,
            kind: $kind,
            gzipped: $gzipped,
            bytes: BYTES,
            tag: tag(BYTES),
        }
    }};
}

const FILES: [File; 8] = [
    file!("/", "text/html; charset=utf-8", false, "page/index.html"),
    file!(
        "/start.js",
        "text/javascript; charset=utf-8",
        false,
        "page/start.js"
    ),
    file!(
        "/page.css",
        "text/css; charset=utf-8",
        false,
        "page/page.css"
    ),
    file!(
        "/openclank_page.js",
        "text/javascript; charset=utf-8",
        true,
        "page/openclank_page.js.gz"
    ),
    file!(
        "/openclank_page_bg.wasm",
        "application/wasm",
        true,
        "page/openclank_page_bg.wasm.gz"
    ),
    file!(
        "/hack-regular.woff2",
        "font/woff2",
        false,
        "page/hack-regular.woff2"
    ),
    file!(
        "/hack-bold.woff2",
        "font/woff2",
        false,
        "page/hack-bold.woff2"
    ),
    file!(
        "/hack-license.txt",
        "text/plain; charset=utf-8",
        false,
        "page/hack-license.txt"
    ),
];

/// The page's file `request` asks for, or `None` when it asks for
/// something else.
pub(super) fn file<B>(request: &Request<B>) -> Option<Response<Full<Bytes>>> {
    if request.method() != Method::GET {
        return None;
    }
    let file = FILES
        .iter()
        .find(|file| file.path == request.uri().path())?;
    let tag = format!("\"{:016x}\"", file.tag);
    let unchanged = request
        .headers()
        .get(header::IF_NONE_MATCH)
        .is_some_and(|asked| asked.as_bytes() == tag.as_bytes());
    let mut response = if unchanged {
        let mut response = Response::new(Full::default());
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        response
    } else {
        Response::new(Full::new(Bytes::from_static(file.bytes)))
    };
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(file.kind));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(POLICY),
    );
    // Asked again each time, and sent again only when it changed.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    if let Ok(tag) = HeaderValue::from_str(&tag) {
        headers.insert(header::ETAG, tag);
    }
    if file.gzipped {
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    Some(response)
}
