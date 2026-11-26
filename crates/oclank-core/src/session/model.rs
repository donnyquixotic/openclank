//! Which model a turn runs on: the session's, which `/model` switches, or a
//! role's. The front-end names a model, the caller's [`Models`]
//! makes it usable, and the engine records the switch at once; the running
//! turn keeps the model it started with, and the next turn starts on the
//! new one. While a plan is being made, turns run on the planner when one
//! is set, and an agent without a model of its own runs on the reviewer or
//! agents role.

use std::sync::Arc;

use super::commands::Refusal;
use super::{Session, SessionError};
use crate::provider::{ModelRef, Prices, Provider};
use crate::record::{Binding, Effort, ModelSet, RecordBody};

/// Makes a model usable: the binary opens one from its catalog and
/// configuration, and a test from its doubles.
pub trait Models: Send + Sync {
    /// The adapter and prices for `model`.
    ///
    /// # Errors
    ///
    /// Returns [`ModelUnavailable`] when `model` cannot be used.
    fn open(&self, model: &ModelRef) -> Result<Opened, ModelUnavailable>;
}

/// Why a model cannot be used, in words the user is shown; the session
/// records it redacted.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ModelUnavailable(pub String);

/// A model made usable.
pub struct Opened {
    /// Serves the model's endpoint.
    pub provider: Arc<dyn Provider>,
    /// `None` when the model has no price.
    pub prices: Option<Prices>,
}

/// The models the configuration names for work beside the session's own,
/// by `/model`'s names; each is optional.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Roles {
    /// For `/plan`, until the plan is accepted or the mode changes.
    pub planner: Option<ModelRef>,
    /// For the `reviewer` agent without a model of its own.
    pub reviewer: Option<ModelRef>,
    /// For any agent without a model of its own.
    pub agents: Option<ModelRef>,
    /// For a goal's judge; the session's model when unset.
    pub judge: Option<ModelRef>,
}

/// The roles' models made usable; a role that could not be opened is
/// left out, so its work runs on the next model in line.
#[derive(Clone, Default)]
pub(super) struct RoleModels {
    pub(super) planner: Option<Active>,
    pub(super) reviewer: Option<Active>,
    pub(super) agents: Option<Active>,
    pub(super) judge: Option<Active>,
}

/// The model a turn runs on, with its adapter and what it costs.
#[derive(Clone)]
pub(super) struct Active {
    pub(super) model: ModelRef,
    pub(super) effort: Option<Effort>,
    pub(super) provider: Arc<dyn Provider>,
    pub(super) prices: Option<Prices>,
}

impl Active {
    /// The model as records name it.
    pub(super) fn binding(&self) -> Binding {
        Binding {
            endpoint: self.model.endpoint.to_string(),
            model: self.model.model.to_string(),
            effort: self.effort,
        }
    }
}

impl Session {
    /// `model` made usable, or why it can't be.
    pub(super) fn open_model(&self, model: &ModelRef) -> Result<Active, String> {
        let opened = self.models.open(model).map_err(|error| error.to_string())?;
        let served = opened.provider.endpoint();
        if *served != model.endpoint {
            return Err(SessionError::WrongEndpoint {
                served: served.clone(),
                bound: model.endpoint.clone(),
            }
            .to_string());
        }
        Ok(Active {
            model: model.clone(),
            effort: None,
            provider: opened.provider,
            prices: opened.prices,
        })
    }

    /// Opens the models `roles` names, saying of each that can't be used
    /// which role it is and that its work runs on the next model in line.
    pub(super) fn open_roles(&mut self, roles: &Roles) -> Result<(), SessionError> {
        self.roles = RoleModels {
            planner: self.open_role("planner", roles.planner.as_ref())?,
            reviewer: self.open_role("reviewer", roles.reviewer.as_ref())?,
            agents: self.open_role("agents", roles.agents.as_ref())?,
            judge: self.open_role("judge", roles.judge.as_ref())?,
        };
        Ok(())
    }

    fn open_role(
        &mut self,
        role: &str,
        model: Option<&ModelRef>,
    ) -> Result<Option<Active>, SessionError> {
        let Some(model) = model else {
            return Ok(None);
        };
        match self.open_model(model) {
            Ok(active) => Ok(Some(active)),
            Err(why) => {
                let text = format!(
                    "roles.{role} names {model}, which can't be used ({why}); its work runs on the next model in line."
                );
                self.refuse(Refusal::Model, &text)?;
                Ok(None)
            }
        }
    }

    /// Binds the session model to `binding` from the next turn on, or tells
    /// the user why it cannot be; a binding that names no effort keeps the
    /// session's, or the one a switch is waiting to bind. Naming the model
    /// already bound does nothing.
    pub(super) fn set_model(&mut self, mut binding: Binding) -> Result<(), SessionError> {
        let waiting = self.next.as_ref().unwrap_or(&self.implementer);
        binding.effort = binding.effort.or(waiting.effort);
        self.bind(binding)
    }

    /// Sets the effort of the session model, or of the one a switch is
    /// waiting to bind, from the next turn on; `None` for its own default.
    pub(super) fn set_effort(&mut self, effort: Option<Effort>) -> Result<(), SessionError> {
        let model = self.next.as_ref().unwrap_or(&self.implementer);
        self.bind(Binding {
            effort,
            ..model.binding()
        })
    }

    /// Binds the session model to `binding`, effort and all, from the next
    /// turn on; naming the binding in force does nothing.
    fn bind(&mut self, binding: Binding) -> Result<(), SessionError> {
        if self.fold()?.model.as_ref() == Some(&binding) {
            return Ok(());
        }
        // A name past the identifier bounds is refused without being
        // quoted.
        let model = match ModelRef::try_from(&binding) {
            Ok(model) => model,
            Err(error) => return self.refuse(Refusal::Model, &error.to_string()),
        };
        let mut active = match self.open_model(&model) {
            Ok(active) => active,
            Err(why) => return self.refuse(Refusal::Model, &why),
        };
        active.effort = binding.effort;
        self.append(RecordBody::Model(ModelSet { model: binding }))?;
        if self.planned_from.is_some()
            && let Some(planner) = &self.roles.planner
        {
            let note = format!(
                "Planning continues on {}; {} takes over when you accept.",
                planner.model, active.model
            );
            self.refuse(Refusal::Model, &note)?;
        }
        self.next = Some(active);
        Ok(())
    }

    /// Moves to the model the last switch named, if one is waiting, and
    /// runs the turn starting on it, or on the planner while a plan is
    /// being made.
    pub(super) fn take_next_model(&mut self) {
        if let Some(next) = self.next.take() {
            self.implementer = next;
        }
        self.active = match (&self.planned_from, &self.roles.planner) {
            (Some(_), Some(planner)) => planner.clone(),
            _ => self.implementer.clone(),
        };
    }
}
