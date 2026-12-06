//! The proxy that provider requests and `web_fetch` go through, read from
//! the environment as Claude Code reads it: the first of `https_proxy`,
//! `HTTPS_PROXY`, `http_proxy` and `HTTP_PROXY` that is set carries every
//! request, except those to the hosts `NO_PROXY` lists and to this
//! computer's loopback, which a proxy can't reach.

use std::ffi::OsString;
use std::fmt;

use reqwest::{ClientBuilder, NoProxy, Url};

/// The variables naming the proxy, the first one set winning.
const PROXY_VARIABLES: [&str; 4] = ["https_proxy", "HTTPS_PROXY", "http_proxy", "HTTP_PROXY"];

/// The variables listing the hosts reached directly, the first one set
/// winning.
const NO_PROXY_VARIABLES: [&str; 2] = ["no_proxy", "NO_PROXY"];

/// The proxy requests go through, or none.
#[derive(Clone, Default)]
pub struct Proxy(Option<reqwest::Proxy>);

/// A proxy variable that holds no usable URL.
#[derive(Debug, thiserror::Error)]
#[error(
    "{0} is not a proxy URL: write it as a complete URL, such as http://proxy.example.com:8080"
)]
pub struct ProxyError(&'static str);

impl Proxy {
    /// The proxy the variables `variable` reads name, if any. `NO_PROXY`
    /// separates its hosts with commas or spaces; `*` matches every host,
    /// and a domain matches its subdomains too. An empty variable counts as
    /// unset.
    ///
    /// # Errors
    ///
    /// Returns [`ProxyError`] naming the variable when the proxy is not an
    /// `http` or `https` URL with a host.
    pub fn from_variables(variable: impl Fn(&str) -> Option<OsString>) -> Result<Self, ProxyError> {
        let first_set = |names: &'static [&'static str]| {
            names.iter().find_map(|&name| {
                variable(name)
                    .filter(|value| !value.is_empty())
                    .map(|value| (name, value))
            })
        };
        let Some((name, value)) = first_set(&PROXY_VARIABLES) else {
            return Ok(Self(None));
        };
        let url = value
            .to_str()
            .and_then(|text| Url::parse(text).ok())
            .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
            .ok_or(ProxyError(name))?;
        let hosts = first_set(&NO_PROXY_VARIABLES)
            .map(|(_, hosts)| hosts.to_string_lossy().into_owned())
            .unwrap_or_default();
        // A proxy can't reach this computer's loopback, and a server there,
        // such as a local model's, may take a token over plain HTTP.
        let hosts: Vec<&str> = hosts
            .split([',', ' ', '\t'])
            .filter(|host| !host.is_empty())
            .chain(["localhost", "127.0.0.1", "::1"])
            .collect();
        // The matcher checks an address against its address entries alone,
        // so `*` would not reach a server named by its address.
        if hosts.contains(&"*") {
            return Ok(Self(None));
        }
        let proxy = reqwest::Proxy::all(url).map_err(|_| ProxyError(name))?;
        Ok(Self(Some(
            proxy.no_proxy(NoProxy::from_string(&hosts.join(","))),
        )))
    }

    /// `builder` sending through this proxy, or straight to the host.
    pub(crate) fn apply(&self, builder: ClientBuilder) -> ClientBuilder {
        match &self.0 {
            Some(proxy) => builder.proxy(proxy.clone()),
            None => builder.no_proxy(),
        }
    }
}

/// Withholds the URL, which may carry a password.
impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() {
            "Proxy([withheld])"
        } else {
            "Proxy(None)"
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(variables: &[(&str, &str)]) -> Result<Proxy, ProxyError> {
        Proxy::from_variables(|name| {
            variables
                .iter()
                .find(|(set, _)| *set == name)
                .map(|(_, value)| value.into())
        })
    }

    #[test]
    fn no_proxy_variable_means_no_proxy() {
        assert!(from(&[]).unwrap().0.is_none());
        assert!(from(&[("HTTPS_PROXY", "")]).unwrap().0.is_none());
        assert!(from(&[("NO_PROXY", "*")]).unwrap().0.is_none());
        let everything = from(&[
            ("HTTPS_PROXY", "http://p.example"),
            ("no_proxy", "a.example, *"),
        ]);
        assert!(everything.unwrap().0.is_none());
    }

    #[test]
    fn a_proxy_that_is_not_a_complete_url_names_its_variable() {
        for value in [
            "proxy.example.com:8080",
            "socks5://user:secret@proxy.example",
            "http://",
        ] {
            let error = from(&[("http_proxy", value)]).unwrap_err();
            assert_eq!(error.0, "http_proxy", "{value}");
            assert!(!error.to_string().contains("secret"), "{error}");
        }
        // The first one set is the one read, so a later valid one does not
        // hide it.
        let error = from(&[("HTTPS_PROXY", "nope"), ("HTTP_PROXY", "http://p.example")]);
        assert_eq!(error.unwrap_err().0, "HTTPS_PROXY");
    }

    #[test]
    fn this_computers_loopback_is_reached_directly_through_a_proxy() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;
        use std::time::Duration;

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        proxy.set_nonblocking(true).unwrap();
        let address = server.local_addr().unwrap();
        let serving = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut request = [0; 1024];
            let _ = stream.read(&mut request).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                .unwrap();
        });
        let variables = [(
            "HTTPS_PROXY",
            format!("http://{}", proxy.local_addr().unwrap()),
        )];
        let variables: Vec<(&str, &str)> = variables
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let client =
            crate::http::Target::client(Duration::from_secs(5), &from(&variables).unwrap())
                .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let body = runtime.block_on(async {
            let response = client
                .get(format!("http://{address}/"))
                .timeout(Duration::from_secs(5))
                .send()
                .await
                .unwrap();
            response.text().await.unwrap()
        });
        serving.join().unwrap();
        assert_eq!(body, "ok");
        assert!(proxy.accept().is_err(), "the proxy was asked");
    }

    #[test]
    fn its_debug_withholds_the_url() {
        let proxy = from(&[("HTTPS_PROXY", "http://user:secret@p.example:3128")]).unwrap();
        assert_eq!(format!("{proxy:?}"), "Proxy([withheld])");
    }
}
