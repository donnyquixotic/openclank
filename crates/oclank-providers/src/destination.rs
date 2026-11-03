//! Where a provider request may go. The host name is resolved once per
//! request, every address is classified against the special-purpose
//! registries, and the request is admitted only when every address is
//! allowed: anything not clearly global needs the endpoint's `allow_local`,
//! and plaintext `http` never reaches a global address. The admitted
//! addresses are then pinned for the connection, so a later answer from DNS
//! cannot move the request elsewhere.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// How an address is classified; only [`AddressClass::Global`] is reachable
/// without `allow_local`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressClass {
    /// `127.0.0.0/8` and `::1`.
    Loopback,
    /// RFC 1918, carrier-grade NAT `100.64.0.0/10`, and IPv6 unique-local
    /// `fc00::/7`.
    Private,
    /// `169.254.0.0/16` and `fe80::/10`, where cloud metadata services live.
    LinkLocal,
    /// Every other range that is not clearly global: unspecified,
    /// multicast, broadcast, documentation, benchmarking, protocol
    /// assignments, translation prefixes, deprecated transition mechanisms
    /// and reserved space.
    Reserved,
    /// Routable on the public internet.
    Global,
}

/// Why a destination was refused; nothing was sent.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// The host did not resolve, or resolved to nothing.
    #[error("`{host}` did not resolve to an address")]
    Unresolved { host: String },
    /// An address is not global and the endpoint lacks `allow_local`.
    #[error("`{host}` resolves to {address}, a {class:?} address, which needs `allow_local`")]
    NotGlobal {
        host: String,
        address: IpAddr,
        class: AddressClass,
    },
    /// The endpoint is plaintext `http` and an address is global.
    #[error(
        "`{host}` resolves to the global address {address}, which plaintext `http` never reaches"
    )]
    Plaintext { host: String, address: IpAddr },
}

/// Classifies `address`; an IPv4-mapped IPv6 address is classified as its
/// IPv4 payload, so `::ffff:127.0.0.1` cannot pass as global.
#[must_use]
pub fn classify(address: IpAddr) -> AddressClass {
    match address {
        IpAddr::V4(v4) => classify_v4(v4),
        IpAddr::V6(v6) => classify_v6(v6),
    }
}

fn in_v4(address: Ipv4Addr, network: [u8; 4], prefix: u32) -> bool {
    let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
    u32::from(address) & mask == u32::from(Ipv4Addr::from(network)) & mask
}

fn in_v6(address: Ipv6Addr, network: [u16; 8], prefix: u32) -> bool {
    let mask = u128::MAX.checked_shl(128 - prefix).unwrap_or(0);
    u128::from(address) & mask == u128::from(Ipv6Addr::from(network)) & mask
}

/// IPv4 special-purpose ranges beyond loopback, private and link-local, as
/// network and prefix length.
const RESERVED_V4: [([u8; 4], u32); 9] = [
    ([0, 0, 0, 0], 8),       // this network
    ([192, 0, 0, 0], 24),    // IETF protocol assignments
    ([192, 0, 2, 0], 24),    // TEST-NET-1
    ([192, 88, 99, 0], 24),  // deprecated 6to4 relay anycast
    ([198, 18, 0, 0], 15),   // benchmarking
    ([198, 51, 100, 0], 24), // TEST-NET-2
    ([203, 0, 113, 0], 24),  // TEST-NET-3
    ([224, 0, 0, 0], 4),     // multicast
    ([240, 0, 0, 0], 4),     // reserved, limited broadcast included
];

/// Special-purpose ranges inside IPv6 global unicast `2000::/3`.
const RESERVED_V6: [([u16; 8], u32); 5] = [
    ([0x2001, 0, 0, 0, 0, 0, 0, 0], 23), // IETF protocol assignments
    ([0x2001, 0x0db8, 0, 0, 0, 0, 0, 0], 32), // documentation
    ([0x2002, 0, 0, 0, 0, 0, 0, 0], 16), // deprecated 6to4
    ([0x3fff, 0, 0, 0, 0, 0, 0, 0], 20), // documentation
    ([0x5f00, 0, 0, 0, 0, 0, 0, 0], 16), // segment routing identifiers
];

fn classify_v4(address: Ipv4Addr) -> AddressClass {
    if address.is_loopback() {
        AddressClass::Loopback
    } else if address.is_private() || in_v4(address, [100, 64, 0, 0], 10) {
        AddressClass::Private
    } else if address.is_link_local() {
        AddressClass::LinkLocal
    } else if RESERVED_V4
        .iter()
        .any(|&(network, prefix)| in_v4(address, network, prefix))
    {
        AddressClass::Reserved
    } else {
        AddressClass::Global
    }
}

/// Only `2000::/3` is global unicast, so everything outside it that is not
/// loopback, unique-local or link-local is reserved: unspecified, the
/// deprecated IPv4-compatible form, NAT64, discard-only, multicast and
/// site-local among them.
fn classify_v6(address: Ipv6Addr) -> AddressClass {
    if let Some(v4) = address.to_ipv4_mapped() {
        classify_v4(v4)
    } else if address.is_loopback() {
        AddressClass::Loopback
    } else if in_v6(address, [0xfc00, 0, 0, 0, 0, 0, 0, 0], 7) {
        AddressClass::Private
    } else if in_v6(address, [0xfe80, 0, 0, 0, 0, 0, 0, 0], 10) {
        AddressClass::LinkLocal
    } else if !in_v6(address, [0x2000, 0, 0, 0, 0, 0, 0, 0], 3)
        || RESERVED_V6
            .iter()
            .any(|&(network, prefix)| in_v6(address, network, prefix))
    {
        AddressClass::Reserved
    } else {
        AddressClass::Global
    }
}

/// A destination every address of which was admitted, pinned for the
/// connection; only [`admit`] makes one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    host: String,
    addresses: Vec<SocketAddr>,
}

impl Destination {
    /// The host name, which TLS verifies against.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Every admitted address with the port; never empty.
    #[must_use]
    pub fn addresses(&self) -> &[SocketAddr] {
        &self.addresses
    }
}

/// What an endpoint's requests may reach, and how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Global addresses only, over `https`.
    Public,
    /// Any address, over `https`: the endpoint has `allow_local`.
    Local,
    /// Addresses that are not global only, over plaintext `http`: the
    /// endpoint has `allow_local`.
    LocalPlaintext,
}

impl Reach {
    /// Whether requests go over TLS.
    #[must_use]
    pub const fn https(self) -> bool {
        match self {
            Self::Public | Self::Local => true,
            Self::LocalPlaintext => false,
        }
    }

    /// Whether an address that is not global is admitted.
    const fn local(self) -> bool {
        match self {
            Self::Local | Self::LocalPlaintext => true,
            Self::Public => false,
        }
    }
}

/// Admits `addresses`, what `host` resolved to, for an endpoint on `port`
/// whose requests may go as far as `reach`.
///
/// # Errors
///
/// Returns [`Refusal::Unresolved`] for no address, [`Refusal::NotGlobal`]
/// when any address is not global and `reach` is [`Reach::Public`], and
/// [`Refusal::Plaintext`] when any address is global and `reach` is
/// [`Reach::LocalPlaintext`].
pub fn admit(
    host: &str,
    port: u16,
    addresses: &[IpAddr],
    reach: Reach,
) -> Result<Destination, Refusal> {
    if addresses.is_empty() {
        return Err(Refusal::Unresolved {
            host: host.to_owned(),
        });
    }
    for &address in addresses {
        match classify(address) {
            AddressClass::Global if !reach.https() => {
                return Err(Refusal::Plaintext {
                    host: host.to_owned(),
                    address,
                });
            }
            AddressClass::Global => {}
            class if !reach.local() => {
                return Err(Refusal::NotGlobal {
                    host: host.to_owned(),
                    address,
                    class,
                });
            }
            AddressClass::Loopback
            | AddressClass::Private
            | AddressClass::LinkLocal
            | AddressClass::Reserved => {}
        }
    }
    Ok(Destination {
        host: host.to_owned(),
        addresses: addresses
            .iter()
            .map(|&address| SocketAddr::new(address, port))
            .collect(),
    })
}

/// Resolves `host` once, without DNS for an address literal, bracketed or
/// not, and admits what it resolves to.
///
/// # Errors
///
/// Returns [`Refusal::Unresolved`] when resolution fails, and otherwise what
/// [`admit`] returns.
///
/// # Panics
///
/// Resolving a host name hands the lookup to Tokio's blocking pool, so it
/// panics outside a Tokio runtime; an address literal needs no runtime.
pub async fn resolve(host: &str, port: u16, reach: Reach) -> Result<Destination, Refusal> {
    let literal = host.trim_start_matches('[').trim_end_matches(']');
    let addresses: Vec<IpAddr> = match literal.parse::<IpAddr>() {
        Ok(address) => vec![address],
        Err(_) => tokio::net::lookup_host((host, port))
            .await
            .map_err(|_| Refusal::Unresolved {
                host: host.to_owned(),
            })?
            .map(|address| address.ip())
            .collect(),
    };
    admit(host, port, &addresses, reach)
}

#[cfg(test)]
mod tests;
