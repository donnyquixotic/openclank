//! Origin objects have one exact shape; an engine link never supplies a model or user identity.

use std::fmt;

use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};
use serde::{Deserialize, Deserializer};

use super::{EngineOrigin, Origin};
use crate::record::{Op, Seq};

struct OriginVisitor;

impl<'de> Visitor<'de> for OriginVisitor {
    type Value = Origin;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("user, a model origin, or an engine parent object")
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Origin, E> {
        match value {
            "user" => Ok(Origin::User),
            _ => Err(E::custom("invalid tool origin")),
        }
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Origin, A::Error> {
        let mut output = None;
        let mut index = None;
        let mut engine = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "output" if output.is_none() => output = Some(map.next_value::<Seq>()?),
                "index" if index.is_none() => index = Some(map.next_value::<u32>()?),
                "engine" if engine.is_none() => engine = Some(map.next_value::<EngineOrigin>()?),
                _ => return Err(serde::de::Error::custom("ambiguous tool origin")),
            }
        }
        match (output, index, engine) {
            (Some(output), Some(index), None) => Ok(Origin::Model { output, index }),
            (None, None, Some(engine)) => Ok(Origin::Engine(engine)),
            _ => Err(serde::de::Error::custom("invalid tool origin fields")),
        }
    }
}

impl<'de> Deserialize<'de> for Origin {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(OriginVisitor)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ParentFields {
    parent: Op,
}

struct ParentVisitor;

impl<'de> Visitor<'de> for ParentVisitor {
    type Value = EngineOrigin;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a positive same-session parent operation object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<EngineOrigin, A::Error> {
        let ParentFields { parent } = ParentFields::deserialize(MapAccessDeserializer::new(map))?;
        if parent.0 == 0 {
            return Err(serde::de::Error::custom("invalid engine parent operation"));
        }
        Ok(EngineOrigin { parent })
    }
}

impl<'de> Deserialize<'de> for EngineOrigin {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(ParentVisitor)
    }
}
