//! Which model a turn runs on: the session's, which `/model` switches, or a
//! role's. The front-end names a model, the caller's [`Models`]
//! makes it usable, and the engine records the switch at once; the running
//! turn keeps the model it started with, and the next turn starts on the
//! new one. While a plan is being made, turns run on the planner when one
//! is set, and an agent without a model of its own runs on the reviewer or
//! agents role. When the endpoint keeps limiting a request on the session's
//! model, the rest of that turn runs on the fallback model; when it refuses
//! one or can't be reached, the session moves there at once.

use std::sync::Arc;

use super::commands::Ending;
use super::step::Moves;
use super::{Session, SessionError};
use crate::frontend::ModelRole;
use crate::provider::{ModelRef, Prices, Provider};
use crate::record::{Binding, Effort, ModelSet, RecordBody, Refusal};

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
    /// For a goal's judge; when unset, the model the judged turn ended on.
    pub judge: Option<ModelRef>,
    /// Takes over when a request failed before anything of a reply was
    /// accepted: for the rest of the turn when the endpoint kept limiting
    /// it, and as the session's model when the endpoint refused it, asked
    /// for too long a wait or could not be reached.
    pub fallback: Option<ModelRef>,
}

/// The roles' models made usable; a role that could not be opened is
/// left out, so its work runs on the next model in line.
#[derive(Clone, Default)]
pub(super) struct RoleModels {
    pub(super) planner: Option<Active>,
    pub(super) reviewer: Option<Active>,
    pub(super) agents: Option<Active>,
    pub(super) judge: Option<Active>,
    pub(super) fallback: Option<Active>,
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

/// The configuration's name for `role`'s model.
const fn setting(role: ModelRole) -> &'static str {
    match role {
        ModelRole::Planner => "roles.planner",
        ModelRole::Reviewer => "roles.reviewer",
        ModelRole::Agents => "roles.agents",
        ModelRole::Judge => "roles.judge",
        ModelRole::Fallback => "fallback_model",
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
    /// which setting names it and what is done instead.
    pub(super) fn open_roles(&mut self, roles: &Roles) -> Result<(), SessionError> {
        const NEXT_IN_LINE: &str = "its work runs on the next model in line";
        for (role, model, instead) in [
            (ModelRole::Planner, &roles.planner, NEXT_IN_LINE),
            (ModelRole::Reviewer, &roles.reviewer, NEXT_IN_LINE),
            (ModelRole::Agents, &roles.agents, NEXT_IN_LINE),
            (ModelRole::Judge, &roles.judge, NEXT_IN_LINE),
            (ModelRole::Fallback, &roles.fallback, "there is no fallback"),
        ] {
            self.open_role(role, model.as_ref(), instead)?;
        }
        Ok(())
    }

    /// Opens `model` for `role`, or clears the role for `None`. A model
    /// that can't be used leaves the role as it was, saying which setting
    /// names it and what is done `instead`.
    pub(super) fn open_role(
        &mut self,
        role: ModelRole,
        model: Option<&ModelRef>,
        instead: &str,
    ) -> Result<(), SessionError> {
        let opened = match model {
            None => None,
            Some(model) => match self.open_model(model) {
                Ok(active) => Some(active),
                Err(why) => {
                    let setting = setting(role);
                    let text =
                        format!("{setting} names {model}, which can't be used ({why}); {instead}.");
                    return self.refuse(Refusal::Model, &text);
                }
            },
        };
        let roles = &mut self.roles;
        *match role {
            ModelRole::Planner => &mut roles.planner,
            ModelRole::Reviewer => &mut roles.reviewer,
            ModelRole::Agents => &mut roles.agents,
            ModelRole::Judge => &mut roles.judge,
            ModelRole::Fallback => &mut roles.fallback,
        } = opened;
        Ok(())
    }

    /// Moves the rest of the running turn to the fallback model, and the
    /// session too when `moves` says, and says so; returns whether it did.
    /// It needs a fallback that is open and isn't the model that failed, a
    /// turn on the session's own model, and room under the run's spending
    /// limit. A model you switched to while the turn ran still takes over at
    /// the next one.
    pub(super) fn fall_back(&mut self, moves: Moves) -> Result<bool, SessionError> {
        let Some(fallback) = self.roles.fallback.as_ref().filter(|fallback| {
            self.active.model == self.implementer.model && fallback.model != self.active.model
        }) else {
            return Ok(false);
        };
        if self.limit_reached() {
            return Ok(false);
        }
        if moves == Moves::Turn {
            let active = Active {
                effort: self.active.effort,
                ..fallback.clone()
            };
            let text = format!(
                "Retrying on {}, your fallback model, for this turn.",
                active.model
            );
            self.refuse(Refusal::Fallback, &text)?;
            self.active = active;
            return Ok(true);
        }
        let waiting = self.next.as_ref().unwrap_or(&self.implementer);
        let switched = waiting.model != self.implementer.model;
        let active = Active {
            effort: waiting.effort,
            ..fallback.clone()
        };
        let stays = !switched || waiting.model == active.model;
        // `/model` switches your session, never an agent's, and `exec` has
        // no such command.
        let back = if stays && self.parent.is_none() && self.ending == Ending::Interactive {
            "; /model switches back"
        } else {
            ""
        };
        let text = format!("Switched to {}, your fallback model{back}.", active.model);
        self.refuse(Refusal::Fallback, &text)?;
        if !switched {
            self.append(RecordBody::Model(ModelSet {
                model: active.binding(),
            }))?;
            self.next = None;
            self.implementer = active.clone();
        }
        self.active = active;
        Ok(true)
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
        if self.planning.is_on()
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
        self.active = match (self.planning.is_on(), &self.roles.planner) {
            (true, Some(planner)) => planner.clone(),
            _ => self.implementer.clone(),
        };
    }
}
