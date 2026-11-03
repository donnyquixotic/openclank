use std::pin::pin;
use std::task::{Context, Poll, Waker};

use super::*;

fn address(text: &str) -> IpAddr {
    text.parse().unwrap()
}

#[test]
fn addresses_are_classified_conservatively() {
    use AddressClass::{Global, LinkLocal, Loopback, Private, Reserved};
    let cases = [
        ("127.0.0.1", Loopback),
        ("127.255.0.9", Loopback),
        ("::1", Loopback),
        ("::ffff:127.0.0.1", Loopback),
        ("10.1.2.3", Private),
        ("172.16.0.1", Private),
        ("192.168.1.1", Private),
        ("100.64.0.1", Private),
        ("100.127.255.254", Private),
        ("fd00::1", Private),
        ("fc00::1", Private),
        ("::ffff:10.0.0.1", Private),
        ("169.254.169.254", LinkLocal),
        ("fe80::1", LinkLocal),
        ("0.0.0.0", Reserved),
        ("0.1.2.3", Reserved),
        ("::", Reserved),
        ("224.0.0.1", Reserved),
        ("255.255.255.255", Reserved),
        ("192.0.2.1", Reserved),
        ("192.0.0.170", Reserved),
        ("192.88.99.1", Reserved),
        ("198.18.0.1", Reserved),
        ("198.19.255.255", Reserved),
        ("198.51.100.7", Reserved),
        ("203.0.113.9", Reserved),
        ("240.0.0.1", Reserved),
        ("2001:db8::1", Reserved),
        ("64:ff9b::7f00:1", Reserved),
        ("64:ff9b:1::1", Reserved),
        ("100::1", Reserved),
        ("2001::1", Reserved),
        ("2001:2::1", Reserved),
        ("2001:10::1", Reserved),
        ("2002::1", Reserved),
        ("3fff::1", Reserved),
        ("3fff:fff::1", Reserved),
        ("5f00::1", Reserved),
        ("ff02::1", Reserved),
        ("fec0::1", Reserved),
        ("::198.18.0.1", Reserved),
        ("::ffff:198.18.0.1", Reserved),
        ("4000::1", Reserved),
        ("93.184.216.34", Global),
        ("::ffff:93.184.216.34", Global),
        ("8.8.8.8", Global),
        ("100.128.0.1", Global),
        ("198.17.255.255", Global),
        ("198.20.0.1", Global),
        ("2606:4700::1111", Global),
        ("2001:4860:4860::8888", Global),
        ("2001:200::1", Global),
        ("2a00::1", Global),
        ("3ffe::1", Global),
    ];
    for (text, expected) in cases {
        assert_eq!(classify(address(text)), expected, "{text}");
    }
}

#[test]
fn an_address_that_is_not_global_needs_allow_local() {
    let loopback = address("127.0.0.1");
    let global = address("93.184.216.34");
    assert_eq!(
        admit("h", 1, &[loopback], Reach::Public),
        Err(Refusal::NotGlobal {
            host: "h".to_owned(),
            address: loopback,
            class: AddressClass::Loopback
        })
    );
    // One such address among global ones refuses the whole answer.
    assert!(matches!(
        admit("h", 443, &[global, loopback], Reach::Public),
        Err(Refusal::NotGlobal { .. })
    ));
    for text in [
        "198.18.0.1",
        "192.0.0.1",
        "100::1",
        "2001:2::1",
        "169.254.169.254",
    ] {
        assert!(
            matches!(
                admit("h", 443, &[address(text)], Reach::Public),
                Err(Refusal::NotGlobal { .. })
            ),
            "{text}"
        );
    }
    let admitted = admit("h", 8080, &[loopback], Reach::LocalPlaintext).unwrap();
    assert_eq!(admitted.host(), "h");
    assert_eq!(admitted.addresses(), [SocketAddr::new(loopback, 8080)]);
    assert!(admit("h", 443, &[global], Reach::Public).is_ok());
    assert_eq!(
        admit("h", 443, &[], Reach::Local),
        Err(Refusal::Unresolved {
            host: "h".to_owned()
        })
    );
}

#[test]
fn plaintext_reaches_only_addresses_allow_local_admits() {
    let global = address("93.184.216.34");
    for public in [global, address("2606:4700::1111")] {
        assert!(matches!(
            admit("h", 80, &[public], Reach::LocalPlaintext),
            Err(Refusal::Plaintext { .. })
        ));
    }
    assert!(matches!(
        admit(
            "h",
            80,
            &[address("127.0.0.1"), global],
            Reach::LocalPlaintext
        ),
        Err(Refusal::Plaintext { .. })
    ));
    assert!(admit("h", 8080, &[address("10.0.0.5")], Reach::LocalPlaintext).is_ok());
}

/// Resolves a literal, which completes without DNS or a runtime.
fn resolved(host: &str, port: u16, reach: Reach) -> Result<Destination, Refusal> {
    let mut future = pin!(resolve(host, port, reach));
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("a literal went to DNS"),
    }
}

#[test]
fn an_address_literal_is_admitted_without_dns() {
    assert!(matches!(
        resolved("127.0.0.1", 8080, Reach::Public),
        Err(Refusal::NotGlobal { .. })
    ));
    let admitted = resolved("127.0.0.1", 8080, Reach::LocalPlaintext).unwrap();
    assert_eq!(
        admitted.addresses(),
        [SocketAddr::new(address("127.0.0.1"), 8080)]
    );
    assert!(resolved("[::1]", 9000, Reach::LocalPlaintext).is_ok());
    assert!(matches!(
        resolved("169.254.169.254", 80, Reach::Public),
        Err(Refusal::NotGlobal {
            class: AddressClass::LinkLocal,
            ..
        })
    ));
    assert!(matches!(
        resolved("93.184.216.34", 80, Reach::LocalPlaintext),
        Err(Refusal::Plaintext { .. })
    ));
}
