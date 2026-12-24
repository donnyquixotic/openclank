//! The lines a session starts with: the version and the folder, then a
//! row only when it applies: the model's note when the catalog lacks it,
//! and `/init` in a folder trusted just now whose project has no
//! `AGENTS.md`.

use openclank_core::frontend::WideFolder;
use openclank_core::record::Binding;
use ratatui::style::Style;

use super::App;
use crate::mark;
use crate::menu::Menu;
use crate::row::Row;
use crate::theme::{self, Role};

/// Your skills and the project's, beside the built-in ones, as found when
/// called: each name, and the first line of what it's for.
pub type SkillMenu = Box<dyn Fn() -> Vec<(String, String)>>;

/// The names an `@path` can go on with: those in a directory, its text up to
/// the last `/`, that start with the text after it, sorted, a directory's
/// with a `/` after it.
pub type PathEntries = Box<dyn Fn(&str, &str) -> Vec<String>>;

/// What launch knows as a session starts, which its first lines, `/mcp`
/// and the Status tab show.
#[derive(Clone, Debug)]
pub struct Start {
    /// The folder the session works in, as you'd type it: `~/src/demo`.
    pub folder: String,
    /// The session's model, shown as `endpoint/model`.
    pub model: Binding,
    /// What follows the model's name when the catalog doesn't describe it.
    pub model_note: Option<String>,
    /// Whether the start names `/init`: a new session in a folder you
    /// trusted just now, which reads none of the project's `AGENTS.md`.
    pub offer_init: bool,
    /// The MCP servers in your configuration, by name, as the start found
    /// them.
    pub mcp: Vec<(String, McpStart)>,
    /// What the start found of the sandbox.
    pub sandbox: SandboxCheck,
    /// Which folder wider than a project the session works in, if one.
    pub wide_folder: Option<WideFolder>,
    /// What a copy of a session another process holds says where the copy
    /// ends, in place of a fork's line.
    pub copied: Option<String>,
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

/// What a start, or a switch to auto since, knows of the sandbox.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SandboxCheck {
    /// Only auto in the sandbox probes it.
    #[default]
    NotChecked,
    /// It was probed, and it works.
    Ready,
    /// The last switch to auto was refused, as this says.
    Unavailable(String),
}

impl App {
    /// The interface for a session that starts as `start` says, which its
    /// first lines show.
    #[must_use]
    pub fn with_start(mut self, start: &Start) -> Self {
        self.transcript.show(start_rows(start));
        self.sandbox.clone_from(&start.sandbox);
        self.wide_folder = start.wide_folder;
        self.copied.clone_from(&start.copied);
        self.mcp.clone_from(&start.mcp);
        self.name_folder(&start.folder);
        self
    }

    /// The interface listing in its `/` menu the skills `menu` finds,
    /// which it asks again as a `/` starts the input and before it calls a
    /// `/name` no command.
    #[must_use]
    pub fn with_skills(mut self, menu: SkillMenu) -> Self {
        self.skill_menu = Some(menu);
        self.find_skills();
        self
    }

    /// The interface completing an `@path` on Tab from what `entries` finds.
    #[must_use]
    pub fn with_path_entries(mut self, entries: PathEntries) -> Self {
        self.path_entries = Some(entries);
        self
    }

    /// Lists in the `/` menu the skills found now.
    pub(super) fn find_skills(&mut self) -> &Menu {
        if let Some(menu) = &self.skill_menu {
            self.menu = Menu::new(menu());
        }
        &self.menu
    }
}

/// The wordmark and the version, the folder under them, then the rows that
/// apply.
fn start_rows(start: &Start) -> Vec<Row> {
    let mut first = Row::default();
    for (text, style) in mark::wordmark() {
        first.push(text, style);
    }
    first.push(&format!(" v{}", env!("CARGO_PKG_VERSION")), Style::new());
    let mut rows = vec![first, Row::plain(&start.folder)];
    if let Some(note) = &start.model_note {
        rows.push(Row::plain(&format!("{} {note}", start.model)));
    }
    if start.offer_init {
        let mut init = Row::default();
        let sep = mark::separator();
        init.push(
            &format!("No AGENTS.md here{sep}/init drafts one"),
            theme::style(Role::Dim),
        );
        rows.push(init);
    }
    rows
}

#[cfg(test)]
mod tests {
    use ratatui::style::Modifier;

    use super::*;
    use crate::picker::Typing;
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
            offer_init: false,
            mcp: vec![
                ("files".to_owned(), McpStart::Started(14)),
                ("github".to_owned(), McpStart::Started(3)),
            ],
            sandbox: SandboxCheck::NotChecked,
            wide_folder: None,
            copied: None,
        }
    }

    /// The version line as it reads in this build.
    fn version() -> String {
        format!("openclank v{}", env!("CARGO_PKG_VERSION"))
    }

    #[test]
    fn a_start_is_the_version_with_the_folder_under_it_as_a1_draws_it() {
        let rows = start_rows(&a1());
        assert_eq!(
            texts(&rows, 80),
            [version().as_str(), "~/src/openclank-demo"]
        );
        let buffer = draw(&rows, 80);
        let bold = |x| buffer[(x, 0)].modifier.contains(Modifier::BOLD);
        assert_eq!((0..11).map(bold).collect::<Vec<_>>(), wordmark_bold());
    }

    /// Which of the first line's first eleven cells are bold: "clank" alone,
    /// not "open" or the space and version after it.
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
    fn a_model_the_catalog_lacks_says_so_under_the_folder() {
        let start = Start {
            model_note: Some("isn't in the catalog".to_owned()),
            ..a1()
        };
        assert_eq!(
            texts(&start_rows(&start), 120)[2..],
            ["openrouter/anthropic/claude-haiku-5.5 isn't in the catalog"]
        );
    }

    #[test]
    fn a_folder_trusted_just_now_without_agents_md_names_init_dimly() {
        let rows = start_rows(&Start {
            offer_init: true,
            ..a1()
        });
        assert_eq!(
            texts(&rows, 80)[2..],
            ["No AGENTS.md here · /init drafts one"]
        );
        assert!(draw(&rows, 80)[(0, 2)].modifier.contains(Modifier::DIM));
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
        let mut app = App::new(std::sync::Arc::default()).with_start(&start);
        app.paste("/mcp");
        let enter =
            ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Enter);
        assert_eq!(app.key(enter), None);
        let Some(crate::app::Open::Picker(picker, _)) = &app.picker else {
            panic!("no list open")
        };
        let rows: Vec<String> = picker
            .rows(80, Typing::Closes, &app.redactor)
            .iter()
            .map(Row::text)
            .collect();
        assert_eq!(
            rows,
            [
                "MCP servers:",
                "  files  started, 14 tools",
                "  notes  not started here: its folders leave this one out",
                "  jira   didn't start: npx: not found",
                "  Add Context7, up-to-date library documentation for agents? Your library questions are sent to Context7 (Upstash): https://upstash.com/privacy",
                "  Add it with: /mcp context7",
                "Esc or type to close",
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
        let rows: Vec<String> = picker
            .rows(80, Typing::Closes, &app.redactor)
            .iter()
            .map(Row::text)
            .collect();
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
        let rows: Vec<String> = picker
            .rows(100, Typing::Closes, &app.redactor)
            .iter()
            .map(Row::text)
            .collect();
        assert_eq!(
            rows[1..3],
            [
                "  None yet. Add one with: /mcp add <name> -- <command> [args...]",
                "  or, at an address:      /mcp add <name> --url <url>",
            ]
        );
    }

    #[test]
    fn the_start_in_its_plain_form_is_ascii() {
        mark::use_plain_forms();
        let rows = start_rows(&Start {
            offer_init: true,
            ..a1()
        });
        assert_eq!(
            texts(&rows, 80),
            [
                version().as_str(),
                "~/src/openclank-demo",
                "No AGENTS.md here | /init drafts one",
            ]
        );
        let buffer = draw(&rows, 80);
        assert!((0..20).all(|x| buffer[(x, 0)].modifier.is_empty()));
    }
}
