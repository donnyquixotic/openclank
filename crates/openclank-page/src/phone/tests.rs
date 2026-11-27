use openclank_noise::{Secret, Update};

use super::*;

/// The computer's keys and a link to pair with it.
fn computer() -> (KeyPair, Link) {
    let keys = KeyPair::generate().unwrap();
    let link = Link {
        room: [3; ROOM_LENGTH],
        computer: *keys.public(),
        secret: Secret::generate().unwrap(),
    };
    (keys, link)
}

/// The frame `bytes` are.
fn frame(bytes: &[u8]) -> Frame {
    Frame::from_bytes(bytes).unwrap()
}

/// Pairs a phone as "Pixel 9" with the computer's side played here, up to
/// the desk's question: the phone, the computer's channel and the code the
/// phone heard.
fn paired() -> (Phone, Channel, String) {
    let (keys, link) = computer();
    let (mut phone, sent) = Phone::pair(&link, "Pixel 9").unwrap();
    let Frame::Hello(hello) = frame(&sent[0]) else {
        panic!("no hello")
    };
    let Frame::Handshake(first) = frame(&sent[1]) else {
        panic!("no handshake")
    };
    let mut computer = Handshake::pairing(Side::Computer, &keys, &link.secret, &hello).unwrap();
    computer.read(&first).unwrap();
    let answer = Frame::Handshake(computer.write(b"").unwrap()).to_bytes();
    let heard = phone.take(&answer).unwrap();
    let [Heard::Reply(last), Heard::Code(code)] = &heard[..] else {
        panic!("{heard:?}")
    };
    let Frame::Handshake(last) = frame(last) else {
        panic!("not a handshake")
    };
    assert_eq!(computer.read(&last).unwrap(), b"Pixel 9");
    (phone, computer.finish().unwrap(), code.clone())
}

fn update(number: u64) -> Update {
    Update {
        number,
        whole: true,
        width: 48,
        height: 40,
        cursor: None,
        cells: Vec::new(),
    }
}

/// `text` sealed on `channel` as a frame.
fn sealed(channel: &mut Channel, text: &[u8]) -> Vec<u8> {
    Frame::Sealed(channel.seal(text).unwrap()).to_bytes()
}

#[test]
fn a_pairing_shows_the_desks_code_and_connects_on_the_sessions_first_message() {
    let (mut phone, mut computer, code) = paired();
    assert_eq!(code, computer.code().to_string());

    // Its size goes before the desk's yes.
    let resize = Event::Resize {
        width: 48,
        height: 40,
    };
    let size = phone.send(&resize).unwrap().unwrap();
    let Frame::Sealed(size) = frame(&size) else {
        panic!("not sealed")
    };
    assert_eq!(
        Event::from_bytes(&computer.open(&size).unwrap()),
        Ok(resize)
    );

    let first = sealed(&mut computer, &update(1).to_messages()[0]);
    let taken = sealed(&mut computer, &Taken(4).to_bytes());
    assert_eq!(
        phone.take(&first).unwrap(),
        [Heard::Connected, Heard::Update(update(1))]
    );
    assert_eq!(phone.take(&taken).unwrap(), [Heard::Taken(Taken(4))]);
}

#[test]
fn a_paired_phone_reconnects_with_the_keys_it_kept() {
    let (keys, link) = computer();
    let phone_keys = KeyPair::generate().unwrap();
    let kept = Paired {
        room: link.room,
        computer: link.computer,
        keys: phone_keys.clone(),
    };
    let kept = Paired::from_text(&kept.to_text()).unwrap();
    assert_eq!(kept.keys.public(), phone_keys.public());

    let (mut phone, sent) = Phone::reconnect(kept).unwrap();
    let Frame::Hello(hello) = frame(&sent[0]) else {
        panic!("no hello")
    };
    assert_eq!(
        Hello::from_bytes(&hello),
        Ok(Hello::Reconnecting(*phone_keys.public()))
    );
    let Frame::Handshake(first) = frame(&sent[1]) else {
        panic!("no handshake")
    };
    let mut computer =
        Handshake::reconnecting(Side::Computer, &keys, phone_keys.public(), &hello).unwrap();
    computer.read(&first).unwrap();
    let answer = Frame::Handshake(computer.write(b"").unwrap()).to_bytes();

    assert_eq!(phone.take(&answer).unwrap(), [Heard::Connected]);
    assert!(phone.send(&Event::Scroll { down: true }).is_some());
}

#[test]
fn what_the_page_kept_that_isnt_a_pairing_is_none() {
    for text in ["", "ab.cd", "0303.zz.00.00", &"0".repeat(200)] {
        assert!(Paired::from_text(text).is_none(), "{text}");
    }
}

#[test]
fn a_refusal_is_heard_and_a_message_out_of_turn_ends_the_connection() {
    let (_, link) = computer();
    let (mut phone, _) = Phone::pair(&link, "Pixel 9").unwrap();

    assert_eq!(
        phone
            .take(&Frame::Refused(Refusal::Expired).to_bytes())
            .unwrap(),
        [Heard::Refused(Refusal::Expired)]
    );
    assert!(
        phone.send(&Event::Scroll { down: true }).is_none(),
        "no channel yet"
    );
    assert!(matches!(
        phone.take(&Frame::Sealed(vec![1, 2, 3]).to_bytes()),
        Err(PhoneError::Unexpected)
    ));
    assert!(
        phone
            .take(&Frame::Handshake(vec![0; 48]).to_bytes())
            .is_err(),
        "nothing more"
    );
}

#[test]
fn a_computer_other_than_the_links_is_refused() {
    let (_, link) = computer();
    let impostor = KeyPair::generate().unwrap();
    let (mut phone, sent) = Phone::pair(&link, "Pixel 9").unwrap();
    let Frame::Hello(hello) = frame(&sent[0]) else {
        panic!("no hello")
    };
    let Frame::Handshake(first) = frame(&sent[1]) else {
        panic!("no handshake")
    };
    let mut computer = Handshake::pairing(Side::Computer, &impostor, &link.secret, &hello).unwrap();
    computer.read(&first).unwrap();

    let answer = Frame::Handshake(computer.write(b"").unwrap()).to_bytes();

    assert!(matches!(
        phone.take(&answer),
        Err(PhoneError::Noise(Error::WrongKey))
    ));
}

fn enter() -> Key {
    Key {
        code: openclank_noise::event::Code::Enter,
        modifiers: 0,
    }
}

#[test]
fn a_key_names_the_last_update_this_connection_drew_and_none_before_it() {
    let (mut phone, mut computer, _) = paired();
    assert_eq!(
        phone.key(enter()),
        Event::Key {
            key: enter(),
            seen: 0
        }
    );

    phone
        .take(&sealed(&mut computer, &update(7).to_messages()[0]))
        .unwrap();
    assert_eq!(
        phone.key(enter()),
        Event::Key {
            key: enter(),
            seen: 7
        }
    );

    // The next connection is a new phone, its numbers from the start.
    let (again, _, _) = paired();
    assert_eq!(
        again.key(enter()),
        Event::Key {
            key: enter(),
            seen: 0
        }
    );
}

#[test]
fn a_prompt_taken_clears_the_box_only_while_it_holds_what_was_sent() {
    let mut outbox = Outbox::default();
    let Some(Event::Prompt { number, text }) = outbox.send("fix the test") else {
        panic!("not sent")
    };
    assert_eq!((number, text.as_str()), (1, "fix the test"));
    assert_eq!(outbox.send("another"), None, "one at a time");
    assert!(!outbox.taken(Taken(9), "fix the test"), "another number");
    assert!(
        !outbox.taken(Taken(1), "fix the test, and the docs"),
        "edited since"
    );

    assert!(matches!(
        outbox.send("next"),
        Some(Event::Prompt { number: 2, .. })
    ));
    assert!(outbox.taken(Taken(2), "next"));
    assert_eq!(outbox.send("  \n"), None, "a blank one isn't sent");
}

#[test]
fn a_prompt_on_its_way_when_the_connection_drops_is_unconfirmed_and_never_sent_again() {
    let mut outbox = Outbox::default();
    outbox.send("fix the test");

    assert!(outbox.dropped());
    assert!(!outbox.dropped(), "said once");
    assert!(
        !outbox.taken(Taken(1), "fix the test"),
        "a late word changes nothing"
    );
    assert!(matches!(
        outbox.send("fix the test"),
        Some(Event::Prompt { number: 2, .. })
    ));
}
