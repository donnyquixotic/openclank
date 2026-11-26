//! The approval menu the keys answer while a prompt is open: yes, no, and
//! what else the prompt offers, "yes for this session" for edits and reads
//! outside the workspace, or "don't ask again" for a command, a fetch or a
//! server's tool, which saves the rules the engine offered. A short request
//! of one line is shown in the question itself; a longer one, such as an
//! edit's diff, is shown above it, so a short terminal can't cut its start.

use crate::mark;
use crate::row::Row;
use oclank_core::frontend::{Command, PromptAnswer};
use oclank_core::record::{Op, SessionId};
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::style::{Modifier, Style};

/// What a prompt is about, which decides its heading and its third answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// An edit inside the workspace.
    Edit,
    /// A file tool reaching outside the workspace: a read may be allowed for
    /// the session, an edit only once.
    Outside { read: bool },
    /// A command, with the rules "always" saves, none when it is not
    /// offered, and whether it would run outside the sandbox.
    Command {
        always: Vec<String>,
        outside_sandbox: bool,
    },
    /// A fetch, with the host "always" saves; `None` when it is not offered.
    Fetch { host: Option<String> },
    /// An MCP server's tool, with the rule "always" saves; `None` when it is
    /// not offered.
    Tool { rule: Option<String> },
}

/// What one choice of the menu does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Answer(PromptAnswer),
    /// Saves what "don't ask again" offers: a command's rules, a fetch's
    /// host or a tool's rule.
    Always,
}

/// One open approval menu.
pub(crate) struct Prompt {
    op: Op,
    kind: Kind,
    /// The delegated agent that asks, with its session; `None` for the
    /// session's own prompt.
    agent: Option<(SessionId, String)>,
    /// What the call will do, as the approval shows it: in the heading
    /// when it's short and one line, and otherwise above the question.
    display: String,
    /// Choices in the order shown, each with its key and label.
    choices: Vec<(Choice, char, String)>,
    selected: usize,
}

impl Prompt {
    /// The menu for `op`.
    pub(crate) fn new(op: Op, kind: Kind) -> Self {
        let third = match &kind {
            Kind::Edit => Some((
                Choice::Answer(PromptAnswer::ForSession),
                "Yes, and allow edits for the rest of this session".to_owned(),
            )),
            Kind::Outside { read: true } => Some((
                Choice::Answer(PromptAnswer::ForSession),
                "Yes, and allow reads in this directory for the rest of this session".to_owned(),
            )),
            Kind::Command { always, .. } if !always.is_empty() => {
                Some((Choice::Always, ALWAYS.to_owned()))
            }
            Kind::Fetch { host: Some(_) } | Kind::Tool { rule: Some(_) } => {
                Some((Choice::Always, ALWAYS.to_owned()))
            }
            Kind::Outside { read: false }
            | Kind::Command { .. }
            | Kind::Fetch { host: None }
            | Kind::Tool { rule: None } => None,
        };
        let mut choices = vec![(Choice::Answer(PromptAnswer::Yes), 'y', "Yes".to_owned())];
        choices.extend(third.map(|(choice, label)| (choice, 'a', label)));
        choices.push((Choice::Answer(PromptAnswer::No), 'n', "No".to_owned()));
        Self {
            op,
            kind,
            agent: None,
            choices,
            selected: 0,
            display: String::new(),
        }
    }

    /// The prompt as the agent `name`, in the session `session`, asks it.
    pub(crate) fn asked_by(self, session: SessionId, name: String) -> Self {
        Self {
            agent: Some((session, name)),
            ..self
        }
    }

    /// The prompt showing `display`, what the call will do, above its
    /// question.
    pub(crate) fn showing(self, display: &str) -> Self {
        Self {
            display: display.to_owned(),
            ..self
        }
    }

    /// What the call will do, as the approval shows it.
    pub(crate) fn display(&self) -> &str {
        &self.display
    }

    /// Whether the display is shown in the question itself, being one
    /// line of at most [`IN_QUESTION`] characters.
    pub(crate) fn in_question(&self) -> bool {
        !self.display.contains('\n') && self.display.chars().count() <= IN_QUESTION
    }

    /// Whether `other` asks for the same call as this prompt: the same kind
    /// of call, with what "don't ask again" saves, and the same display
    /// shown in its question. A display that short is never cut, so the
    /// same display is the same call.
    pub(crate) fn same_request(&self, other: &Self) -> bool {
        self.in_question() && self.kind == other.kind && self.display == other.display
    }

    /// The session of the agent that asks; `None` for the session's own.
    pub(crate) fn agent_session(&self) -> Option<SessionId> {
        self.agent.as_ref().map(|(session, _)| *session)
    }

    /// The operation the prompt asks about.
    pub(crate) const fn op(&self) -> Op {
        self.op
    }

    /// Handles one key: arrows move, Enter takes the selection, a letter
    /// takes its answer, and Esc answers no.
    pub(crate) fn key(&mut self, key: KeyEvent) -> Option<Command> {
        let choice = match key.code {
            KeyCode::Up => {
                self.selected = self.selected.saturating_sub(1);
                return None;
            }
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(self.choices.len() - 1);
                return None;
            }
            KeyCode::Enter => self.choices[self.selected].0,
            KeyCode::Esc => Choice::Answer(PromptAnswer::No),
            KeyCode::Char(typed) => {
                self.choices
                    .iter()
                    .find(|(_, code, _)| *code == typed.to_ascii_lowercase())?
                    .0
            }
            _ => return None,
        };
        match choice {
            Choice::Answer(answer) => Some(Command::Answer {
                session: self.agent_session(),
                op: self.op,
                answer,
            }),
            Choice::Always => self.saved().map(|rules| Command::AnswerAlways {
                session: self.agent_session(),
                op: self.op,
                rules,
            }),
        }
    }

    /// What "don't ask again" saves: a command's rules separated by `;`, a
    /// fetch's host or a tool's rule.
    fn saved(&self) -> Option<String> {
        match &self.kind {
            Kind::Command { always, .. } if !always.is_empty() => Some(always.join("; ")),
            Kind::Fetch { host: Some(saved) } | Kind::Tool { rule: Some(saved) } => {
                Some(saved.clone())
            }
            Kind::Edit
            | Kind::Outside { .. }
            | Kind::Command { .. }
            | Kind::Fetch { host: None }
            | Kind::Tool { rule: None } => None,
        }
    }

    /// The question, naming who asks and holding a one-line display, then
    /// unless `choices` is false the answers with the selected one marked.
    /// Under "don't ask again", a dim line names what it saves when that
    /// isn't the display itself.
    pub(crate) fn rows(&self, choices: bool) -> Vec<Row> {
        let (heading, wants) = match self.kind {
            Kind::Edit | Kind::Outside { read: false } => ("Make this change?", "make this change"),
            Kind::Outside { read: true } => {
                ("Read outside the workspace?", "read outside the workspace")
            }
            Kind::Command {
                outside_sandbox: true,
                ..
            } => ("Run outside the sandbox?", "run this outside the sandbox"),
            Kind::Command { .. } => ("Run this command?", "run this command"),
            Kind::Fetch { .. } => ("Fetch this page?", "fetch this page"),
            Kind::Tool { .. } => ("Use this tool?", "use this tool"),
        };
        let mut question = match &self.agent {
            Some((_, name)) => format!("{name} wants to {wants}"),
            None => heading.to_owned(),
        };
        if self.in_question() {
            let joiner = if self.agent.is_some() { ": " } else { " " };
            question = format!("{question}{joiner}{}", self.display);
        }
        let mut rows = vec![Row::plain(question.trim_end())];
        if !choices {
            return rows;
        }
        if let Some((_, name)) = &self.agent {
            rows.push(Row::plain(&format!("o opens {name}'s thread")));
        }
        let saves = self
            .saved()
            .filter(|saved| self.display.strip_prefix("$ ").unwrap_or(&self.display) != saved);
        for (index, (choice, key, text)) in self.choices.iter().enumerate() {
            let mut row = Row::default();
            if index == self.selected {
                row.push(
                    &format!("{}{text} ({key})", mark::selector()),
                    Style::new().add_modifier(Modifier::BOLD),
                );
            } else {
                row.push(&format!("  {text} ({key})"), Style::new());
            }
            rows.push(row);
            if let (Choice::Always, Some(saves)) = (choice, &saves) {
                let mut row = Row::default();
                row.push(
                    &format!("    saves {saves}"),
                    Style::new().add_modifier(Modifier::DIM),
                );
                rows.push(row);
            }
        }
        rows
    }
}

/// The most characters of a request shown in its question, about two rows
/// of a common terminal.
const IN_QUESTION: usize = 160;

/// The second choice of a prompt that saves what it allows.
const ALWAYS: &str = "Yes, and don't ask again";

#[cfg(test)]
mod tests {
    use oclank_core::record::Seq;
    use ratatui::crossterm::event::KeyModifiers;

    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn command(prompt: &mut Prompt, code: KeyCode) -> Option<Command> {
        prompt.key(key(code))
    }

    fn answer(prompt: &mut Prompt, code: KeyCode) -> Option<PromptAnswer> {
        match prompt.key(key(code)) {
            Some(Command::Answer {
                session: None,
                op,
                answer,
            }) => {
                assert_eq!(op, Seq(7));
                Some(answer)
            }
            Some(other) => panic!("{other:?}"),
            None => None,
        }
    }

    fn labels(prompt: &Prompt) -> Vec<String> {
        prompt.rows(true).iter().map(Row::text).collect()
    }

    fn command_prompt(always: &[&str], display: &str) -> Prompt {
        Prompt::new(
            Seq(7),
            Kind::Command {
                always: always.iter().map(|&rule| rule.to_owned()).collect(),
                outside_sandbox: false,
            },
        )
        .showing(display)
    }

    #[test]
    fn a_short_one_line_request_is_shown_whole_in_the_question_once() {
        let long = format!("$ touch {}", "字".repeat(60));
        let prompt = command_prompt(&[], &long);
        let rows = labels(&prompt);
        assert_eq!(rows[0], format!("Run this command? {long}"));
        assert_eq!(rows.iter().filter(|row| row.contains("touch")).count(), 1);
        let tabbed = labels(&command_prompt(&[], "$ printf 'a\tb'"));
        assert!(!tabbed[0].contains('\t'), "{tabbed:?}");
    }

    #[test]
    fn a_longer_display_is_left_to_the_transcript_above() {
        let prompt = Prompt::new(Seq(7), Kind::Edit).showing("Edit a.rs\n-old\n+new");
        assert!(!prompt.in_question());
        assert_eq!(labels(&prompt)[0], "Make this change?");
        let files: Vec<String> = (1..=150).map(|n| format!("src/file{n}.rs")).collect();
        let long = command_prompt(&[], &format!("$ git add {}", files.join(" ")));
        assert!(!long.in_question());
        assert_eq!(labels(&long)[0], "Run this command?");
    }

    #[test]
    fn without_its_choices_a_prompt_is_its_question() {
        let prompt = command_prompt(&["make"], "$ make");
        assert_eq!(
            prompt.rows(false).iter().map(Row::text).collect::<Vec<_>>(),
            ["Run this command? $ make"]
        );
    }

    #[test]
    fn each_key_takes_its_answer() {
        for (code, expected) in [
            (KeyCode::Char('y'), PromptAnswer::Yes),
            (KeyCode::Char('A'), PromptAnswer::ForSession),
            (KeyCode::Char('n'), PromptAnswer::No),
            (KeyCode::Esc, PromptAnswer::No),
            (KeyCode::Enter, PromptAnswer::Yes),
        ] {
            assert_eq!(
                answer(&mut Prompt::new(Seq(7), Kind::Edit), code),
                Some(expected)
            );
        }
        assert_eq!(
            answer(&mut Prompt::new(Seq(7), Kind::Edit), KeyCode::Char('x')),
            None
        );
    }

    #[test]
    fn the_arrows_move_the_selection_enter_takes() {
        let mut prompt = Prompt::new(Seq(7), Kind::Edit);
        assert_eq!(answer(&mut prompt, KeyCode::Up), None);
        assert_eq!(answer(&mut prompt, KeyCode::Down), None);
        assert!(labels(&prompt)[2].starts_with("❯ Yes, and allow edits"));
        assert_eq!(answer(&mut prompt, KeyCode::Down), None);
        assert_eq!(answer(&mut prompt, KeyCode::Down), None);
        assert_eq!(answer(&mut prompt, KeyCode::Enter), Some(PromptAnswer::No));
    }

    #[test]
    fn outside_reads_offer_the_directory_for_the_session_and_outside_edits_do_not() {
        let mut read = Prompt::new(Seq(7), Kind::Outside { read: true }).showing("read /etc/hosts");
        let rows = labels(&read);
        assert_eq!(rows[0], "Read outside the workspace? read /etc/hosts");
        assert!(
            rows[2].contains("allow reads in this directory"),
            "{rows:?}"
        );
        assert_eq!(
            answer(&mut read, KeyCode::Char('a')),
            Some(PromptAnswer::ForSession)
        );
        let mut edit = Prompt::new(Seq(7), Kind::Outside { read: false });
        assert_eq!(labels(&edit).len(), 3);
        assert_eq!(answer(&mut edit, KeyCode::Char('a')), None);
    }

    #[test]
    fn dont_ask_again_saves_the_offered_rules_at_once_and_names_them_when_they_differ() {
        let mut prompt = command_prompt(
            &["oclank doctor", "echo 'exit=$?'"],
            "$ oclank doctor 2>&1; echo \"exit=$?\"",
        );
        assert_eq!(
            labels(&prompt),
            [
                "Run this command? $ oclank doctor 2>&1; echo \"exit=$?\"",
                "❯ Yes (y)",
                "  Yes, and don't ask again (a)",
                "    saves oclank doctor; echo 'exit=$?'",
                "  No (n)",
            ]
        );
        assert_eq!(
            command(&mut prompt, KeyCode::Char('a')),
            Some(Command::AnswerAlways {
                session: None,
                op: Seq(7),
                rules: "oclank doctor; echo 'exit=$?'".to_owned()
            })
        );
        let same = command_prompt(&["npm test"], "$ npm test");
        assert!(!labels(&same).iter().any(|row| row.contains("saves")));
        let mut plain = command_prompt(&[], "$ rm -rf build");
        assert_eq!(labels(&plain).len(), 3);
        assert_eq!(answer(&mut plain, KeyCode::Char('a')), None);
    }

    #[test]
    fn a_fetch_offers_dont_ask_again_for_its_host() {
        let host = Some("example.com".to_owned());
        let mut prompt =
            Prompt::new(Seq(7), Kind::Fetch { host }).showing("fetch https://example.com/a");
        assert_eq!(
            labels(&prompt),
            [
                "Fetch this page? fetch https://example.com/a",
                "❯ Yes (y)",
                "  Yes, and don't ask again (a)",
                "    saves example.com",
                "  No (n)",
            ]
        );
        assert_eq!(
            command(&mut prompt, KeyCode::Char('a')),
            Some(Command::AnswerAlways {
                session: None,
                op: Seq(7),
                rules: "example.com".to_owned(),
            })
        );
        let plain = Prompt::new(Seq(7), Kind::Fetch { host: None });
        assert_eq!(labels(&plain).len(), 3);
    }

    #[test]
    fn a_command_to_run_outside_the_sandbox_says_so() {
        let prompt = Prompt::new(
            Seq(7),
            Kind::Command {
                always: Vec::new(),
                outside_sandbox: true,
            },
        )
        .showing("$ git push");
        assert_eq!(labels(&prompt)[0], "Run outside the sandbox? $ git push");
    }

    #[test]
    fn the_same_request_is_the_same_call_and_display() {
        let first = command_prompt(&["make"], "$ make");
        assert!(first.same_request(&command_prompt(&["make"], "$ make")));
        assert!(!first.same_request(&command_prompt(&["make"], "$ make all")));
        assert!(!first.same_request(&Prompt::new(Seq(7), Kind::Edit).showing("$ make")));
        let long = format!("$ make {}", "x".repeat(IN_QUESTION));
        let long_first = command_prompt(&["make"], &long);
        assert!(
            !long_first.same_request(&command_prompt(&["make"], &long)),
            "a display that could have been cut settles nothing"
        );
    }
}
