//! Recovery registers the current endpoint's credentials without admitting a provider or model.

use std::ffi::OsString;
use std::path::Path;

use oclank_core::redact::Redactor;

use crate::config;
use crate::connect::{self, ConnectError};
use crate::keys::{KeyStore, Keychain};
use crate::launch::LaunchError;

/// Keeps record-only recovery available without provider configuration or model admission.
///
/// # Errors
///
/// Returns selection, configuration or selected-key errors, withholding rejected spellings first.
pub(super) fn load(
    dir: Option<&Path>,
    variable: &dyn Fn(&str) -> Option<OsString>,
    keychain: &dyn Keychain,
    redactor: &mut Redactor,
) -> Result<(), LaunchError> {
    let chosen = config::model_variable_with(variable("OCLANK_MODEL"))?;
    if chosen.as_ref().is_some_and(connect::is_echo) {
        return Ok(());
    }
    let Some(dir) = dir else {
        return Ok(());
    };
    let Some(config) = config::load(dir, chosen)? else {
        return Ok(());
    };
    let Some(model) = config.model.as_ref() else {
        return Ok(());
    };
    if connect::is_echo(model) {
        return Ok(());
    }
    let endpoint = config
        .endpoints
        .get(&model.endpoint)
        .ok_or_else(|| ConnectError::NotConfigured(model.endpoint.to_string()))?;
    let keys = KeyStore::new(keychain, dir, variable);
    let key = endpoint
        .key
        .as_ref()
        .map(|source| keys.read(&model.endpoint, source))
        .transpose();
    connect::register_key(key, redactor)?;
    Ok(())
}

#[cfg(test)]
mod tests;
