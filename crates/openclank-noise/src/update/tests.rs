use super::*;

fn cell(x: u16, y: u16, symbol: &str, style: Style) -> Cell {
    Cell {
        x,
        y,
        symbol: symbol.to_owned(),
        style,
        wide: symbol == "日" || symbol == "🙂",
    }
}

fn update(whole: bool, cells: Vec<Cell>) -> Update {
    Update {
        number: 7,
        whole,
        width: 48,
        height: 40,
        cursor: Some((3, 39)),
        cells,
    }
}

/// The cells `messages` carry, decoded one after another.
fn decoded(messages: &[Vec<u8>]) -> Vec<Update> {
    messages
        .iter()
        .map(|message| Update::from_bytes(message).unwrap())
        .collect()
}

// The page decodes what the session encodes, so this runs in both builds.
#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
fn an_update_decodes_to_the_cells_it_was_made_of() {
    let bold = Style {
        foreground: Color::Indexed(4),
        background: Color::Rgb(1, 2, 3),
        modifiers: BOLD | UNDERLINED,
    };
    let sent = update(
        true,
        vec![
            cell(0, 0, "a", Style::default()),
            cell(1, 0, "b", Style::default()),
            cell(2, 0, "日", Style::default()),
            cell(4, 0, "c", bold),
            cell(7, 0, "🙂", bold),
            cell(0, 5, "e\u{301}", Style::default()),
        ],
    );

    let messages = sent.to_messages();

    assert_eq!(messages.len(), 1);
    assert_eq!(decoded(&messages), [sent]);
}

#[test]
fn an_update_with_no_cells_still_carries_its_size_and_cursor() {
    let sent = Update {
        cursor: None,
        ..update(false, Vec::new())
    };

    assert_eq!(decoded(&sent.to_messages()), [sent]);
}

#[test]
fn an_update_too_long_for_one_message_goes_on_as_changes() {
    let styles = [
        Style::default(),
        Style {
            modifiers: REVERSED,
            ..Style::default()
        },
    ];
    let cells: Vec<Cell> = (0..200_u16)
        .flat_map(|y| (0..200_u16).map(move |x| (x, y)))
        .map(|(x, y)| cell(x, y, "語", styles[usize::from(x % 2)]))
        .collect();
    let sent = Update {
        width: 200,
        height: 200,
        ..update(true, cells)
    };

    let messages = sent.to_messages();

    assert!(messages.len() > 1);
    assert!(messages.iter().all(|message| message.len() <= LONGEST_TEXT));
    let updates = decoded(&messages);
    let (last, parts) = updates.split_last().unwrap();
    assert_eq!(
        last.number, sent.number,
        "the last part says the update's number"
    );
    assert!(
        parts.iter().all(|part| part.number == sent.number - 1),
        "the others the one before"
    );
    assert!(updates[0].whole);
    assert!(updates[1..].iter().all(|update| !update.whole));
    let cells: Vec<Cell> = updates
        .into_iter()
        .flat_map(|update| update.cells)
        .collect();
    assert_eq!(cells, sent.cells);
}

#[test]
fn a_symbol_too_long_for_a_cell_is_sent_as_a_replacement() {
    let long = format!("e{}", "\u{301}".repeat(200));

    let updates = decoded(&update(true, vec![cell(0, 0, &long, Style::default())]).to_messages());

    assert_eq!(updates[0].cells[0].symbol, REPLACED);
}

#[test]
fn bytes_that_arent_an_update_are_refused() {
    let message = update(true, vec![cell(0, 0, "a", Style::default())])
        .to_messages()
        .remove(0);
    let mut another_kind = message.clone();
    another_kind[0] = 1;
    let mut not_text = message.clone();
    *not_text.last_mut().unwrap() = 0xff;

    for bytes in [
        &[][..],
        &another_kind,
        &not_text,
        &message[..message.len() - 1],
        &[message.as_slice(), &[0]].concat(),
    ] {
        assert_eq!(
            Update::from_bytes(bytes),
            Err(NotFromTheSession),
            "{bytes:?}"
        );
    }
}

#[test]
fn the_word_that_a_prompt_was_taken_reads_back_and_is_no_update() {
    let taken = Taken(41).to_bytes();

    assert_eq!(Taken::from_bytes(&taken), Ok(Taken(41)));
    assert_eq!(Update::from_bytes(&taken), Err(NotFromTheSession));
    let update = update(false, Vec::new()).to_messages().remove(0);
    assert_eq!(Taken::from_bytes(&update), Err(NotFromTheSession));
    assert_eq!(Taken::from_bytes(&taken[..8]), Err(NotFromTheSession));
}

#[test]
fn the_word_that_the_connection_is_ending_reads_back_and_is_nothing_else() {
    for closing in [Closing::TurnedOff, Closing::Forgotten] {
        let bytes = closing.to_bytes();
        assert_eq!(Closing::from_bytes(&bytes), Ok(closing));
        assert_eq!(Update::from_bytes(&bytes), Err(NotFromTheSession));
        assert_eq!(Taken::from_bytes(&bytes), Err(NotFromTheSession));
    }
    for bytes in [&[2][..], &[2, 2], &[2, 0, 0], &Taken(0).to_bytes()] {
        assert_eq!(Closing::from_bytes(bytes), Err(NotFromTheSession));
    }
}
