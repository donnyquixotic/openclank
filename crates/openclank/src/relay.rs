//! `openclank relay`: joins a session and its phone's page, each connected by a
//! WebSocket, and forwards the bytes between them, which it can't read. It
//! serves a domain on ports 443 and 80 with a certificate from Let's
//! Encrypt, or with `--local` one port on this machine for a tunnel in front
//! of it. A session proves itself with the relay's token; a page can only
//! join a room a session holds.

use std::io::{self, Write as _};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use tokio::net::TcpListener;

mod http;
mod page;
mod rooms;
mod tls;
mod token;

use self::rooms::Rooms;
use self::token::Token;

/// Serves the relay for the phone page.
#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Serves this domain on ports 443 and 80, with a certificate from Let's
    /// Encrypt.
    #[arg(
        long,
        value_name = "DOMAIN",
        required_unless_present = "local",
        conflicts_with = "local"
    )]
    domain: Option<String>,
    /// Serves only this machine, for a tunnel in front of it; hidden, as a
    /// session starts it with the secret it keeps.
    #[arg(long, hide = true)]
    local: bool,
    /// The port `--local` serves.
    #[arg(long, default_value_t = 7443, requires = "local", hide = true)]
    port: u16,
}

/// Why the relay couldn't start or stopped.
#[derive(Debug, thiserror::Error)]
enum RelayError {
    #[error("no data directory: set OPENCLANK_DATA_DIR")]
    NoDataDir,
    #[error("`{0}` isn't a domain name")]
    Domain(String),
    #[error("its token in {}: {error}", .path.display())]
    Token { path: PathBuf, error: io::Error },
    #[error("listening on {address}: {error}")]
    Listen {
        address: SocketAddr,
        error: io::Error,
    },
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Runs the relay until it fails or is stopped.
pub(crate) fn main(args: &Args) -> ExitCode {
    let ran = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(RelayError::Io)
        .and_then(|runtime| runtime.block_on(run(args)));
    match ran {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Best effort: standard error may be gone.
            let _ = writeln!(io::stderr().lock(), "openclank relay: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: &Args) -> Result<(), RelayError> {
    let dir = crate::paths::data_dir()
        .ok_or(RelayError::NoDataDir)?
        .join("relay");
    private_dir(&dir)?;
    let address = match &args.domain {
        Some(domain) => format!("https://{}", checked(domain)?),
        None => format!("http://127.0.0.1:{}", args.port),
    };
    let token = token_for(&dir, args.domain.is_some().then_some(address.as_str()))?;
    let rooms = Arc::new(Rooms::new(token));
    if let Some(domain) = &args.domain {
        let secure = listen_public(443).await?;
        let plain = listen_public(80).await?;
        say(&format!("serving {address}"))?;
        tls::serve(domain, &dir.join("acme"), secure, plain, rooms).await
    } else {
        let local = listen(SocketAddr::from(([127, 0, 0, 1], args.port))).await?;
        say(&format!("serving {address}, for a tunnel in front of it"))?;
        http::serve_plain(local, rooms).await
    }
}

/// The relay's token, made and shown once in a line with `address`: a later
/// start shows how to get a new one. With no `address`, `--local`'s, it is
/// never shown, as the session that starts that relay keeps its own secret.
fn token_for(dir: &Path, address: Option<&str>) -> Result<Token, RelayError> {
    let path = dir.join(token::FILE);
    let failed = |error| RelayError::Token {
        path: path.clone(),
        error,
    };
    let kept = Token::read(&path).map_err(failed)?;
    let Some(address) = address else {
        say(
            "a session starts this relay itself: in the session, type /remote local https://<your tunnel's address>",
        )?;
        return match kept {
            Some(token) => Ok(token),
            None => Ok(Token::make(&path).map_err(failed)?.0),
        };
    };
    if let Some(token) = kept {
        say(&format!(
            "its line was shown when it first started; delete {} and start it again for a new one",
            path.display()
        ))?;
        return Ok(token);
    }
    let (token, secret) = Token::make(&path).map_err(failed)?;
    say("paste this line into /remote; it's shown only now:")?;
    writeln!(io::stdout().lock(), "{address} {secret}")?;
    Ok(token)
}

/// Makes `secret` the token of the relay `--local` starts in the data
/// directory `data`, by writing its hash there, as the session that starts
/// the relay keeps the secret.
///
/// # Errors
///
/// Returns why the hash couldn't be written.
pub(crate) fn keep_local_secret(data: &Path, secret: &str) -> io::Result<()> {
    let dir = data.join("relay");
    private_dir(&dir)?;
    Token::keep(&dir.join(token::FILE), secret).map(drop)
}

/// Serves a relay on `listener` whose token's secret is `secret`, its hash
/// kept in `dir`, for other modules' tests.
#[cfg(test)]
pub(crate) fn serve_for_tests(listener: TcpListener, dir: &Path, secret: &str) -> io::Result<()> {
    let token = Token::keep(&dir.join(token::FILE), secret)?;
    tokio::spawn(http::serve_plain(listener, Arc::new(Rooms::new(token))));
    Ok(())
}

/// `domain` when it is a host name an address can hold, and nothing more.
fn checked(domain: &str) -> Result<&str, RelayError> {
    let parsed = url::Url::parse(&format!("https://{domain}")).ok();
    match parsed.as_ref().and_then(url::Url::host_str) {
        Some(host) if host == domain && parsed.as_ref().is_some_and(|url| url.path() == "/") => {
            Ok(domain)
        }
        _ => Err(RelayError::Domain(domain.to_owned())),
    }
}

/// A listener on `port` at every address of this machine: one socket for
/// IPv6 and IPv4, or IPv4 alone where there is no IPv6.
async fn listen_public(port: u16) -> Result<TcpListener, RelayError> {
    match dual_stack(SocketAddr::from((Ipv6Addr::UNSPECIFIED, port))) {
        Ok(listener) => Ok(listener),
        Err(_) => listen(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port))).await,
    }
}

/// A listener at `address`, an IPv6 one, that takes IPv4 too.
fn dual_stack(address: SocketAddr) -> io::Result<TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
    socket.set_only_v6(false)?;
    // As tokio's own listeners do, so a restart can take the port at once.
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.bind(&address.into())?;
    socket.listen(1024)?;
    socket.set_nonblocking(true)?;
    TcpListener::from_std(socket.into())
}

async fn listen(address: SocketAddr) -> Result<TcpListener, RelayError> {
    TcpListener::bind(address)
        .await
        .map_err(|error| RelayError::Listen { address, error })
}

/// Writes one line of the relay's own to standard error.
fn say(line: &str) -> io::Result<()> {
    writeln!(io::stderr().lock(), "openclank relay: {line}")
}

/// Makes `dir`, readable only by you: the certificate's key is written
/// inside it with the default file mode.
fn private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }
    // A data directory under your profile is yours alone already.
    #[cfg(windows)]
    std::fs::create_dir_all(dir)
}

#[cfg(test)]
mod tests;
