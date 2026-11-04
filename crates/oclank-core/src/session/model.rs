//! Switching the session model. The front-end names a model, the caller's
//! [`Models`] makes it usable, and the engine records the new `bindings` at
//! once; the running turn keeps the model it started with, and the next turn
//! starts on the new one.

use std::sync::Arc;

use super::commands::Refusal;
use super::{Session, SessionError, recorded_len};
use crate::provider::{ModelRef, Prices, Provider};
use crate::record::{Binding, Bindings, ConfigSource, Effort, MAX_INLINE_BYTES, RecordBody};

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
    /// A local model's are zero.
    pub prices: Prices,
}

/// The model a turn runs on, with its adapter and what it costs.
pub(super) struct Active {
    pub(super) model: ModelRef,
    pub(super) effort: Option<Effort>,
    pub(super) provider: Arc<dyn Provider>,
    pub(super) prices: Prices,
}

impl Session {
    /// Binds the session model to `binding` from the next turn on, or tells
    /// the user why it cannot be. Naming the model already bound does
    /// nothing.
    pub(super) fn set_model(&mut self, binding: Binding) -> Result<(), SessionError> {
        let Some((_, current)) = self.fold()?.bindings else {
            return Ok(());
        };
        if current.session_model == binding {
            return Ok(());
        }
        // A binding is executable text, which the writer refuses outright
        // when it holds a credential; refused here, the session goes on.
        let names = [binding.endpoint.as_str(), binding.model.as_str()];
        if names
            .iter()
            .any(|name| self.redactor.finds_credential(name))
        {
            return self.refuse(
                Refusal::Model,
                "the model's name holds a key or a credential's shape",
            );
        }
        // A name past the identifier bounds is refused without being
        // quoted.
        let model = match ModelRef::try_from(&binding) {
            Ok(model) => model,
            Err(error) => return self.refuse(Refusal::Model, &error.to_string()),
        };
        let switched = Bindings {
            session_model: binding,
            source: ConfigSource::Command,
            ..current
        };
        // The other roles and the style are copied as the session started
        // with them, and a `bindings` record cannot spill, so the whole of it
        // is checked against the inline bound before anything is opened.
        if recorded_len(&switched) > MAX_INLINE_BYTES {
            return self.refuse(Refusal::Model, "the bindings would be too long to record");
        }
        let opened = match self.models.open(&model) {
            Ok(opened) => opened,
            Err(error) => return self.refuse(Refusal::Model, &error.to_string()),
        };
        let served = opened.provider.endpoint();
        if *served != model.endpoint {
            let wrong = SessionError::WrongEndpoint {
                served: served.to_string(),
                bound: model.endpoint.to_string(),
            };
            return self.refuse(Refusal::Model, &wrong.to_string());
        }
        let effort = switched.session_model.effort;
        self.bindings = self.append(RecordBody::Bindings(switched))?;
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
