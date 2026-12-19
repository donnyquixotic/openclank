//! The lines a session starts with: the version and the folder, then three
//! checks from what launch knows, running nothing: the model, the project
//! and the sandbox.

use openclank_core::record::Binding;
use ratatui::style::Style;
use ratatui::text::Span;

use super::App;
use super::tasks::counted;
use crate::mark::{self, Mark};
use crate::menu::Menu;
use crate::row::Row;
use crate::theme::{self, Role};

/// The cells a check's name and the space after it take.
const NAME: usize = 9;

/// What the start and the Status tab say of a sandbox not checked yet.
pub(super) const SANDBOX_UNCHECKED: &str = "checked when you switch to full-auto";

/// What launch knows as a session starts, which its first lines and the
/// `/` menu show.
#[derive(Clone, Debug)]
pub struct Start {
    /// The folder the session works in, as you'd type it: `~/src/demo`.
    pub folder: String,
    /// The session's model, shown as `endpoint/model`.
    pub model: Binding,
    /// What follows the model's name when the catalog doesn't describe it.
    pub model_note: Option<String>,
    /// Whether the session reads an `AGENTS.md`: yours, or one in the
    /// project from its top down to the folder.
    pub guidance: bool,
    /// Your skills and the project's, beside the built-in ones: each name,
    /// and the first line of what it's for.
    pub skills: Vec<(String, String)>,
    /// The MCP servers in your configuration, by name, as the start found
    /// them.
    pub mcp: Vec<(String, McpStart)>,
    /// What the start found of the sandbox.
    pub sandbox: SandboxCheck,
}

/// What the start found of an MCP server in your configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpStart {
    /// It started, offering this many tools.
    Started(usize),
    /// Its `folders` leave this one out.
    NotHere,
    /// It didn't start, for this reason.
    Failed(String),
}

/// What a start knows of the sandbox.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SandboxCheck {
    /// A start outside full-auto doesn't probe it.
    #[default]
    NotChecked,
    /// A full-auto start probed it, and it works.
    Ready,
    /// `--no-sandbox`: full-auto runs commands as you.
    Off,
}

impl App {
    /// The interface for a session that starts as `start` says, which its
    /// first lines show.
    #[must_use]
    pub fn with_start(mut self, start: &Start) -> Self {
        self.transcript.show(start_rows(start));
        self.sandbox = start.sandbox;
        self.mcp.clone_from(&start.mcp);
        self.name_folder(&start.folder);
        self.menu = Menu::new(start.skills.clone());
        self
    }
}

/// The version and the folder, then each check with its mark.
fn start_rows(start: &Start) -> Vec<Row> {
    let sep = mark::separator();
    let version = env!("CARGO_PKG_VERSION");
    let guidance = if start.guidance {
        "AGENTS.md"
    } else {
        "no AGENTS.md"
    };
    let project = [
        Some(guidance.to_owned()),
        counted(start.skills.len(), "skill"),
        counted(
            start
                .mcp
                .iter()
                .filter(|(_, found)| matches!(found, McpStart::Started(_)))
                .count(),
            "MCP server",
        ),
    ];
    let project = project.into_iter().flatten().collect::<Vec<_>>().join(sep);
    let model = match &start.model_note {
        Some(note) => format!("{}{sep}{note}", start.model),
        None => start.model.to_string(),
    };
    let found = Style::new();
    let mut first = Row::default();
    for (text, style) in mark::wordmark() {
        first.push(text, style);
    }
    first.push(&format!(" {version}{sep}{}", start.folder), Style::new());
    vec![
        first,
        check(Mark::Finished, "model", &model, found),
        check(Mark::Finished, "project", &project, found),
        sandbox_row(start.sandbox),
    ]
}

/// The sandbox's check with its mark, as the start and a switch to
/// full-auto show it.
pub(super) fn sandbox_row(sandbox: SandboxCheck) -> Row {
    match sandbox {
        SandboxCheck::NotChecked => {
            let dim = theme::style(Role::Dim);
            check(Mark::Waiting, "sandbox", SANDBOX_UNCHECKED, dim)
        }
        SandboxCheck::Ready => check(Mark::Finished, "sandbox", "ready", Style::new()),
        SandboxCheck::Off => check(
            Mark::NeedsYou,
            "sandbox",
            "no sandbox",
            Mark::NeedsYou.style(),
        ),
    }
}

/// The check `name` with `mark`, saying `text` in `style`.
fn check(mark: Mark, name: &str, text: &str, style: Style) -> Row {
    let mut row = Row::new(mark.lead(), vec![Span::raw("  ")]);
    let name_style = if mark == Mark::Waiting {
        style
    } else {
        Style::new()
    };
    row.push(&format!("{name:NAME$}"), name_style);
    row.push(text, style);
    row
}

#[cfg(test)]
mod tests {
    use ratatui::style::Color;

    use ratatui::style::Modifier;

    use super::*;
    use crate::testing::{draw, texts};

    /// A1's start: an ordinary one, in ask.
    fn a1() -> Start {
        Start {
            folder: "~/src/openclank-demo".to_owned(),
            model: Binding {
                endpoint: "openrouter".to_owned(),
                model: "anthropic/claude-haiku-5.5".to_owned(),
                effort: None,
            },
            model_note: None,
            guidance: true,
            skills: ["deploy", "release-notes", "triage", "upgrade"]
                .map(|name| (name.to_owned(), format!("what {name} does")))
                .into(),
            mcp: vec![
                ("files".to_owned(), McpStart::Started(14)),
                ("github".to_owned(), McpStart::Started(3)),
            ],
            sandbox: SandboxCheck::NotChecked,
        }
    }

    /// The version line as it reads in this build, separated by `sep`.
    fn version(sep: &str) -> String {
        format!(
            "OpenClank {}{sep}~/src/openclank-demo",
            env!("CARGO_PKG_VERSION")
        )
    }

    #[test]
    fn a_model_the_catalog_lacks_says_so_after_its_name() {
        let start = Start {
            model_note: Some("isn't in the catalog".to_owned()),
            ..a1()
        };
        assert_eq!(
            texts(&start_rows(&start), 120)[1],
            "● model    openrouter/anthropic/claude-haiku-5.5 · isn't in the catalog"
        );
    }

    #[test]
    fn an_ordinary_start_says_when_the_sandbox_is_checked_as_a1_draws_it() {
        let rows = start_rows(&a1());
        assert_eq!(
            texts(&rows, 80),
            [
                &version(" · "),
                "● model    openrouter/anthropic/claude-haiku-5.5",
                "● project  AGENTS.md · 4 skills · 2 MCP servers",
                "○ sandbox  checked when you switch to full-auto",
            ]
        );
        let buffer = draw(&rows, 80);
        let bold = |x| buffer[(x, 0)].modifier.contains(Modifier::BOLD);
        assert_eq!((0..11).map(bold).collect::<Vec<_>>(), wordmark_bold());
        assert_eq!(buffer[(0, 1)].fg, Color::Green);
        assert_eq!(buffer[(0, 2)].fg, Color::Green);
        assert_eq!(buffer[(2, 1)].fg, Color::Reset);
        for x in [0, 2, 11] {
            assert!(buffer[(x, 3)].modifier.contains(Modifier::DIM), "{x}");
        }
    }

    /// Which of the first line's first eleven cells are bold: "Clank" alone,
    /// not "Open" or the space and version after it.
    fn wordmark_bold() -> Vec<bool> {
        (0..11).map(|x| (4..9).contains(&x)).collect()
    }

    #[test]
    fn without_color_the_wordmark_keeps_its_bold() {
        mark::use_no_color();
        let buffer = draw(&start_rows(&a1()), 80);
        let bold = |x| buffer[(x, 0)].modifier.contains(Modifier::BOLD);
        assert_eq!((0..11).map(bold).collect::<Vec<_>>(), wordmark_bold());
    }

    #[test]
    fn a_full_auto_start_says_whether_the_sandbox_is_ready() {
        let sandbox = |sandbox| {
            let rows = start_rows(&Start { sandbox, ..a1() });
            let color = draw(&rows, 80)[(11, 3)].fg;
            (texts(&rows, 80)[3].clone(), color)
        };
        assert_eq!(
            sandbox(SandboxCheck::Ready),
            ("● sandbox  ready".to_owned(), Color::Reset)
        );
        assert_eq!(
            sandbox(SandboxCheck::Off),
            ("● sandbox  no sandbox".to_owned(), Color::Yellow)
        );
    }

    #[test]
    fn mcp_lists_each_server_as_the_start_found_it_and_counts_only_those_that_started() {
        let start = Start {
            mcp: vec![
                ("files".to_owned(), McpStart::Started(14)),
                ("notes".to_owned(), McpStart::NotHere),
                (
                    "jira".to_owned(),
                    McpStart::Failed("npx: not found".to_owned()),
                ),
            ],
            ..a1()
        };
        assert!(texts(&start_rows(&start), 80)[2].ends_with("1 MCP server"));
        let mut app = App::new(std::sync::Arc::default()).with_start(&start);
        app.paste("/mcp");
        let enter =
            ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Enter);
        assert_eq!(app.key(enter), None);
        let Some(crate::app::Open::Picker(picker, _)) = &app.picker else {
            panic!("no list open")
        };
        let rows: Vec<String> = picker.rows().iter().map(Row::text).collect();
        assert_eq!(
            rows,
            [
                "MCP servers:",
                "  files  started, 14 tools",
                "  notes  not started here: its folders leave this one out",
                "  jira   didn't start: npx: not found",
                "  Add Context7, up-to-date library documentation for agents? Your library questions are sent to Context7 (Upstash): https://upstash.com/privacy",
                "  Add it with: openclank mcp context7",
                "Esc to close",
            ]
        );
        // Once configured, Context7 isn't offered.
        let mut offered = App::new(std::sync::Arc::default()).with_start(&Start {
            mcp: vec![("context7".to_owned(), McpStart::Started(2))],
            ..a1()
        });
        offered.paste("/mcp");
        offered.key(enter);
        let Some(crate::app::Open::Picker(picker, _)) = &offered.picker else {
            panic!("no list open")
        };
        let rows: Vec<String> = picker.rows().iter().map(Row::text).collect();
        assert!(
            !rows.iter().any(|row| row.contains("Add Context7")),
            "{rows:?}"
        );
        let mut none = App::new(std::sync::Arc::default()).with_start(&Start {
            mcp: Vec::new(),
            ..a1()
        });
        none.paste("/mcp");
        none.key(enter);
        let Some(crate::app::Open::Picker(picker, _)) = &none.picker else {
            panic!("no list open")
        };
        assert!(
            picker.rows()[1]
                .text()
                .contains("openclank mcp add <name> -- <command>")
        );
    }

    #[test]
    fn a_project_without_guidance_says_so_and_leaves_out_what_it_has_none_of() {
        let start = Start {
            guidance: false,
            skills: vec![("deploy".to_owned(), "ship it".to_owned())],
            mcp: Vec::new(),
            ..a1()
        };
        assert_eq!(
            texts(&start_rows(&start), 80)[2],
            "● project  no AGENTS.md · 1 skill"
        );
    }

    #[test]
    fn the_start_in_its_plain_form_is_ascii_as_a1_draws_it() {
        mark::use_plain_forms();
        assert_eq!(
            texts(&start_rows(&a1()), 80),
            [
                &version(" | "),
                "* model    openrouter/anthropic/claude-haiku-5.5",
                "* project  AGENTS.md | 4 skills | 2 MCP servers",
                "o sandbox  checked when you switch to full-auto",
            ]
        );
        let buffer = draw(&start_rows(&a1()), 80);
        assert!((0..20).all(|x| buffer[(x, 0)].modifier.is_empty()));
    }
}
