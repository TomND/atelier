//! Numbers that are not finite: JSON has no word for them (`serde_json`
//! writes `null`), and a `null` where a number must be would make the whole
//! page or record unreadable. Lists lose them; a single number that must be
//! there is `null` on the wire and reads as NaN: *not a number*, never 0.
//! (`Option<f64>` needs nothing: `null` is `None`.)

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// For `Vec<f64>`.
pub mod list {
    use super::*;

    pub fn serialize<S: Serializer>(values: &[f64], to: S) -> Result<S::Ok, S::Error> {
        to.collect_seq(values.iter().filter(|v| v.is_finite()))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<f64>, D::Error> {
        Ok(Vec::<Option<f64>>::deserialize(from)?.into_iter().flatten().filter(|v| v.is_finite()).collect())
    }
}

/// For `Vec<(u64, f64)>`: a time and its number, dropped together.
pub mod pairs {
    use super::*;

    pub fn serialize<S: Serializer>(values: &[(u64, f64)], to: S) -> Result<S::Ok, S::Error> {
        to.collect_seq(values.iter().filter(|(_, v)| v.is_finite()))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<(u64, f64)>, D::Error> {
        Ok(Vec::<(u64, Option<f64>)>::deserialize(from)?.into_iter().filter_map(|(at, v)| v.filter(|v| v.is_finite()).map(|v| (at, v))).collect())
    }
}

/// For an `f64` that must be there.
pub mod number {
    use super::*;

    pub fn serialize<S: Serializer>(value: &f64, to: S) -> Result<S::Ok, S::Error> {
        Some(*value).filter(|v| v.is_finite()).serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<f64, D::Error> {
        Ok(Option::<f64>::deserialize(from)?.unwrap_or(f64::NAN))
    }
}

/// For an `f32` share with 0 as its default: what is not a number is not set.
pub mod share {
    use super::*;

    pub fn serialize<S: Serializer>(value: &f32, to: S) -> Result<S::Ok, S::Error> {
        Some(*value).filter(|v| v.is_finite()).unwrap_or_default().serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<f32, D::Error> {
        Ok(Option::<f32>::deserialize(from)?.filter(|v| v.is_finite()).unwrap_or_default())
    }
}
