//! Switching the session model. The front-end names a model, the caller's
//! [`Models`] makes it usable, and the engine records the new `bindings` at
//! once; the running turn keeps the model it started with, and the next turn
//! starts on the new one.

use std::sync::Arc;

use super::{Session, SessionError, recorded_len};
use crate::provider::{EndpointId, ModelId, ModelRef, Prices, Provider};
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

/// The model `binding` names.
pub(super) fn model_ref(binding: &Binding) -> ModelRef {
    ModelRef {
        endpoint: EndpointId(binding.endpoint.clone()),
        model: ModelId(binding.model.clone()),
    }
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
                "model",
                "the model's name holds a key or a credential's shape",
            );
        }
        let switched = Bindings {
            session_model: binding,
            source: ConfigSource::Command,
            ..current
        };
        // A `bindings` record cannot spill; a switch past the inline bound
        // is refused before the name reaches anything that would quote it.
        if recorded_len(&switched) > MAX_INLINE_BYTES {
            return self.refuse("model", "the model's name is too long to record");
        }
        let model = model_ref(&switched.session_model);
        let opened = match self.models.open(&model) {
            Ok(opened) => opened,
            Err(error) => return self.refuse("model", &error.to_string()),
        };
        let served = opened.provider.endpoint();
        if *served != model.endpoint {
            let wrong = SessionError::WrongEndpoint {
                served: served.0.clone(),
                bound: model.endpoint.0,
            };
            return self.refuse("model", &wrong.to_string());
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
