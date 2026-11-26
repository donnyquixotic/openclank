//! The `web_fetch` adapter against an offline loopback server: HTML
//! rendered as text, a declared charset decoded, redirects within the host
//! followed and others named, the download bound, and failures.

// The crate only compiles as a test, and the attribute lets the test
// exemptions for `unwrap`, `expect` and `panic` apply to the helpers too.
#![cfg(test)]

use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use openclank_core::tools::web_fetch::{FetchError, Fetched, Fetcher, MAX_DOWNLOAD_BYTES};
use openclank_core::tools::{Stop, Stopped};
use openclank_providers::{Proxy, WebFetcher};
use reqwest::Url;
use tokio_util::sync::CancellationToken;

type Reply = (u16, Vec<(&'static str, String)>, Vec<u8>);

/// Answers each connection by its request path, keeping every request head.
struct Server {
    address: SocketAddr,
    heads: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn serve(answer: impl Fn(&str) -> Option<Reply> + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let heads = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&heads);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let head = read_head(&mut stream);
                let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                log.lock().unwrap().push(head);
                match answer(&path) {
                    Some(reply) => write_reply(&mut stream, reply),
                    // Holds the connection until the client leaves.
                    None => drop(stream.read(&mut [0; 1])),
                }
            }
        });
        Self { address, heads }
    }

    fn url(&self, path: &str) -> Url {
        Url::parse(&format!("http://{}{path}", self.address)).unwrap()
    }

    fn heads(&self) -> Vec<String> {
        self.heads.lock().unwrap().clone()
    }
}

fn read_head(stream: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 4096];
    while !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.read(&mut buffer).unwrap_or(0);
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..read]);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn write_reply(stream: &mut TcpStream, (status, headers, body): Reply) {
    let mut head = format!(
        "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        write!(head, "{name}: {value}\r\n").unwrap();
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).ok();
    stream.write_all(&body).ok();
}

fn ok(content_type: &str, body: impl Into<Vec<u8>>) -> Reply {
    (
        200,
        vec![("content-type", content_type.to_owned())],
        body.into(),
    )
}

fn fetch_within(
    url: &Url,
    cancel: CancellationToken,
    within: Duration,
) -> Result<Fetched, FetchError> {
    let stop = Stop::new(cancel, Instant::now() + within);
    WebFetcher::new(&Proxy::default())
        .unwrap()
        .fetch(url, &stop)
}

fn fetch(url: &Url) -> Result<Fetched, FetchError> {
    fetch_within(url, CancellationToken::new(), Duration::from_secs(10))
}

fn page(fetched: Result<Fetched, FetchError>) -> openclank_core::tools::web_fetch::Page {
    match fetched {
        Ok(Fetched::Page(page)) => page,
        other => panic!("not a page: {other:?}"),
    }
}

#[test]
fn html_is_rendered_as_text_without_scripts_or_styles() {
    let html = "<html><head><style>p { color: red }</style><script>alert('x')</script></head>\
        <body><h1>Title</h1><p>Fish &amp; chips</p><pre>fn main() {\n    run();\n}</pre></body></html>";
    let server = Server::serve(move |_| Some(ok("text/html; charset=utf-8", html)));
    let page = page(fetch(&server.url("/")));
    assert!(
        page.text.contains("Title") && page.text.contains("Fish & chips"),
        "{}",
        page.text
    );
    assert!(page.text.contains("    run();"), "{}", page.text);
    assert!(
        !page.text.contains("alert") && !page.text.contains("color"),
        "{}",
        page.text
    );
    assert!(!page.cut);
    let head = server.heads()[0].to_ascii_lowercase();
    assert!(head.contains("accept: text/markdown"), "{head}");
}

#[test]
fn a_page_is_decoded_from_the_charset_its_server_declares() {
    let pages: [(&str, &[u8], &str); 6] = [
        (
            "text/html; charset=windows-1252",
            b"<p>\xe9t\xe9</p>",
            "été",
        ),
        ("text/plain; charset=Shift_JIS", b"\x93\xfa\x96\x7b", "日本"),
        ("text/plain; charset=\"ISO-8859-1\"", b"na\xefve", "naïve"),
        (
            "text/plain; charset=latin1",
            b"\xef\xbb\xbf\xc3\xa9t\xc3\xa9",
            "été",
        ),
        (
            "text/plain; charset=no-such-charset",
            "café".as_bytes(),
            "café",
        ),
        ("text/plain", "café".as_bytes(), "café"),
    ];
    for (content_type, body, text) in pages {
        let server = Server::serve(move |_| Some(ok(content_type, body)));
        let page = page(fetch(&server.url("/")));
        assert_eq!(page.text.trim(), text, "{content_type}");
    }
}

#[test]
fn a_set_proxy_carries_the_fetch() {
    let server = Server::serve(|_| Some(ok("text/plain", "through the proxy")));
    let proxy = Proxy::from_variables(|name| {
        (name == "HTTP_PROXY").then(|| format!("http://{}", server.address).into())
    })
    .unwrap();
    let stop = Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(10),
    );
    let url = Url::parse("http://docs.example.invalid/page").unwrap();
    let fetched = WebFetcher::new(&proxy).unwrap().fetch(&url, &stop);
    assert!(
        matches!(&fetched, Ok(Fetched::Page(page)) if page.text.contains("through the proxy")),
        "{fetched:?}"
    );
    assert!(
        server.heads()[0].starts_with("GET http://docs.example.invalid/page HTTP/1.1\r\n"),
        "{:?}",
        server.heads()
    );
}

#[test]
fn a_redirect_within_the_host_is_followed_without_its_cookie() {
    let server = Server::serve(|path| match path {
        "/old" => Some((
            301,
            vec![
                ("location", "/new".to_owned()),
                ("set-cookie", "id=1".to_owned()),
            ],
            Vec::new(),
        )),
        _ => Some(ok("text/plain", "moved")),
    });
    let page = page(fetch(&server.url("/old")));
    assert_eq!(page.url, server.url("/new"));
    assert_eq!(page.text, "moved");
    let heads = server.heads();
    assert_eq!(heads.len(), 2);
    assert!(
        !heads[1].to_ascii_lowercase().contains("cookie"),
        "{}",
        heads[1]
    );
}

#[test]
fn a_redirect_to_another_host_is_named_not_followed() {
    let server = Server::serve(|_| {
        Some((
            302,
            vec![("location", "http://localhost:9/elsewhere".to_owned())],
            Vec::new(),
        ))
    });
    let fetched = fetch(&server.url("/"));
    assert_eq!(
        fetched.unwrap(),
        Fetched::Redirect(Url::parse("http://localhost:9/elsewhere").unwrap())
    );
    assert_eq!(server.heads().len(), 1);
}

#[test]
fn more_than_five_redirects_fail() {
    let server = Server::serve(|path| {
        let n: u32 = path.trim_start_matches('/').parse().unwrap_or(0);
        Some((302, vec![("location", format!("/{}", n + 1))], Vec::new()))
    });
    let fetched = fetch(&server.url("/0"));
    assert!(matches!(fetched, Err(FetchError::Failed(_))), "{fetched:?}");
    assert_eq!(server.heads().len(), 6);
}

#[test]
fn the_download_stops_at_its_bound() {
    let server = Server::serve(|_| Some(ok("text/plain", vec![b'a'; MAX_DOWNLOAD_BYTES + 10])));
    let page = page(fetch(&server.url("/")));
    assert!(page.cut);
    assert_eq!(page.text.len(), MAX_DOWNLOAD_BYTES);
}

#[test]
fn a_failing_status_and_a_binary_page_are_errors() {
    let server = Server::serve(|path| match path {
        "/missing" => Some((404, Vec::new(), b"gone".to_vec())),
        _ => Some(ok("image/png", vec![0x89, b'P', b'N', b'G'])),
    });
    let missing = fetch(&server.url("/missing"));
    assert!(
        matches!(&missing, Err(FetchError::Status(status)) if status.starts_with("404")),
        "{missing:?}"
    );
    let image = fetch(&server.url("/image"));
    assert!(
        matches!(&image, Err(FetchError::NotText(kind)) if kind == "image/png"),
        "{image:?}"
    );
}

#[test]
fn a_fetch_stops_on_cancel_and_at_its_deadline() {
    let server = Server::serve(|_| None);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let cancelled = fetch_within(&server.url("/"), cancel, Duration::from_secs(10));
    assert!(
        matches!(cancelled, Err(FetchError::Stopped(Stopped::Cancelled))),
        "{cancelled:?}"
    );
    let began = Instant::now();
    let timed_out = fetch_within(
        &server.url("/"),
        CancellationToken::new(),
        Duration::from_millis(200),
    );
    assert!(
        matches!(timed_out, Err(FetchError::Stopped(Stopped::TimedOut))),
        "{timed_out:?}"
    );
    assert!(began.elapsed() < Duration::from_secs(5));
}
