//! Reject positional arrays for records. Serde's default struct decode
//! also accepts values by position, including inside other records.
use anyhow::Result;
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor, value::MapAccessDeserializer},
};
use std::{fmt, marker::PhantomData};
const UNAVAILABLE: &str = "GitHub metadata unavailable";

#[derive(Deserialize)]
#[serde(transparent)]
pub(in crate::review) struct Named<T: for<'a> Deserialize<'a>>(
    #[serde(deserialize_with = "object")] pub(in crate::review) T,
);

pub(in crate::review) fn object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    de: D,
) -> Result<T, D::Error> {
    struct Fields<T>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Fields<T> {
        type Value = T;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("GitHub object")
        }
        fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
            T::deserialize(MapAccessDeserializer::new(map))
        }
    }
    de.deserialize_map(Fields(PhantomData))
}

pub(in crate::review) fn decode<'de, T: Deserialize<'de>>(bytes: &'de [u8]) -> Result<T> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let value = object(&mut de).map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    de.end().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    Ok(value)
}
