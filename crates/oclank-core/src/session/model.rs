//! Switching the session model. The front-end names a model, the caller's
//! [`Models`] makes it usable, and the engine records the switch at once;
//! the running turn keeps the model it started with, and the next turn
//! starts on the new one.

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
    /// Binds the session model to `binding` from the next turn on, or tells
    /// the user why it cannot be. Naming the model already bound does
    /// nothing.
    pub(super) fn set_model(&mut self, binding: Binding) -> Result<(), SessionError> {
        if self.fold()?.model.as_ref() == Some(&binding) {
            return Ok(());
        }
        // A name past the identifier bounds is refused without being
        // quoted.
        let model = match ModelRef::try_from(&binding) {
            Ok(model) => model,
            Err(error) => return self.refuse(Refusal::Model, &error.to_string()),
        };
        let opened = match self.models.open(&model) {
            Ok(opened) => opened,
            Err(error) => return self.refuse(Refusal::Model, &error.to_string()),
        };
        let served = opened.provider.endpoint();
        if *served != model.endpoint {
            let wrong = SessionError::WrongEndpoint {
                served: served.clone(),
                bound: model.endpoint,
            };
            return self.refuse(Refusal::Model, &wrong.to_string());
        }
        let effort = binding.effort;
        self.append(RecordBody::Model(ModelSet { model: binding }))?;
        self.next = Some(Active {
            model,
            effort,
            provider: opened.provider,
            prices: opened.prices,
        });
        Ok(())
    }

    /// Moves to the model the last switch named, if one is waiting.
    pub(super) fn take_next_model(&mut self) {
        if let Some(next) = self.next.take() {
            self.active = next;
        }
    }
}
