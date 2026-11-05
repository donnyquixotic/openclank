//! Direct syntax conversion preserves ordinary tables without Serde's private datetime marker.

use super::{SourceEnvelopeProblem, SourceKind, Table, Value, allowed};
use crate::permissions::{SourceNestingError, check_source_nesting};
use toml::de::{DeTable, DeValue};

pub(super) fn fields(
    text: &str,
    kind: SourceKind,
) -> Result<(Table, Vec<String>), SourceEnvelopeProblem> {
    let parsed = parse_after_nesting(text, || {
        DeTable::parse(text).map_err(|error| SourceEnvelopeProblem::Syntax {
            offset: error.span().map(|span| span.start),
        })
    })?
    .into_inner();
    if matches!(kind, SourceKind::Global | SourceKind::Repository)
        && parsed
            .keys()
            .any(|key| matches!(key.get_ref().as_ref(), "git" | "user_shell"))
    {
        return Err(SourceEnvelopeProblem::UnsupportedSetting);
    }
    if kind != SourceKind::Project
        && parsed
            .keys()
            .any(|key| !allowed(kind, key.get_ref().as_ref()))
    {
        return Err(SourceEnvelopeProblem::UnknownField);
    }
    let mut fields = Table::new();
    let mut ignored = Vec::new();
    for (key, value) in parsed {
        let key = key.into_inner().into_owned();
        if allowed(kind, &key) {
            let offset = value.span().start;
            fields.insert(key, owned_value(value.into_inner(), offset)?);
        } else {
            ignored.push(key);
        }
    }
    Ok((fields, ignored))
}

pub(super) fn parse_after_nesting<T>(
    text: &str,
    parse: impl FnOnce() -> Result<T, SourceEnvelopeProblem>,
) -> Result<T, SourceEnvelopeProblem> {
    check_source_nesting(text).map_err(|error| match error {
        SourceNestingError::TooLarge => SourceEnvelopeProblem::TooLarge,
        SourceNestingError::Syntax { offset } => SourceEnvelopeProblem::Syntax { offset },
    })?;
    parse()
}

fn owned_table(parsed: DeTable<'_>) -> Result<Table, SourceEnvelopeProblem> {
    parsed
        .into_iter()
        .map(|(key, value)| {
            let offset = value.span().start;
            Ok((
                key.into_inner().into_owned(),
                owned_value(value.into_inner(), offset)?,
            ))
        })
        .collect()
}

fn owned_value(value: DeValue<'_>, offset: usize) -> Result<Value, SourceEnvelopeProblem> {
    let invalid = || SourceEnvelopeProblem::Syntax {
        offset: Some(offset),
    };
    match value {
        DeValue::String(value) => Ok(Value::String(value.into_owned())),
        DeValue::Integer(value) => i64::from_str_radix(value.as_str(), value.radix())
            .map(Value::Integer)
            .map_err(|_| invalid()),
        DeValue::Float(value) => {
            let number = value.as_str().parse::<f64>().map_err(|_| invalid())?;
            if number.is_infinite() && !value.as_str().contains("inf") {
                return Err(invalid());
            }
            Ok(Value::Float(number))
        }
        DeValue::Boolean(value) => Ok(Value::Boolean(value)),
        DeValue::Datetime(value) => Ok(Value::Datetime(value)),
        DeValue::Array(values) => values
            .into_iter()
            .map(|value| {
                let offset = value.span().start;
                owned_value(value.into_inner(), offset)
            })
            .collect::<Result<_, _>>()
            .map(Value::Array),
        DeValue::Table(value) => owned_table(value).map(Value::Table),
    }
}
