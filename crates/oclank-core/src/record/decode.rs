//! Enforces the string and object boundaries of recorded read evidence.

use serde::de::{IntoDeserializer, MapAccess, Visitor, value::MapAccessDeserializer};
use serde::{Deserialize, Deserializer};
use std::fmt;
use std::marker::PhantomData;

use crate::provider::{Disposition, RejectReason};

/// Refuses positional spellings without losing duplicate or unknown fields.
pub(super) fn object<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    deserializer.deserialize_map(Object(PhantomData))
}

struct Object<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> Visitor<'de> for Object<T> {
    type Value = T;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a record object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
        T::deserialize(MapAccessDeserializer::new(map))
    }
}

/// Refuses unit maps for fields whose wire type is a string.
pub(super) fn string<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let value = String::deserialize(deserializer)?;
    T::deserialize(value.into_deserializer())
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum DispositionFields {
    String(String),
    Rejected { not_executable: String },
}

/// Keeps executable strings distinct from the rejected-call object form.
pub(super) fn disposition<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Disposition, D::Error> {
    match DispositionFields::deserialize(deserializer)? {
        DispositionFields::String(value) => Disposition::deserialize(value.into_deserializer()),
        DispositionFields::Rejected { not_executable } => {
            RejectReason::deserialize(not_executable.into_deserializer())
                .map(Disposition::NotExecutable)
        }
    }
}
