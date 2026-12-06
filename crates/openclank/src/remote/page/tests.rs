use openclank_noise::{Frame, Handshake, Hello, KeyPair, Side, introduction};

use super::*;

/// The pre-shared key the phone makes when it pairs.
const PRE_SHARED: Secret = Secret::from_bytes([6; 32]);

/// No phone is paired.
const NONE: fn(&PublicKey) -> Result<Option<Secret>, SecretError> = |_| Ok(None);

/// The computer's keys, a phone's, and an offer good now.
fn fixture() -> (KeyPair, KeyPair, Option<Offer>) {
    (
        KeyPair::generate().unwrap(),
        KeyPair::generate().unwrap(),
        Some(Offer::new().unwrap()),
    )
}

/// Pairs `phone` through `page` with `offer`'s secret, as the phone's page
/// does, up to the desk's question.
fn pair(
    page: &mut Page,
    computer: &KeyPair,
    phone: &KeyPair,
    offer: &mut Option<Offer>,
) -> Result<FromPage, PageError> {
    let secret = offer
        .as_ref()
        .map_or_else(|| Secret::from_bytes([0; 32]), |offer| offer.secret.clone());
    let hello = Hello::Pairing.to_bytes();
    let mut handshake = Handshake::pairing(Side::Phone, phone, &secret, &hello).unwrap();
    page.take(&Frame::Hello(hello).to_bytes(), computer, offer, NONE)?;
    let first = Frame::Handshake(handshake.write(b"").unwrap()).to_bytes();
    let FromPage::Reply(Some(reply)) = page.take(&first, computer, offer, NONE)? else {
        panic!("no reply")
    };
    let Ok(Frame::Handshake(reply)) = Frame::from_bytes(&reply) else {
        panic!("not a handshake")
    };
    handshake.read(&reply).unwrap();
    let intro = introduction(&PRE_SHARED, "Pixel 9");
    let last = Frame::Handshake(handshake.write(&intro).unwrap()).to_bytes();
    page.take(&last, computer, offer, NONE)
}

#[test]
fn a_phone_pairs_with_the_offer_once_and_the_desk_confirms_it() {
    let (computer, phone, mut offer) = fixture();
    let mut page = Page::Waiting;
    assert!(matches!(
        pair(&mut page, &computer, &phone, &mut offer),
        Ok(FromPage::Reply(None))
    ));
    assert_eq!(
        page.asking().map(|paired| paired.name.as_str()),
        Some("Pixel 9")
    );
    assert!(offer.is_none(), "the offer is used");
    let Page::Asking(asked, _) = &page else {
        panic!("not asking")
    };
    assert_eq!(asked.name, "Pixel 9");
    assert_eq!(&asked.key, phone.public());
    assert_eq!(asked.secret, PRE_SHARED);
    page.answer(true);
    assert_eq!(page.key(), Some(phone.public()));
}

#[test]
fn a_pairing_without_a_good_offer_is_refused_and_a_no_at_the_desk_connects_nothing() {
    let (computer, phone, _) = fixture();
    let mut none = None;
    assert!(matches!(
        pair(&mut Page::Waiting, &computer, &phone, &mut none),
        Err(PageError::NoOffer)
    ));
    let mut expired = Some(Offer {
        made: Instant::now().checked_sub(GOOD_FOR).unwrap(),
        ..Offer::new().unwrap()
    });
    assert!(matches!(
        pair(&mut Page::Waiting, &computer, &phone, &mut expired),
        Err(PageError::NoOffer)
    ));
    let (_, _, mut offer) = fixture();
    let mut page = Page::Waiting;
    pair(&mut page, &computer, &phone, &mut offer).unwrap();
    page.answer(false);
    assert_eq!(page.key(), None);
}

#[test]
fn only_a_paired_phone_reconnects_and_a_tampered_message_ends_its_channel() {
    let (computer, phone, mut offer) = fixture();
    let hello = Hello::Reconnecting(*phone.public()).to_bytes();
    let mut handshake =
        Handshake::reconnecting(Side::Phone, &phone, computer.public(), &PRE_SHARED, &hello)
            .unwrap();
    let mut page = Page::Waiting;
    let unknown = page.take(
        &Frame::Hello(hello.clone()).to_bytes(),
        &computer,
        &mut offer,
        NONE,
    );
    assert!(matches!(unknown, Err(PageError::NotPaired)));
    let known = |key: &PublicKey| Ok((key == phone.public()).then_some(PRE_SHARED));
    page.take(
        &Frame::Hello(hello).to_bytes(),
        &computer,
        &mut offer,
        known,
    )
    .unwrap();
    let first = Frame::Handshake(handshake.write(b"").unwrap()).to_bytes();
    let Ok(FromPage::Reply(Some(reply))) = page.take(&first, &computer, &mut offer, known) else {
        panic!("no reply")
    };
    let Ok(Frame::Handshake(reply)) = Frame::from_bytes(&reply) else {
        panic!("not a handshake")
    };
    handshake.read(&reply).unwrap();
    let mut channel = handshake.finish().unwrap();
    assert_eq!(page.key(), Some(phone.public()));
    let sealed = Frame::Sealed(channel.seal(b"ls").unwrap()).to_bytes();
    assert!(matches!(
        page.take(&sealed, &computer, &mut offer, known),
        Ok(FromPage::Text(text)) if text == b"ls"
    ));
    let mut altered = Frame::Sealed(channel.seal(b"ls").unwrap()).to_bytes();
    altered[3] ^= 1;
    assert!(matches!(
        page.take(&altered, &computer, &mut offer, known),
        Err(PageError::Tampered)
    ));
    assert_eq!(page.key(), None);
}

#[test]
fn a_pairing_that_outlasts_its_offer_is_refused_before_the_desk_is_asked() {
    let (computer, phone, _) = fixture();
    let mut offer = Some(Offer {
        made: Instant::now()
            .checked_sub(GOOD_FOR.checked_sub(Duration::from_millis(100)).unwrap())
            .unwrap(),
        ..Offer::new().unwrap()
    });
    let secret = offer.as_ref().unwrap().secret.clone();
    let hello = Hello::Pairing.to_bytes();
    let mut handshake = Handshake::pairing(Side::Phone, &phone, &secret, &hello).unwrap();
    let mut page = Page::Waiting;
    page.take(&Frame::Hello(hello).to_bytes(), &computer, &mut offer, NONE)
        .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let first = Frame::Handshake(handshake.write(b"").unwrap()).to_bytes();
    assert!(matches!(
        page.take(&first, &computer, &mut offer, NONE),
        Err(PageError::NoOffer)
    ));
    assert!(page.asking().is_none());
}

#[test]
fn a_malformed_frame_on_an_open_channel_ends_it() {
    let (computer, phone, mut offer) = fixture();
    let mut page = Page::Waiting;
    pair(&mut page, &computer, &phone, &mut offer).unwrap();
    page.answer(true);
    for malformed in [&b""[..], &[9, 1, 2][..]] {
        let mut connected = std::mem::replace(&mut page, Page::Waiting);
        assert!(
            matches!(
                connected.take(malformed, &computer, &mut None, NONE),
                Err(PageError::Tampered)
            ),
            "{malformed:?}"
        );
        assert_eq!(connected.key(), None);
        let (computer, phone, mut offer) = fixture();
        pair(&mut page, &computer, &phone, &mut offer).unwrap();
        page.answer(true);
    }
    // Before a channel, it's only unexpected.
    assert!(matches!(
        Page::Waiting.take(b"", &computer, &mut None, NONE),
        Err(PageError::Unexpected)
    ));
}
