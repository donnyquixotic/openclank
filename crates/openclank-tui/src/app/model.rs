//! `/model`'s list: the models a switch can name, the one in force marked,
//! each with its price, its context, whether the catalog recommends it and
//! whether new sessions start on it beside its name, as far as the width
//! allows. Enter switches this session alone; Tab also saves the model as
//! the default. The list leaves nothing behind when it closes.

use openclank_core::frontend::Command;
use openclank_core::provider::ModelRef;
use openclank_core::record::Money;

use super::{App, Open, Picking};
use crate::picker::Picker;
use crate::settings::Change;

/// Says what `/model`'s list shows beside a model.
pub(super) type Details = Box<dyn Fn(&ModelRef) -> Option<ModelDetails>>;

/// What `/model`'s list says of a model beside its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelDetails {
    /// Per million tokens, in then out; `None` for a model without a
    /// price, as one on this computer has none.
    pub prices: Option<(Money, Money)>,
    /// In tokens.
    pub context: u32,
    /// Whether it is the one the catalog recommends on its endpoint.
    pub recommended: bool,
}

/// What the list's columns hold, after its heading.
const COLUMNS: &str = "prices per million tokens, in/out";

impl App {
    /// What `/model` offers: the models it can switch to, then the model
    /// in force when it isn't one of them.
    pub(super) fn offered(&self) -> Vec<ModelRef> {
        let current = self.status.model().and_then(|model| model.parse().ok());
        let mut offered = self.models.clone();
        offered.extend(current.filter(|current| !self.models.contains(current)));
        offered
    }

    /// Opens `/model`'s list, the model in force marked and selected.
    pub(super) fn pick_model(&mut self) {
        self.note_added_endpoints();
        let offered = self.offered();
        let names: Vec<String> = offered
            .iter()
            .map(|model| self.redactor.redact(&model.to_string()).into_owned())
            .collect();
        let details = |model| self.model_details.as_ref()?(model);
        let default = self
            .personal
            .as_ref()
            .and_then(|personal| personal.read().ok()?.model);
        let columns = offered
            .iter()
            .map(|model| cells(details(model), default.as_ref() == Some(model)))
            .collect();
        let current = self.status.model().and_then(|current| {
            offered
                .iter()
                .position(|model| model.to_string() == current)
        });
        let picker = Picker::new("Switch the model", names, 0).map(|picker| {
            picker
                .with_columns(COLUMNS, columns)
                .filtered(Some("model"))
                .with_default_key()
        });
        self.picker = match current {
            Some(current) => picker.map(|picker| picker.with_current(current)),
            None => picker,
        }
        .map(|picker| Open::Picker(picker, Picking::Model));
        if self.picker.is_none() {
            self.transcript
                .notice(&["no model to switch to is configured"]);
        }
    }

    /// Picks the model selected in `/model`'s list, as Enter does, and
    /// saves it as the default for new sessions, saying so or why not.
    pub(super) fn pick_default(&mut self) -> Option<Command> {
        let Some(Open::Picker(picker, _)) = &self.picker else {
            return None;
        };
        let index = picker.selection()?;
        self.picker = None;
        let model = self.offered().into_iter().nth(index)?;
        let line = if self.models.contains(&model) {
            let saved = self
                .personal
                .as_ref()
                .map(|personal| personal.save(&Change::Model(model.clone())));
            match saved {
                Some(Ok(())) => format!("Default model for new sessions: {model}."),
                Some(Err(error)) => format!("Not saved: {error}"),
                None => "There's no configuration directory to keep a default in.".to_owned(),
            }
        } else {
            format!("{model} isn't in your configuration, so it can't be the default.")
        };
        self.transcript.notice(&[self.redactor.redact(&line)]);
        self.picked(Picking::Model, index)
    }

    /// Says which endpoints the configuration gained since the session
    /// started, and how to use them.
    fn note_added_endpoints(&mut self) {
        let added = self.added.as_ref().map(|added| added()).unwrap_or_default();
        let (it, names) = match added.as_slice() {
            [] => return,
            [one] => ("it", one.to_string()),
            more => (
                "them",
                more.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        };
        let line = format!(
            "Added {names}. Start a new session to use {it}; `openclank --continue` picks this conversation up there."
        );
        self.transcript.notice(&[self.redactor.redact(&line)]);
    }
}

/// The list's columns for a model with `details`: its prices, its context,
/// and whether it is recommended and the default for new sessions, each
/// blank where nothing says.
fn cells(details: Option<ModelDetails>, default: bool) -> Vec<String> {
    let prices = details.and_then(|details| details.prices);
    let prices = prices.map(|(input, output)| format!("{}/{}", input.shown(), output.shown()));
    let context = details.map(|details| context(details.context));
    let recommended = details.is_some_and(|details| details.recommended);
    let recommended = recommended.then(|| "recommended".to_owned());
    let default = default.then(|| "default".to_owned());
    [prices, context, recommended, default]
        .map(Option::unwrap_or_default)
        .into()
}

/// `tokens` of context as the list shows them: `32k`, `1M`, `1.05M`.
fn context(tokens: u32) -> String {
    if tokens < 1_000_000 {
        return format!("{}k", tokens / 1_000);
    }
    let millions = format!("{:.2}", f64::from(tokens) / 1_000_000.0);
    format!("{}M", millions.trim_end_matches('0').trim_end_matches('.'))
}

#[cfg(test)]
mod tests {
    #[test]
    fn context_is_shown_in_thousands_then_millions_without_trailing_zeros() {
        let shown = [32_768, 200_000, 1_000_000, 1_048_576, 1_500_000].map(super::context);
        assert_eq!(shown, ["32k", "200k", "1M", "1.05M", "1.5M"]);
    }
}
