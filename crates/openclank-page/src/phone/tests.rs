use openclank_noise::{Secret, Update, VERSION, introduced};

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
    let intro = computer.read(&last).unwrap();
    let (pre_shared, name) = introduced(&intro).unwrap();
    assert_eq!(name, "Pixel 9");
    assert_eq!(pre_shared, phone.paired().secret, "the key it keeps");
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
    let still_here = sealed(&mut computer, &STILL_HERE);
    assert_eq!(phone.take(&still_here).unwrap(), []);
    let closing = sealed(&mut computer, &Closing::Forgotten.to_bytes());
    assert_eq!(
        phone.take(&closing).unwrap(),
        [Heard::Closing(Closing::Forgotten)]
    );
}

#[test]
fn a_paired_phone_reconnects_with_the_keys_it_kept() {
    let (keys, link) = computer();
    let phone_keys = KeyPair::generate().unwrap();
    let pre_shared = Secret::generate().unwrap();
    let kept = Paired {
        room: link.room,
        computer: link.computer,
        keys: phone_keys.clone(),
        secret: pre_shared.clone(),
    };
    let kept = Paired::from_text(&kept.to_text()).unwrap();
    assert_eq!(kept.keys.public(), phone_keys.public());
    assert_eq!(kept.secret, pre_shared);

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
    let mut computer = Handshake::reconnecting(
        Side::Computer,
        &keys,
        phone_keys.public(),
        &pre_shared,
        &hello,
    )
    .unwrap();
    computer.read(&first).unwrap();
    let answer = Frame::Handshake(computer.write(b"").unwrap()).to_bytes();

    assert_eq!(phone.take(&answer).unwrap(), [Heard::Connected]);
    assert!(phone.send(&Event::Scroll { down: true }).is_some());
}

#[test]
fn what_the_page_kept_that_isnt_a_pairing_is_none() {
    for text in ["", "ab.cd", "0303.zz.00.00.00", &"0".repeat(200)] {
        assert!(Paired::from_text(text).is_none(), "{text}");
    }
}

#[test]
fn a_pairing_kept_before_pre_shared_keys_isnt_one_so_the_page_asks_to_pair() {
    let keys = KeyPair::generate().unwrap();
    let kept = Paired {
        room: [3; ROOM_LENGTH],
        computer: *KeyPair::generate().unwrap().public(),
        keys,
        secret: Secret::generate().unwrap(),
    }
    .to_text();
    let (older, _) = kept.rsplit_once('.').unwrap();
    assert!(Paired::from_text(&kept).is_some());
    assert!(Paired::from_text(older).is_none());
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
}

/// A phone kept as `phone_keys` reconnected to the computer with `keys`,
/// its handshake done.
fn reconnected(keys: &KeyPair, phone_keys: &KeyPair) -> (Phone, Channel) {
    let pre_shared = Secret::from_bytes([5; 32]);
    let kept = Paired {
        room: [3; ROOM_LENGTH],
        computer: *keys.public(),
        keys: phone_keys.clone(),
        secret: pre_shared.clone(),
    };
    let (mut phone, sent) = Phone::reconnect(kept).unwrap();
    let Frame::Hello(hello) = frame(&sent[0]) else {
        panic!("no hello")
    };
    let Frame::Handshake(first) = frame(&sent[1]) else {
        panic!("no handshake")
    };
    let mut computer = Handshake::reconnecting(
        Side::Computer,
        keys,
        phone_keys.public(),
        &pre_shared,
        &hello,
    )
    .unwrap();
    computer.read(&first).unwrap();
    let answer = Frame::Handshake(computer.write(b"").unwrap()).to_bytes();
    assert_eq!(phone.take(&answer).unwrap(), [Heard::Connected]);
    (phone, computer.finish().unwrap())
}

#[test]
fn a_reconnected_phones_keys_name_no_update_until_it_draws_one() {
    let (keys, phone_keys) = (KeyPair::generate().unwrap(), KeyPair::generate().unwrap());
    let (mut first, mut computer) = reconnected(&keys, &phone_keys);
    first
        .take(&sealed(&mut computer, &update(40).to_messages()[0]))
        .unwrap();
    assert_eq!(
        first.key(enter()),
        Event::Key {
            key: enter(),
            seen: 40
        }
    );

    let (again, _) = reconnected(&keys, &phone_keys);

    assert_eq!(
        again.key(enter()),
        Event::Key {
            key: enter(),
            seen: 0
        }
    );
}

#[test]
fn before_the_desks_yes_only_the_phones_size_is_sent() {
    let (mut phone, mut computer, _) = paired();
    let prompt = Event::Prompt {
        number: 1,
        text: "ls".to_owned(),
    };

    assert!(!phone.connected());
    assert!(phone.send(&prompt).is_none());
    assert!(phone.send(&phone.key(enter())).is_none());
    assert!(phone.still_here().is_none());
    assert!(
        phone
            .send(&Event::Resize {
                width: 48,
                height: 40
            })
            .is_some()
    );
    phone
        .take(&sealed(&mut computer, &update(1).to_messages()[0]))
        .unwrap();
    assert!(phone.connected());
    assert!(phone.send(&prompt).is_some());
    let still_here = phone.still_here().unwrap().unwrap();
    assert!(matches!(frame(&still_here), Frame::Sealed(_)));
}

#[test]
fn a_prompt_too_long_for_one_message_isnt_sent_and_one_that_just_fits_is() {
    let mut outbox = Outbox::default();
    // A prompt's kind and number take nine bytes.
    let fits = "a".repeat(LONGEST_TEXT - 9);

    assert_eq!(outbox.send(&format!("{fits}a")), Err(Unsent::TooLong));
    let Ok(prompt) = outbox.send(&fits) else {
        panic!("not sent")
    };
    let (mut phone, mut computer, _) = paired();
    phone
        .take(&sealed(&mut computer, &update(1).to_messages()[0]))
        .unwrap();
    assert!(matches!(phone.send(&prompt), Some(Ok(_))));
}

#[test]
fn a_prompt_taken_clears_the_box_only_while_it_holds_what_was_sent() {
    let mut outbox = Outbox::default();
    let Ok(Event::Prompt { number, text }) = outbox.send("fix the test") else {
        panic!("not sent")
    };
    assert_eq!((number, text.as_str()), (1, "fix the test"));
    assert_eq!(
        outbox.send("another"),
        Err(Unsent::Waiting),
        "one at a time"
    );
    assert!(!outbox.taken(Taken(9), "fix the test"), "another number");
    assert!(
        !outbox.taken(Taken(1), "fix the test, and the docs"),
        "edited since"
    );

    assert!(matches!(
        outbox.send("next"),
        Ok(Event::Prompt { number: 2, .. })
    ));
    assert!(outbox.taken(Taken(2), "next"));
    assert_eq!(outbox.send("  \n"), Err(Unsent::Blank));
}

#[test]
fn a_prompt_on_its_way_when_the_connection_drops_is_unconfirmed_and_never_sent_again() {
    let mut outbox = Outbox::default();
    outbox.send("fix the test").unwrap();

    assert!(outbox.dropped());
    assert!(!outbox.dropped(), "said once");
    assert!(
        !outbox.taken(Taken(1), "fix the test"),
        "a late word changes nothing"
    );
    assert!(matches!(
        outbox.send("fix the test"),
        Ok(Event::Prompt { number: 2, .. })
    ));
}

#[test]
fn only_the_sessions_sealed_word_makes_the_page_forget_its_keys() {
    assert!(Heard::Closing(Closing::Forgotten).forgets());
    for heard in [
        Heard::Refused(Refusal::Version(VERSION - 1)),
        Heard::Refused(Refusal::NotPaired),
        Heard::Refused(Refusal::Expired),
        Heard::Closing(Closing::TurnedOff),
        Heard::Connected,
    ] {
        assert!(!heard.forgets(), "{heard:?}");
    }
}

#[test]
fn a_page_of_another_version_loads_itself_again_once_before_asking_for_the_relay_to_be_updated() {
    let version = Refusal::Version(VERSION + 1);

    assert_eq!(refused(version, false, false), Refused::Reload);
    assert_eq!(
        refused(version, true, false),
        Refused::Say(UPDATE_THE_RELAY)
    );
    assert!(UPDATE_THE_RELAY.starts_with("Update the relay"));
    for reloaded in [false, true] {
        assert!(matches!(
            refused(Refusal::Expired, reloaded, false),
            Refused::Say("This code has expired. /remote shows a new one.")
        ));
        assert!(matches!(
            refused(Refusal::NotPaired, reloaded, false),
            Refused::Say(text) if text.starts_with("This phone isn't paired")
        ));
    }
}

#[test]
fn a_page_holding_a_prompt_isnt_reloaded_for_another_version_and_loses_nothing() {
    let version = Refusal::Version(VERSION + 1);
    assert_eq!(
        refused(version, false, true),
        Refused::Say(UPDATE_THE_RELAY)
    );
}
