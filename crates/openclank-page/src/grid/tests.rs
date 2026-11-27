use openclank_noise::update::BOLD;
use openclank_noise::{Cell, Style};

use super::*;

fn cell(x: u16, y: u16, symbol: &str) -> Cell {
    Cell {
        x,
        y,
        symbol: symbol.to_owned(),
        style: Style::default(),
        wide: matches!(symbol, "日" | "本" | "🙂"),
    }
}

/// `text` from column `x` of row `y`, a cell for each symbol.
fn line(x: u16, y: u16, text: &str) -> Vec<Cell> {
    let mut x = x;
    let mut cells = Vec::new();
    for symbol in text.chars().map(String::from) {
        let next = cell(x, y, &symbol);
        x += if next.wide { 2 } else { 1 };
        cells.push(next);
    }
    cells
}

fn update(whole: bool, cells: Vec<Cell>) -> Update {
    Update {
        number: 1,
        whole,
        width: 12,
        height: 3,
        cursor: Some((1, 2)),
        cells,
    }
}

fn text(grid: &Grid, y: u16) -> String {
    grid.runs(y).into_iter().map(|run| run.text).collect()
}

#[test]
fn a_whole_update_then_changes_paints_what_the_final_whole_update_does() {
    let mut changed = Grid::default();
    changed.apply(&update(
        true,
        [line(0, 0, "日本 ab"), line(0, 1, "first")].concat(),
    ));
    // A wide symbol written over by a narrow one, a narrow one by a wide
    // one, half a wide symbol covered, and a blank erasing text.
    changed.apply(&update(
        false,
        [line(0, 0, "x"), line(4, 0, "🙂"), line(3, 1, "  ")].concat(),
    ));
    let mut whole = Grid::default();
    whole.apply(&update(
        true,
        [line(0, 0, "x 本🙂b"), line(0, 1, "fir")].concat(),
    ));

    assert_eq!(changed, whole);
    assert_eq!(text(&changed, 0), "x 本🙂b");
    assert_eq!(text(&changed, 1), "fir");
    assert_eq!(changed.cursor(), Some((1, 2)));
}

#[test]
fn a_whole_update_or_a_new_size_starts_blank_and_changes_every_row() {
    let mut grid = Grid::default();
    assert_eq!(grid.apply(&update(true, line(0, 0, "abc"))), [0, 1, 2]);
    assert_eq!(grid.apply(&update(false, line(0, 1, "d"))), [1]);
    assert_eq!(grid.apply(&update(true, line(0, 2, "e"))), [0, 1, 2]);
    assert_eq!(text(&grid, 0), "");

    let wider = Update {
        width: 20,
        ..update(false, Vec::new())
    };
    assert_eq!(grid.apply(&wider), [0, 1, 2]);
    assert_eq!((grid.width(), grid.height()), (20, 3));
    assert_eq!(text(&grid, 2), "");
}

#[test]
fn a_cell_outside_the_screen_is_left_out() {
    let mut grid = Grid::default();
    let outside = vec![cell(12, 0, "a"), cell(11, 1, "日"), cell(0, 3, "b")];

    assert_eq!(grid.apply(&update(true, outside)), [0, 1, 2]);
    assert!((0..3).all(|y| text(&grid, y).is_empty()));
}

#[test]
fn a_row_paints_as_runs_of_one_style_with_each_wide_symbol_alone() {
    let mut grid = Grid::default();
    let bold = Style {
        modifiers: BOLD,
        ..Style::default()
    };
    let mut cells = line(0, 0, "ab日c");
    cells[3].style = bold;
    grid.apply(&update(true, cells));

    let runs: Vec<(String, bool, bool)> = grid
        .runs(0)
        .into_iter()
        .map(|run| (run.text, run.style == bold, run.wide))
        .collect();
    assert_eq!(
        runs,
        [
            ("ab".to_owned(), false, false),
            ("日".to_owned(), false, true),
            ("c".to_owned(), true, false),
        ]
    );
}
