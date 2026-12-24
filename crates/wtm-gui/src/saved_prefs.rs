//! Reads saved preferences one value at a time, so that one unreadable entry
//! (another version's, or a damaged one) does not reset all the others.
use ron::value::RawValue;
use serde::de::{DeserializeOwned, Deserializer, MapAccess, Visitor};

/// The preferences in `text`, with defaults for what cannot be read, and
/// whether anything saved there was left out.
pub fn read<T: DeserializeOwned + serde::Serialize + Default>(text: &str) -> (T, bool) {
    if let Ok(value) = ron::from_str(text) {
        // Entries this version does not know are skipped without an error.
        let known = ron::to_string(&T::default())
            .ok()
            .and_then(|text| entries(&text))
            .unwrap_or_default();
        let unknown = entries(text)
            .unwrap_or_default()
            .iter()
            .any(|(name, _)| known.iter().all(|(other, _)| other != name));
        return (value, unknown);
    }
    let value = readable::<T>(&|raw| raw.to_owned(), text)
        .and_then(|text| ron::from_str(&text).ok())
        .unwrap_or_default();
    (value, true)
}

/// The part of `raw` that `T` accepts where `wrap` puts it: all of it, or for
/// a nested group the entries that are accepted one at a time.
fn readable<T: DeserializeOwned>(wrap: &dyn Fn(&str) -> String, raw: &str) -> Option<String> {
    let accepted = |raw: &str| ron::from_str::<T>(&wrap(raw)).is_ok();
    if accepted(raw) {
        return Some(raw.to_owned());
    }
    let kept: Vec<String> = entries(raw)?
        .iter()
        .filter_map(|(name, value)| {
            let wrap = |value: &str| wrap(&format!("({name}:{value})"));
            readable::<T>(&wrap, value).map(|value| format!("{name}:{value}"))
        })
        .collect();
    let kept = format!("({})", kept.join(","));
    accepted(&kept).then_some(kept)
}

/// The `(name: value, …)` entries of a RON struct, values left as text.
fn entries(text: &str) -> Option<Vec<(String, String)>> {
    struct Entries;
    impl<'de> Visitor<'de> for Entries {
        type Value = Vec<(String, String)>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a group of named values")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut entries = Vec::new();
            while let Some(Name(name)) = map.next_key()? {
                let value: Box<RawValue> = map.next_value()?;
                entries.push((name, value.get_ron().to_owned()));
            }
            Ok(entries)
        }
    }
    let mut deserializer = ron::Deserializer::from_str(text).ok()?;
    let entries = (&mut deserializer)
        .deserialize_struct("", &[], Entries)
        .ok()?;
    deserializer.end().ok()?;
    Some(entries)
}

struct Name(String);

impl<'de> serde::Deserialize<'de> for Name {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Identifier;
        impl Visitor<'_> for Identifier {
            type Value = Name;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a name")
            }

            fn visit_str<E>(self, value: &str) -> Result<Name, E> {
                Ok(Name(value.to_owned()))
            }
        }
        deserializer.deserialize_identifier(Identifier)
    }
}
