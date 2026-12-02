use openclank_noise::{Channel, Frame, Handshake, Hello, Side};

use super::*;

/// A page with a paired phone connected, and the phone's end of its
/// channel.
fn connected() -> (Page, Channel) {
    let (computer, phone) = (KeyPair::generate().unwrap(), KeyPair::generate().unwrap());
    let hello = Hello::Reconnecting(*phone.public()).to_bytes();
    let mut handshake =
        Handshake::reconnecting(Side::Phone, &phone, computer.public(), &hello).unwrap();
    let mut page = Page::Waiting;
    let known = |key: &PublicKey| key == phone.public();
    let mut take = |bytes: Vec<u8>| page.take(&bytes, &computer, &mut None, known).unwrap();
    take(Frame::Hello(hello).to_bytes());
    let FromPage::Reply(Some(reply)) =
        take(Frame::Handshake(handshake.write(b"").unwrap()).to_bytes())
    else {
        panic!("no reply")
    };
    let Ok(Frame::Handshake(reply)) = Frame::from_bytes(&reply) else {
        panic!("not a handshake")
    };
    handshake.read(&reply).unwrap();
    assert!(page.key().is_some());
    (page, handshake.finish().unwrap())
}

#[test]
fn a_connected_phone_is_told_the_session_is_still_here_and_none_means_a_ping() {
    let (mut page, mut phone) = connected();
    let Ok(Some(Message::Binary(bytes))) = say_still_here(&mut page, Instant::now()) else {
        panic!("nothing sent to the phone")
    };
    let Ok(Frame::Sealed(sealed)) = Frame::from_bytes(&bytes) else {
        panic!("not sealed")
    };
    assert_eq!(phone.open(&sealed).unwrap(), STILL_HERE);
    assert!(page.key().is_some());

    let mut none = Page::Waiting;
    let said = say_still_here(&mut none, Instant::now());
    assert!(matches!(said, Ok(Some(Message::Ping(_)))), "{said:?}");
}

#[test]
fn a_phone_heard_nothing_from_for_thirty_seconds_is_taken_to_be_gone() {
    let (mut page, _phone) = connected();
    let silent = Instant::now().checked_sub(GONE_AFTER).unwrap();
    let just_in_time = silent + Duration::from_secs(1);
    assert!(say_still_here(&mut page, just_in_time).unwrap().is_some());
    assert!(page.key().is_some());
    assert!(say_still_here(&mut page, silent).unwrap().is_none());
    assert!(page.key().is_none(), "the phone is gone");
}
