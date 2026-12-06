use super::*;
use crate::link::hex;

/// RFC 7748's two X25519 key pairs, so the transcript has fixed keys: the
/// phone's, then the computer's.
fn phone_keys() -> KeyPair {
    KeyPair::from_halves(
        bytes("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a"),
        bytes("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"),
    )
}

fn computer_keys() -> KeyPair {
    KeyPair::from_halves(
        bytes("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb"),
        bytes("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"),
    )
}

const SECRET: Secret = Secret::from_bytes([7; KEY_LENGTH]);

/// The pre-shared key the phone makes when it pairs.
const PRE_SHARED: Secret = Secret::from_bytes([9; KEY_LENGTH]);

fn bytes(hex: &str) -> [u8; KEY_LENGTH] {
    unhex(hex).unwrap()
}

/// Runs `phone`'s handshake against `computer`'s, the phone first, each
/// message carrying its payload in `payloads` and written to `transcript`,
/// and returns the channels, the phone's first, and the last payload read.
fn run(
    mut phone: Handshake,
    mut computer: Handshake,
    payloads: &[&[u8]],
    transcript: &mut Vec<String>,
) -> Result<(Channel, Channel, Vec<u8>), Error> {
    let mut read = Vec::new();
    for (turn, payload) in payloads.iter().enumerate() {
        let (from, to) = if turn % 2 == 0 {
            (&mut phone, &mut computer)
        } else {
            (&mut computer, &mut phone)
        };
        let message = from.write(payload)?;
        transcript.push(hex(&message));
        read = to.read(&message)?;
    }
    Ok((phone.finish()?, computer.finish()?, read))
}

/// What a pairing's messages carry: nothing, then the phone's introduction.
fn introducing(intro: &[u8]) -> [&[u8]; 3] {
    [b"", b"", intro]
}

fn pairing(
    phone_secret: &Secret,
    computer_secret: &Secret,
) -> Result<(Channel, Channel, Vec<u8>), Error> {
    run(
        Handshake::pairing(Side::Phone, &phone_keys(), phone_secret, b"hello")?,
        Handshake::pairing(Side::Computer, &computer_keys(), computer_secret, b"hello")?,
        &introducing(&introduction(&PRE_SHARED, "Pixel")),
        &mut Vec::new(),
    )
}

/// A reconnection's handshake for `side`, with `secret` as its pre-shared
/// key.
fn reconnecting(side: Side, keys: &KeyPair, secret: &Secret) -> Handshake {
    let remote = match side {
        Side::Phone => computer_keys(),
        Side::Computer => phone_keys(),
    };
    Handshake::reconnecting(side, keys, remote.public(), secret, b"hello").unwrap()
}

#[test]
fn a_pairing_teaches_each_end_the_others_key_and_shows_one_code_at_both() {
    let (phone, mut computer, intro) = pairing(&SECRET, &SECRET).unwrap();
    let (pre_shared, name) = introduced(&intro).unwrap();
    assert_eq!((pre_shared, name), (PRE_SHARED, "Pixel"));
    assert_eq!(computer.remote(), phone_keys().public());
    let mut phone = phone.expecting(computer_keys().public()).unwrap();
    assert_eq!(phone.code(), computer.code());
    assert_eq!(phone.code().to_string().len(), 4);
    let sealed = phone.seal(b"ls").unwrap();
    assert_ne!(sealed, b"ls");
    assert_eq!(computer.open(&sealed).unwrap(), b"ls");
    assert_eq!(phone.open(&computer.seal(b"ok").unwrap()).unwrap(), b"ok");
}

#[test]
fn a_pairing_with_another_secret_fails_and_a_phone_checks_whose_key_it_learned() {
    let other = Secret::from_bytes([8; KEY_LENGTH]);
    assert!(matches!(pairing(&other, &SECRET), Err(Error::Noise(_))));
    let (phone, _, _) = pairing(&SECRET, &SECRET).unwrap();
    assert!(matches!(
        phone.expecting(phone_keys().public()),
        Err(Error::WrongKey)
    ));
}

#[test]
fn a_hello_the_relay_changed_fails_the_handshake() {
    let ran = run(
        Handshake::pairing(Side::Phone, &phone_keys(), &SECRET, b"hello").unwrap(),
        Handshake::pairing(Side::Computer, &computer_keys(), &SECRET, b"hellp").unwrap(),
        &introducing(&introduction(&PRE_SHARED, "Pixel")),
        &mut Vec::new(),
    );
    assert!(matches!(ran, Err(Error::Noise(_))));
}

#[test]
fn only_the_paired_phone_reconnects() {
    let computer = || reconnecting(Side::Computer, &computer_keys(), &PRE_SHARED);
    let phone = reconnecting(Side::Phone, &phone_keys(), &PRE_SHARED);
    let (mut phone, mut computer_end, _) =
        run(phone, computer(), &[b"", b""], &mut Vec::new()).unwrap();
    assert_eq!(
        computer_end.open(&phone.seal(b"ls").unwrap()).unwrap(),
        b"ls"
    );
    let stranger = KeyPair::generate().unwrap();
    let posing = reconnecting(Side::Phone, &stranger, &PRE_SHARED);
    assert!(matches!(
        run(posing, computer(), &[b"", b""], &mut Vec::new()),
        Err(Error::Noise(_))
    ));
}

#[test]
fn a_phone_with_its_keys_but_another_pre_shared_key_fails_on_its_first_message() {
    let other = Secret::from_bytes([8; KEY_LENGTH]);
    let mut phone = reconnecting(Side::Phone, &phone_keys(), &other);
    let mut computer = reconnecting(Side::Computer, &computer_keys(), &PRE_SHARED);
    let first = phone.write(b"").unwrap();
    assert!(matches!(computer.read(&first), Err(Error::Noise(_))));
}

#[test]
fn an_altered_replayed_or_reordered_message_doesnt_open() {
    let (mut phone, mut computer, _) = pairing(&SECRET, &SECRET).unwrap();
    let mut altered = phone.seal(b"ls").unwrap();
    altered[0] ^= 1;
    assert!(computer.open(&altered).is_err());

    let (mut phone, mut computer, _) = pairing(&SECRET, &SECRET).unwrap();
    phone.seal(b"one").unwrap();
    let second = phone.seal(b"two").unwrap();
    assert!(computer.open(&second).is_err(), "reordered");

    let (mut phone, mut computer, _) = pairing(&SECRET, &SECRET).unwrap();
    let first = phone.seal(b"one").unwrap();
    assert_eq!(computer.open(&first).unwrap(), b"one");
    assert!(computer.open(&first).is_err(), "replayed");
}

#[test]
fn a_message_longer_than_the_channel_carries_isnt_sealed() {
    let (mut phone, _, _) = pairing(&SECRET, &SECRET).unwrap();
    let mut text = vec![0; LONGEST_TEXT];
    let sealed = Frame::Sealed(phone.seal(&text).unwrap()).to_bytes();
    assert_eq!(sealed.len(), LONGEST_MESSAGE);
    text.push(0);
    assert!(matches!(phone.seal(&text), Err(Error::TooLong(_))));
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
fn fresh_keys_and_secrets_differ() {
    let (one, two) = (KeyPair::generate().unwrap(), KeyPair::generate().unwrap());
    assert_ne!(one.public(), two.public());
    assert_ne!(Secret::generate().unwrap(), Secret::generate().unwrap());
}

/// The handshake `builder` sets up for `side`, with `ephemeral` as its
/// ephemeral key, so its messages are fixed.
fn fixed<'a>(builder: Builder<'a>, ephemeral: &'a [u8; KEY_LENGTH], side: Side) -> Handshake {
    start(
        builder.fixed_ephemeral_key_for_testing_only(ephemeral),
        side,
    )
    .unwrap()
}

/// Both handshakes, with their hellos, the pairing ending with the phone's
/// introduction and the reconnection mixing in its pre-shared key, and a
/// message each way after each, with fixed keys and ephemeral keys, as
/// lines of hex.
fn transcript() -> Vec<String> {
    let (phone_keys, computer_keys) = (phone_keys(), computer_keys());
    let pairing = Hello::Pairing.to_bytes();
    let reconnecting = Hello::Reconnecting(*phone_keys.public()).to_bytes();
    let ephemeral = [
        [1; KEY_LENGTH],
        [2; KEY_LENGTH],
        [3; KEY_LENGTH],
        [4; KEY_LENGTH],
    ];
    let mut lines = Vec::new();
    let paired = |keys| {
        builder(PAIRING, keys, &pairing)
            .unwrap()
            .psk(3, SECRET.bytes())
            .unwrap()
    };
    let (mut phone, mut computer, _) = run(
        fixed(paired(&phone_keys), &ephemeral[0], Side::Phone),
        fixed(paired(&computer_keys), &ephemeral[1], Side::Computer),
        &introducing(&introduction(&PRE_SHARED, "Pixel")),
        &mut lines,
    )
    .unwrap();
    lines.push(phone.code().to_string());
    lines.push(hex(&phone.seal(b"ls").unwrap()));
    lines.push(hex(&computer.seal(b"ok").unwrap()));
    let known = |keys, remote| {
        let builder = builder(RECONNECTING, keys, &reconnecting).unwrap();
        let builder = builder.remote_public_key(remote).unwrap();
        builder.psk(0, PRE_SHARED.bytes()).unwrap()
    };
    let (mut phone, mut computer, _) = run(
        fixed(
            known(&phone_keys, computer_keys.public()),
            &ephemeral[2],
            Side::Phone,
        ),
        fixed(
            known(&computer_keys, phone_keys.public()),
            &ephemeral[3],
            Side::Computer,
        ),
        &[b"", b""],
        &mut lines,
    )
    .unwrap();
    lines.push(hex(&phone.seal(b"ls").unwrap()));
    lines.push(hex(&computer.seal(b"ok").unwrap()));
    lines
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
fn native_and_webassembly_builds_write_the_same_transcript() {
    let expected: Vec<&str> = include_str!("vectors.txt").lines().collect();
    assert_eq!(transcript(), expected);
}

#[test]
fn a_hello_says_which_handshake_follows_and_an_older_or_newer_one_is_told_apart() {
    let phone = *phone_keys().public();
    for hello in [Hello::Pairing, Hello::Reconnecting(phone)] {
        assert_eq!(Hello::from_bytes(&hello.to_bytes()), Ok(hello));
    }
    let first = [&[1, 1][..], &phone].concat();
    for older in [&[1, 0][..], first.as_slice()] {
        assert_eq!(Hello::from_bytes(older), Err(HelloError::Version(1)));
    }
    assert_eq!(
        Hello::from_bytes(&[3, 9, 9, 9]),
        Err(HelloError::Version(3))
    );
    for malformed in [&[][..], &[VERSION], &[VERSION, 1, 0], &[VERSION, 7]] {
        assert_eq!(Hello::from_bytes(malformed), Err(HelloError::Malformed));
    }
}

#[test]
fn a_link_carries_the_room_the_key_and_the_secret_and_nothing_else_reads_as_one() {
    let link = Link {
        room: [0xab; ROOM_LENGTH],
        computer: *computer_keys().public(),
        secret: SECRET,
    };
    let fragment = link.fragment();
    assert_eq!(fragment.len(), 22 + 1 + 43 + 1 + 43);
    assert!(
        fragment.starts_with("q6urq6urq6urq6urq6urqw."),
        "{fragment}"
    );
    assert_eq!(Link::from_fragment(&fragment), Ok(link));
    let (room, rest) = fragment.split_at(22);
    for bad in [
        String::new(),
        room.to_owned(),
        format!("{room}{rest}.AA"),
        format!("{}{rest}", &room[1..]),
        format!("{}+{rest}", &room[1..]),
        format!("{}={rest}", &room[1..]),
        // The same bytes, but with bits past the last byte set.
        format!("{}x{rest}", &room[..21]),
    ] {
        assert_eq!(Link::from_fragment(&bad), Err(NotALink), "{bad}");
    }
}

#[test]
fn a_phone_introduces_itself_with_its_pre_shared_key_and_one_short_line() {
    let intro = introduction(&PRE_SHARED, "Pixel 9 · Chrome");
    let (pre_shared, name) = introduced(&intro).unwrap();
    assert_eq!((pre_shared, name), (PRE_SHARED, "Pixel 9 · Chrome"));
    let longest = "é".repeat(LONGEST_NAME);
    let intro = introduction(&PRE_SHARED, &longest);
    assert_eq!(introduced(&intro).unwrap().1, longest);
    let too_long = "a".repeat(LONGEST_NAME + 1);
    for bad in [
        &b""[..],
        too_long.as_bytes(),
        b"Pixel\x1b[2J",
        b"two\nlines",
        &[0xff, 0xfe],
    ] {
        let intro = [PRE_SHARED.bytes(), bad].concat();
        assert!(
            matches!(introduced(&intro), Err(Error::Introduction)),
            "{bad:?}"
        );
    }
    assert!(matches!(
        introduced(&PRE_SHARED.bytes()[1..]),
        Err(Error::Introduction)
    ));
}

#[test]
fn a_frame_says_its_kind_in_its_first_byte() {
    for frame in [
        Frame::Hello(Hello::Pairing.to_bytes()),
        Frame::Handshake(vec![9; 48]),
        Frame::Sealed(vec![]),
        Frame::Refused(Refusal::Version(VERSION)),
        Frame::Refused(Refusal::Expired),
        Frame::Refused(Refusal::NotPaired),
    ] {
        assert_eq!(Frame::from_bytes(&frame.to_bytes()), Ok(frame));
    }
    assert_eq!(Frame::Handshake(vec![9]).to_bytes(), [1, 9]);
    for not_a_frame in [&[][..], &[4, 1], &[3], &[3, 3], &[3, 1, 0], &[3, 0]] {
        assert_eq!(
            Frame::from_bytes(not_a_frame),
            Err(NotAFrame),
            "{not_a_frame:?}"
        );
    }
}

#[test]
fn every_part_of_a_screen_too_long_for_one_message_fits_the_longest_one_sealed() {
    let (mut phone, mut computer, _) = pairing(&SECRET, &SECRET).unwrap();
    let cells: Vec<Cell> = (0..200_u16)
        .flat_map(|y| (0..200_u16).map(move |x| (x, y)))
        .map(|(x, y)| Cell {
            x,
            y,
            symbol: "a".to_owned(),
            style: Style::default(),
            wide: false,
        })
        .collect();
    let update = Update {
        number: 1,
        whole: true,
        width: 200,
        height: 200,
        cursor: None,
        cells,
    };

    let mut received = Vec::new();
    for text in update.to_messages() {
        let framed = Frame::Sealed(computer.seal(&text).unwrap()).to_bytes();
        assert!(framed.len() <= LONGEST_MESSAGE, "{}", framed.len());
        let Ok(Frame::Sealed(sealed)) = Frame::from_bytes(&framed) else {
            panic!("not sealed")
        };
        received.extend(
            Update::from_bytes(&phone.open(&sealed).unwrap())
                .unwrap()
                .cells,
        );
    }

    assert_eq!(received, update.cells);
}

#[test]
fn still_here_is_neither_an_event_nor_anything_the_session_says() {
    assert_eq!(Event::from_bytes(&STILL_HERE), Err(NotAnEvent));
    assert_eq!(Update::from_bytes(&STILL_HERE), Err(NotFromTheSession));
    assert_eq!(Taken::from_bytes(&STILL_HERE), Err(NotFromTheSession));
    assert_eq!(Closing::from_bytes(&STILL_HERE), Err(NotFromTheSession));
}
