//! The approval menu the keys answer while a prompt is open: yes, no, and
//! what else the prompt offers, "yes for this session" for edits and reads
//! outside the workspace, or "don't ask again" for a command, a fetch or a
//! server's tool, which saves at once the rules the engine offered. The
//! request is shown above the question, once.

use crate::mark;
use crate::row::Row;
use crate::screen;
use openclank_core::frontend::{Command, PromptAnswer};
use openclank_core::record::{Op, SessionId};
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

impl Kind {
    /// What "don't ask again" adds when the question is whether to leave
    /// the sandbox: in auto, an allow rule lets its command out unasked.
    const fn outside_too(&self) -> &'static str {
        if let Self::Command {
            outside_sandbox: true,
            ..
        } = self
        {
            ", outside the sandbox too"
        } else {
            ""
        }
    }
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
    /// What the call will do, as the approval shows it above the question.
    display: String,
    /// Why it asks, shown with the question; empty when nothing says why.
    reason: String,
    /// The engine's digest of the call, equal for the same call.
    call: u64,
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
                let rules: Vec<String> = always.iter().map(|rule| format!("`{rule}`")).collect();
                Some((
                    Choice::Always,
                    format!("{ALWAYS} for {}{}", rules.join(", "), kind.outside_too()),
                ))
            }
            Kind::Fetch { host: Some(host) } => {
                Some((Choice::Always, format!("{ALWAYS} for {host}")))
            }
            Kind::Tool { rule: Some(rule) } => Some((
                Choice::Always,
                format!("{ALWAYS} for this server's tools (`{rule}`)"),
            )),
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
            reason: String::new(),
            call: 0,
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
    /// question; "don't ask again" names what it saves only when that isn't
    /// the display itself.
    pub(crate) fn showing(mut self, display: &str) -> Self {
        let command = display.strip_prefix("$ ").unwrap_or(display);
        if self.saved().as_deref() == Some(command) {
            for (choice, _, label) in &mut self.choices {
                if *choice == Choice::Always {
                    *label = format!("{ALWAYS}{}", self.kind.outside_too());
                }
            }
        }
        Self {
            display: display.to_owned(),
            ..self
        }
    }

    /// The prompt saying `reason`, why it asks, above its question.
    pub(crate) fn because(self, reason: &str) -> Self {
        Self {
            reason: reason.to_owned(),
            ..self
        }
    }

    /// What the call will do, as the approval shows it.
    pub(crate) fn display(&self) -> &str {
        &self.display
    }

    /// The delegated agent that asks, with its session and name; `None`
    /// for the session's own prompt.
    pub(crate) fn asker(&self) -> Option<(SessionId, &str)> {
        self.agent
            .as_ref()
            .map(|(session, name)| (*session, name.as_str()))
    }

    /// The session of the agent that asks; `None` for the session's own.
    pub(crate) fn agent_session(&self) -> Option<SessionId> {
        self.asker().map(|(session, _)| session)
    }

    /// The prompt for the call the engine's digest `call` names.
    pub(crate) fn for_call(self, call: u64) -> Self {
        Self { call, ..self }
    }

    /// Whether this asks for the same call as `other`, offering the same
    /// answers, whoever asks.
    pub(crate) fn asks_as(&self, other: &Self) -> bool {
        self.call == other.call && self.kind == other.kind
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

    /// The line that says what "don't ask again" saved; `None` when it
    /// isn't offered.
    pub(crate) fn added(&self) -> Option<String> {
        let (what, saved) = match &self.kind {
            Kind::Command { always, .. } => match always.as_slice() {
                [] => return None,
                [rule] => ("allow rule", rule.clone()),
                rules => ("allow rules", rules.join(", ")),
            },
            Kind::Fetch { host } => ("allowed site", host.clone()?),
            Kind::Tool { rule } => ("allow rule", rule.clone()?),
            Kind::Edit | Kind::Outside { .. } => return None,
        };
        Some(format!("Added {what}: {saved}{}", self.kind.outside_too()))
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

    /// After a blank row, why it asks, then the question, naming who asks,
    /// cut to `width` cells, then the answers with the selected one marked.
    pub(crate) fn rows(&self, width: u16) -> Vec<Row> {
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
        let question = match &self.agent {
            Some((_, name)) => format!("{name} wants to {wants}"),
            None => heading.to_owned(),
        };
        let mut rows = vec![Row::default()];
        // At most two rows' worth, so the question always fits a screen.
        if !self.reason.is_empty() {
            rows.push(Row::plain(&screen::cut(
                &self.reason,
                width.saturating_mul(2),
            )));
        }
        rows.push(Row::plain(&screen::cut(&question, width)));
        if let Some((_, name)) = &self.agent {
            rows.push(Row::plain(&format!("o opens {name}'s thread")));
        }
        for (index, (_, key, text)) in self.choices.iter().enumerate() {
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
        }
        rows
    }
}

/// The second choice of a prompt that saves what it allows.
const ALWAYS: &str = "Yes, and don't ask again";

#[cfg(test)]
mod tests {
    use openclank_core::record::Seq;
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
        prompt.rows(80).iter().map(Row::text).collect()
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
    fn the_question_names_who_asks_cut_to_the_width_without_the_request() {
        let prompt = command_prompt(&[], "$ make");
        assert_eq!(labels(&prompt)[1], "Run this command?");
        let agent = command_prompt(&[], "$ make").asked_by(SessionId::generate(), "字".repeat(30));
        let question = agent.rows(40)[1].text();
        assert!(question.ends_with('…'), "{question}");
        assert_eq!(screen::fitting_prefix(&question, 40), question);
        assert!(!question.contains("make"), "{question}");
    }

    #[test]
    fn the_question_follows_a_blank_row_and_why_it_asks() {
        let why =
            "`cargo clippy` needs approval; the rest of the command would run without asking.";
        let prompt = command_prompt(&[], "$ cargo test && cargo clippy").because(why);
        assert_eq!(labels(&prompt)[..3], ["", why, "Run this command?"]);
        assert_eq!(prompt.display(), "$ cargo test && cargo clippy");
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
        assert!(labels(&prompt)[3].starts_with("❯ Yes, and allow edits"));
        assert_eq!(answer(&mut prompt, KeyCode::Down), None);
        assert_eq!(answer(&mut prompt, KeyCode::Down), None);
        assert_eq!(answer(&mut prompt, KeyCode::Enter), Some(PromptAnswer::No));
    }

    #[test]
    fn outside_reads_offer_the_directory_for_the_session_and_outside_edits_do_not() {
        let mut read = Prompt::new(Seq(7), Kind::Outside { read: true }).showing("read /etc/hosts");
        let rows = labels(&read);
        assert_eq!(rows[1], "Read outside the workspace?");
        assert!(
            rows[3].contains("allow reads in this directory"),
            "{rows:?}"
        );
        assert_eq!(
            answer(&mut read, KeyCode::Char('a')),
            Some(PromptAnswer::ForSession)
        );
        let mut edit = Prompt::new(Seq(7), Kind::Outside { read: false });
        assert_eq!(labels(&edit).len(), 4);
        assert_eq!(answer(&mut edit, KeyCode::Char('a')), None);
    }

    #[test]
    fn dont_ask_again_saves_the_offered_rules_at_once_and_names_them_when_they_differ() {
        let mut prompt = command_prompt(
            &["openclank doctor", "echo 'exit=$?'"],
            "$ openclank doctor 2>&1; echo \"exit=$?\"",
        );
        assert_eq!(
            labels(&prompt),
            [
                "",
                "Run this command?",
                "❯ Yes (y)",
                "  Yes, and don't ask again for `openclank doctor`, `echo 'exit=$?'` (a)",
                "  No (n)",
            ]
        );
        assert_eq!(
            command(&mut prompt, KeyCode::Char('a')),
            Some(Command::AnswerAlways {
                session: None,
                op: Seq(7),
                rules: "openclank doctor; echo 'exit=$?'".to_owned()
            })
        );
        let same = command_prompt(&["npm test"], "$ npm test");
        assert_eq!(labels(&same)[3], "  Yes, and don't ask again (a)");
        let mut plain = command_prompt(&[], "$ rm -rf build");
        assert_eq!(labels(&plain).len(), 4);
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
                "",
                "Fetch this page?",
                "❯ Yes (y)",
                "  Yes, and don't ask again for example.com (a)",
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
        assert_eq!(prompt.added().unwrap(), "Added allowed site: example.com");
        let plain = Prompt::new(Seq(7), Kind::Fetch { host: None });
        assert_eq!(labels(&plain).len(), 4);
    }

    #[test]
    fn dont_ask_again_says_it_reaches_outside_the_sandbox_only_when_the_question_does() {
        let leaving = |always: &[&str], display: &str| {
            Prompt::new(
                Seq(7),
                Kind::Command {
                    always: always.iter().map(|&rule| rule.to_owned()).collect(),
                    outside_sandbox: true,
                },
            )
            .showing(display)
        };
        let why = "`curl -s x` needs approval; the rest of the command would run without asking.";
        let mut prompt = leaving(&["curl -s"], "$ git push origin main; curl -s x").because(why);
        assert_eq!(
            labels(&prompt),
            [
                "",
                why,
                "Run outside the sandbox?",
                "❯ Yes (y)",
                "  Yes, and don't ask again for `curl -s`, outside the sandbox too (a)",
                "  No (n)",
            ]
        );
        assert_eq!(
            command(&mut prompt, KeyCode::Char('a')),
            Some(Command::AnswerAlways {
                session: None,
                op: Seq(7),
                rules: "curl -s".to_owned()
            })
        );
        assert_eq!(
            prompt.added().unwrap(),
            "Added allow rule: curl -s, outside the sandbox too"
        );
        assert_eq!(
            labels(&leaving(&["npm test"], "$ npm test"))[3],
            "  Yes, and don't ask again, outside the sandbox too (a)"
        );
        let inside = command_prompt(&["curl -s"], "$ curl -s x");
        assert_eq!(
            labels(&inside)[3],
            "  Yes, and don't ask again for `curl -s` (a)"
        );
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
        assert_eq!(labels(&prompt)[1], "Run outside the sandbox?");
        let agent = prompt.asked_by(SessionId::generate(), "explorer".to_owned());
        assert_eq!(
            labels(&agent)[1],
            "explorer wants to run this outside the sandbox"
        );
    }
}
