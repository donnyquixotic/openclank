use super::*;

#[test]
fn every_event_reads_back_as_it_was_sent() {
    let mut events = vec![
        Event::Resize {
            width: 48,
            height: 300,
        },
        Event::Scroll { down: false },
        Event::Scroll { down: true },
        Event::Tap { x: 4, y: 39 },
        Event::Prompt {
            number: 2,
            text: "fix the test, 日本語 🙂".to_owned(),
        },
        Event::Prompt {
            number: 3,
            text: String::new(),
        },
    ];
    let codes = [
        Code::Char('y'),
        Code::Char('語'),
        Code::Enter,
        Code::Esc,
        Code::Tab,
        Code::BackTab,
        Code::Backspace,
        Code::Delete,
        Code::Up,
        Code::Down,
        Code::Left,
        Code::Right,
        Code::Home,
        Code::End,
        Code::PageUp,
        Code::PageDown,
    ];
    events.extend(codes.into_iter().map(|code| Event::Key {
        key: Key {
            code,
            modifiers: SHIFT | CONTROL,
        },
        seen: u64::MAX,
    }));

    for event in events {
        assert_eq!(
            Event::from_bytes(&event.to_bytes()),
            Ok(event.clone()),
            "{event:?}"
        );
    }
}

#[test]
fn bytes_that_arent_an_event_are_refused() {
    let key = Event::Key {
        key: Key {
            code: Code::Enter,
            modifiers: 0,
        },
        seen: 1,
    }
    .to_bytes();
    let mut unknown_code = key.clone();
    unknown_code[1] = 15;
    let not_a_char = [
        &[KEY, 0][..],
        &0xD800_u32.to_le_bytes(),
        &[0],
        &1_u64.to_le_bytes(),
    ]
    .concat();
    let not_text = [&[PROMPT][..], &1_u64.to_le_bytes(), &[0xff]].concat();

    for bytes in [
        &[][..],
        &[RESIZE, 48, 0, 44],
        &[9, 48, 0, 44, 1],
        &key[..key.len() - 1],
        &unknown_code,
        &not_a_char,
        &not_text,
        &[PROMPT, 1, 2],
        &[SCROLL, 2],
        &[TAP, 1, 0, 2],
    ] {
        assert_eq!(Event::from_bytes(bytes), Err(NotAnEvent), "{bytes:?}");
    }
}
