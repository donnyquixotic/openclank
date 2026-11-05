//! Field checks operate on owned structural data without exposing rejected text.

use super::{Field, JsonObject, Problem, RuleSchemaError, Value, json};

pub(super) fn unknown(
    fields: &JsonObject,
    allowed: &[&str],
    parent: Option<Field>,
) -> Result<(), RuleSchemaError> {
    if fields.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(RuleSchemaError::new(parent, Problem::UnknownField));
    }
    Ok(())
}

pub(super) fn member<'a>(
    fields: &'a JsonObject,
    key: &str,
    field: Field,
) -> Result<&'a Value, RuleSchemaError> {
    fields
        .get(key)
        .ok_or_else(|| RuleSchemaError::new(Some(field), Problem::MissingField))
}

pub(super) fn text(
    value: &Value,
    field: Field,
    min: usize,
    max: usize,
) -> Result<&str, RuleSchemaError> {
    let value = value
        .as_str()
        .ok_or_else(|| RuleSchemaError::new(Some(field), Problem::Type))?;
    if value.len() < min || value.len() > max || value.chars().any(char::is_control) {
        return Err(RuleSchemaError::new(Some(field), Problem::Text));
    }
    Ok(value)
}

pub(super) fn object<'a>(
    fields: &'a mut JsonObject,
    key: &str,
    field: Field,
) -> Result<&'a mut JsonObject, RuleSchemaError> {
    fields
        .entry(key)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| RuleSchemaError::new(Some(field), Problem::Type))
}

pub(super) fn list(
    fields: &mut JsonObject,
    key: &str,
    field: Field,
) -> Result<(), RuleSchemaError> {
    let value = fields.entry(key).or_insert_with(|| json!([]));
    let values = value
        .as_array()
        .ok_or_else(|| RuleSchemaError::new(Some(field), Problem::Type))?;
    if field == Field::AnyArg && values.is_empty() {
        return Err(RuleSchemaError::new(Some(field), Problem::Range));
    }
    for (index, value) in values.iter().enumerate() {
        text(value, field, usize::from(field != Field::AnyArg), 4096)
            .map_err(|error| error.at(index))?;
    }
    Ok(())
}

pub(super) fn integer(
    fields: &mut JsonObject,
    key: &str,
    field: Field,
    default: u32,
    min: u32,
) -> Result<(), RuleSchemaError> {
    let value = fields.entry(key).or_insert_with(|| json!(default));
    if !value.is_i64() && !value.is_u64() {
        return Err(RuleSchemaError::new(Some(field), Problem::Type));
    }
    if !value
        .as_u64()
        .is_some_and(|number| number >= u64::from(min) && u32::try_from(number).is_ok())
    {
        return Err(RuleSchemaError::new(Some(field), Problem::Range));
    }
    Ok(())
}

pub(super) fn boolean(
    fields: &mut JsonObject,
    key: &str,
    field: Field,
) -> Result<bool, RuleSchemaError> {
    fields
        .entry(key)
        .or_insert(Value::Bool(false))
        .as_bool()
        .ok_or_else(|| RuleSchemaError::new(Some(field), Problem::Type))
}
