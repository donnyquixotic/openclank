use openclank_core::frontend::{ChangesRead, EventKind};
use openclank_core::workspace::changes::{Change, Content, Shown, Status};
use ratatui::style::Color;

use super::*;

fn file(path: &str, status: Status, content: Content) -> Change {
    Change {
        path: path.to_owned(),
        status,
        content,
    }
}

fn files() -> Vec<Change> {
    vec![
        file(
            "src/client.rs",
            Status::Changed,
            Content::Text {
                added: 48,
                removed: 21,
            },
        ),
        file(
            "src/retry.rs",
            Status::New,
            Content::Text {
                added: 96,
                removed: 0,
            },
        ),
        file("logo.png", Status::New, Content::Binary),
    ]
}

/// The file a read asks for, `None` for the list, whatever its number.
fn asking(command: Option<Command>) -> Option<Change> {
    match command.expect("a read") {
        Command::ReadChanges { file, .. } => file,
        other => panic!("not a read: {other:?}"),
    }
}

/// The number of the read the open view asked for last.
fn asked(app: &App) -> u64 {
    match &app.picker {
        Some(super::super::Open::Changes(view)) => view.asked(),
        _ => panic!("no review open"),
    }
}

/// `read` as the answer to the read numbered `request`.
fn answer(app: &mut App, request: u64, read: ChangesRead) {
    app.apply(&crate::testing::event(EventKind::Changes { request, read }));
}

/// `read` as the answer to the read the open view asked for last.
fn read(app: &mut App, read: ChangesRead) {
    let request = asked(app);
    answer(app, request, read);
}

fn listed(app: &mut App) {
    read(app, ChangesRead::Listed(files()));
}

fn lines(count: usize) -> String {
    (1..=count).fold(String::new(), |text, n| text + &format!("+line {n}\n"))
}

#[test]
fn typing_closes_the_list_but_not_an_open_file() {
    let mut app = app();
    asking(submit(&mut app, "/diff"));
    listed(&mut app);
    asking(app.key(key(KeyCode::Enter)));
    read(&mut app, ChangesRead::Shown(Shown::Binary(None)));
    assert_eq!(app.key(key(KeyCode::Char('h'))), None);
    assert!(app.picker.is_some(), "the file stays open");
    assert_eq!(app.input.text().0, "");
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert_eq!(app.key(key(KeyCode::Char('h'))), None);
    assert!(app.picker.is_none(), "the list closed");
    assert_eq!(app.input.text().0, "h");
}

#[test]
fn diff_reads_the_list_then_a_file_and_esc_goes_back_then_closes() {
    let mut app = app();
    assert_eq!(asking(submit(&mut app, "/diff")), None);
    assert!(
        screen(&app).contains("Reading changes…"),
        "{}",
        screen(&app)
    );
    assert!(
        !screen(&app).contains("0 files"),
        "no counts before there are any: {}",
        screen(&app)
    );
    listed(&mut app);
    let list = screen(&app);
    assert!(
        list.contains("Changes since the last commit · 3 files · +144 -21"),
        "{list}"
    );
    assert!(list.contains("❯ src/client.rs  +48 -21"), "{list}");
    assert!(list.contains("  src/retry.rs   new  +96 -0"), "{list}");
    assert!(list.contains("  logo.png       new  binary"), "{list}");
    assert_eq!(
        asking(app.key(key(KeyCode::Enter))),
        Some(files()[0].clone())
    );
    read(
        &mut app,
        ChangesRead::Shown(Shown::Diff {
            text: lines(30),
            cut: false,
        }),
    );
    let opened = screen(&app);
    assert!(
        opened.contains("src/client.rs · 1 of 3 · +48 -21"),
        "{opened}"
    );
    assert!(opened.contains("+ line 30"), "{opened}");
    app.key(key(KeyCode::PageUp));
    let scrolled = screen(&app);
    assert!(scrolled.contains("+ line 20"), "{scrolled}");
    assert!(!scrolled.contains("+ line 30"), "{scrolled}");
    assert_eq!(
        asking(app.key(key(KeyCode::Right))),
        Some(files()[1].clone())
    );
    read(&mut app, ChangesRead::Shown(Shown::Binary(Some(2048))));
    assert!(
        screen(&app).contains("Binary file, not shown, 2048 bytes"),
        "{}",
        screen(&app)
    );
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert!(
        screen(&app).contains("  src/client.rs  +48 -21"),
        "{}",
        screen(&app)
    );
    assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::StopReading));
    assert!(!screen(&app).contains("src/client.rs"), "{}", screen(&app));
}

#[test]
fn esc_while_the_list_is_read_stops_it_and_it_never_opens() {
    let mut app = app();
    submit(&mut app, "/diff");
    let stopped = asked(&app);
    assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::StopReading));
    answer(&mut app, stopped, ChangesRead::Listed(files()));
    assert!(!screen(&app).contains("src/client.rs"), "{}", screen(&app));
    submit(&mut app, "/diff");
    read(&mut app, ChangesRead::Listed(Vec::new()));
    assert_eq!(
        finished(&mut app).last().unwrap(),
        "No changes since the last commit."
    );
    submit(&mut app, "/diff");
    read(&mut app, ChangesRead::Failed("git: not found".to_owned()));
    assert_eq!(finished(&mut app).last().unwrap(), "git: not found");
}

#[test]
fn the_list_fits_80_by_24_and_44_by_14() {
    for (width, height) in [(80, 24), (44, 14)] {
        let mut app = app();
        submit(&mut app, "/diff");
        listed(&mut app);
        let (backend, _) = drawn(&app, width, height);
        assert_snapshot!(format!("changes_{width}x{height}"), backend);
    }
}

#[test]
fn a_file_read_from_another_shows_nothing_of_the_old_one_and_esc_goes_back() {
    let mut app = app();
    submit(&mut app, "/diff");
    listed(&mut app);
    app.key(key(KeyCode::Enter));
    read(
        &mut app,
        ChangesRead::Shown(Shown::Diff {
            text: "+old file\n".to_owned(),
            cut: false,
        }),
    );
    app.key(key(KeyCode::Right));
    assert!(!screen(&app).contains("+old file"), "{}", screen(&app));
    assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::StopReading));
    assert!(
        screen(&app).contains("❯ src/retry.rs   new"),
        "{}",
        screen(&app)
    );
}

#[test]
fn a_line_longer_than_the_screen_scrolls_to_its_start_in_scrollback() {
    let mut app = app();
    submit(&mut app, "/diff");
    listed(&mut app);
    app.key(key(KeyCode::Enter));
    let text = format!("+START{}END\n", "x".repeat(4000));
    read(
        &mut app,
        ChangesRead::Shown(Shown::Diff { text, cut: false }),
    );
    let narrow = |app: &App| format!("{:?}", drawn(app, 44, 14).0);
    assert!(narrow(&app).contains("END"), "{}", narrow(&app));
    for _ in 0..30 {
        app.key(key(KeyCode::PageUp));
    }
    assert!(narrow(&app).contains("+ START"), "{}", narrow(&app));
    // Wider, the line takes fewer rows; held at its start, the next Page
    // Down moves at once.
    assert!(screen(&app).contains("+ START"), "{}", screen(&app));
    app.key(key(KeyCode::PageDown));
    assert!(!screen(&app).contains("+ START"), "{}", screen(&app));
}

#[test]
fn a_stopped_reads_late_answer_is_never_taken_for_a_later_read() {
    let mut app = app();
    submit(&mut app, "/diff");
    let first_list = asked(&app);
    app.key(key(KeyCode::Esc));
    submit(&mut app, "/diff");
    answer(&mut app, first_list, ChangesRead::Failed("late".to_owned()));
    assert!(
        screen(&app).contains("Reading changes…"),
        "{}",
        screen(&app)
    );
    listed(&mut app);
    app.key(key(KeyCode::Enter));
    let first_read = asked(&app);
    app.key(key(KeyCode::Esc));
    app.key(key(KeyCode::Enter));
    let late = Shown::Diff {
        text: "+an old read\n".to_owned(),
        cut: false,
    };
    answer(&mut app, first_read, ChangesRead::Shown(late));
    assert!(!screen(&app).contains("+ an old read"), "{}", screen(&app));
    let asked_now = Shown::Diff {
        text: "+the read asked for\n".to_owned(),
        cut: false,
    };
    read(&mut app, ChangesRead::Shown(asked_now));
    assert!(
        screen(&app).contains("+ the read asked for"),
        "{}",
        screen(&app)
    );
}

#[test]
fn a_name_holding_a_key_is_drawn_redacted_and_read_as_it_is() {
    let mut redactor = openclank_core::redact::Redactor::new();
    redactor.add_key("abcdefgh-1234").unwrap();
    let mut app = App::new(Arc::new(redactor)).with_screen(crate::settings::Screen::Scrollback);
    submit(&mut app, "/diff");
    let secret = file(
        "abcdefgh-1234.txt",
        Status::New,
        Content::Text {
            added: 1,
            removed: 0,
        },
    );
    read(&mut app, ChangesRead::Listed(vec![secret.clone()]));
    assert!(!screen(&app).contains("abcdefgh-1234"), "{}", screen(&app));
    assert_eq!(asking(app.key(key(KeyCode::Enter))), Some(secret));
}

/// The colors `counts`, `+N -M`, is drawn in where the screen shows it:
/// its `+` and its `-`.
fn counts_colors(app: &App, counts: &str) -> (Color, Color) {
    let (backend, _) = drawn(app, 80, 12);
    let buffer = backend.buffer();
    let minus = counts.find('-').unwrap_or_default();
    (0..12)
        .find_map(|y| {
            let cells: Vec<&str> = (0..80).map(|x| buffer[(x, y)].symbol()).collect();
            let x = cells
                .windows(counts.len())
                .position(|w| w.concat() == counts)?;
            let fg = |at: usize| buffer[(u16::try_from(at).unwrap(), y)].fg;
            Some((fg(x), fg(x + minus)))
        })
        .unwrap_or_else(|| panic!("{counts} not shown: {}", screen(app)))
}

#[test]
fn the_list_its_heading_and_an_open_files_heading_color_the_counts() {
    use crate::theme::{self, Role};
    let colors = |role| theme::style(role).fg.unwrap_or_default();
    let colored = (colors(Role::Added), colors(Role::Removed));
    let mut app = app();
    submit(&mut app, "/diff");
    listed(&mut app);
    for counts in ["+144 -21", "+48 -21", "+96 -0"] {
        assert_eq!(counts_colors(&app, counts), colored, "{counts}");
    }
    app.key(key(KeyCode::Enter));
    let text = "@@ -1 +1 @@\n-    old\n+    new\n";
    read(
        &mut app,
        ChangesRead::Shown(Shown::Diff {
            text: text.to_owned(),
            cut: false,
        }),
    );
    assert_eq!(counts_colors(&app, "+48 -21"), colored, "in scrollback");
    assert!(screen(&app).contains("\"- old "), "{}", screen(&app));
    let full = app.with_screen(crate::settings::Screen::Fullscreen);
    let (_, head, _, _) = full.thread(80).expect("the file open");
    let fg = |piece: &str| {
        let span = head.spans.iter().find(|span| span.content == piece);
        span.and_then(|span| span.style.fg).unwrap_or_default()
    };
    assert_eq!((fg("+48"), fg(" -21")), colored, "full-screen: {head}");
}

#[test]
fn a_file_opens_at_its_first_hunk_past_gits_lines_naming_it() {
    let mut app = app();
    submit(&mut app, "/diff");
    listed(&mut app);
    app.key(key(KeyCode::Enter));
    let text = "diff --git a/src/client.rs b/src/client.rs\nindex 03342a7..c35c001 100644\n--- a/src/client.rs\n+++ b/src/client.rs\n@@ -1 +1 @@\n-old\n+new\n";
    read(
        &mut app,
        ChangesRead::Shown(Shown::Diff {
            text: text.to_owned(),
            cut: false,
        }),
    );
    let opened = screen(&app);
    for line in ["@@ -1 +1 @@", "- old", "+ new"] {
        assert!(opened.contains(line), "{opened}");
    }
    for header in ["diff --git", "index 03342a7", "--- a/", "+++ b/"] {
        assert!(!opened.contains(header), "{opened}");
    }
}

#[test]
fn a_renamed_file_keeps_its_rename_and_mode_lines() {
    let mut app = app();
    submit(&mut app, "/diff");
    listed(&mut app);
    app.key(key(KeyCode::Enter));
    let text = "diff --git a/src/old.rs b/src/client.rs\nold mode 100644\nnew mode 100755\nsimilarity index 90%\nrename from src/old.rs\nrename to src/client.rs\nindex 03342a7..c35c001\n--- a/src/old.rs\n+++ b/src/client.rs\n@@ -1 +1 @@\n-old\n+new\n";
    read(
        &mut app,
        ChangesRead::Shown(Shown::Diff {
            text: text.to_owned(),
            cut: false,
        }),
    );
    let opened = screen(&app);
    for line in [
        "old mode 100644",
        "new mode 100755",
        "rename from src/old.rs",
        "rename to src/client.rs",
        "+ new",
    ] {
        assert!(opened.contains(line), "{opened}");
    }
    for name in ["diff --git", "index 03342a7", "--- a/", "+++ b/"] {
        assert!(!opened.contains(name), "{opened}");
    }
}
