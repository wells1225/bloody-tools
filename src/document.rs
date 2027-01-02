use crate::{Error, MAX_TEXT, Result};
use serde::de::{DeserializeSeed, Error as _, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::{borrow::Cow, cell::Cell, collections::BTreeSet, fmt};

pub(crate) const MAX_UNITS: usize = 128 * 1024;
pub(crate) const MAP: usize = 16;
pub(crate) const ARRAY: usize = 4;
pub(crate) const KEY: usize = 2;
const SCALAR: usize = 1;
const SMALL_INPUT: usize = 16 * 1024;

pub(crate) fn retained_units(v: &Value) -> usize {
    match v {
        Value::Object(m) => MAP + KEY * m.len() + m.values().map(retained_units).sum::<usize>(),
        Value::Array(a) => ARRAY + a.iter().map(retained_units).sum::<usize>(),
        _ => SCALAR,
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Projection<'a> {
    Value,
    Keys,
    Length,
    Exists,
    MatchString(&'a str),
    Check,
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Value> {
    if bytes.len() <= SMALL_INPUT {
        return serde_json::from_slice(bytes).map_err(invalid);
    }
    select(bytes, "", Projection::Value)?.ok_or_else(|| Error::invalid("Missing document"))
}

pub(crate) fn check_complexity(bytes: &[u8]) -> Result<()> {
    if bytes.len() > SMALL_INPUT {
        select(bytes, "", Projection::Check)?;
    }
    Ok(())
}

fn invalid(error: serde_json::Error) -> Error {
    Error::new("invalid_json", error.to_string())
}

pub(crate) fn select(bytes: &[u8], pointer: &str, op: Projection<'_>) -> Result<Option<Value>> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let budget = Cell::new(Some(MAX_UNITS));
    let query = Query {
        pointer,
        op,
        budget: &budget,
    };
    let result = query.deserialize(&mut de);
    if budget.get().is_none() {
        return Err(Error::limit(
            "Too many retained JSON values. Narrow the pointer or use JSON Lines",
        ));
    }
    let result = result.map_err(invalid)?;
    de.end().map_err(invalid)?;
    match result {
        Pick::Found(value) => Ok(Some(value)),
        Pick::Missing => Ok(None),
        Pick::Invalid => Err(Error::invalid(match op {
            Projection::Keys => "keys requires an object or array",
            _ => "length requires an object, array, or string",
        })),
        Pick::Large => Err(Error::limit(
            "Too many keys or indexes. Select a smaller value",
        )),
    }
}

#[derive(Clone, Copy)]
struct Query<'a> {
    pointer: &'a str,
    op: Projection<'a>,
    budget: &'a Cell<Option<usize>>,
}

enum Pick {
    Found(Value),
    Missing,
    Invalid,
    Large,
}

#[derive(serde::Deserialize)]
struct Key<'a>(#[serde(borrow)] Cow<'a, str>);

impl<'a> Query<'a> {
    fn discard(self) -> Self {
        Self {
            pointer: "",
            op: Projection::Exists,
            ..self
        }
    }
    fn descend(self) -> Option<(&'a str, Self)> {
        let path = self.pointer.strip_prefix('/')?;
        let end = path.find('/').unwrap_or(path.len());
        Some((
            &path[..end],
            Self {
                pointer: &path[end..],
                ..self
            },
        ))
    }
    fn reserve<E: serde::de::Error>(self, units: usize) -> std::result::Result<(), E> {
        let left = self.budget.get().and_then(|n| n.checked_sub(units));
        self.budget.set(left);
        left.map(|_| ())
            .ok_or_else(|| E::custom("JSON retention limit"))
    }
    fn scalar<E: serde::de::Error>(self, v: impl Into<Value>) -> std::result::Result<Pick, E> {
        if !self.pointer.is_empty() {
            return Ok(Pick::Missing);
        }
        Ok(match self.op {
            Projection::Value | Projection::Check => {
                self.reserve(SCALAR)?;
                Pick::Found(if self.op == Projection::Value {
                    v.into()
                } else {
                    Value::Null
                })
            }
            Projection::Exists => Pick::Found(Value::Null),
            Projection::MatchString(_) => Pick::Missing,
            _ => Pick::Invalid,
        })
    }
}

impl<'de> DeserializeSeed<'de> for Query<'_> {
    type Value = Pick;
    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        de: D,
    ) -> std::result::Result<Pick, D::Error> {
        de.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Query<'_> {
    type Value = Pick;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_bool<E: serde::de::Error>(self, v: bool) -> std::result::Result<Pick, E> {
        self.scalar(v)
    }
    fn visit_i64<E: serde::de::Error>(self, v: i64) -> std::result::Result<Pick, E> {
        self.scalar(v)
    }
    fn visit_u64<E: serde::de::Error>(self, v: u64) -> std::result::Result<Pick, E> {
        self.scalar(v)
    }
    fn visit_f64<E: serde::de::Error>(self, v: f64) -> std::result::Result<Pick, E> {
        self.scalar(v)
    }
    fn visit_unit<E: serde::de::Error>(self) -> std::result::Result<Pick, E> {
        self.scalar(Value::Null)
    }
    fn visit_str<E: serde::de::Error>(self, v: &str) -> std::result::Result<Pick, E> {
        if self.pointer.is_empty() {
            match self.op {
                Projection::Length => return Ok(Pick::Found(v.chars().count().into())),
                Projection::MatchString(s) if s == v => return Ok(Pick::Found(Value::Null)),
                _ => {}
            }
        }
        self.scalar(v)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Pick, A::Error> {
        if let Some((key, child)) = self.descend() {
            let pos = key
                .parse::<usize>()
                .ok()
                .filter(|_| !key.starts_with('+') && (key == "0" || !key.starts_with('0')));
            let mut picked = Pick::Missing;
            let mut i = 0;
            loop {
                let selected = pos == Some(i);
                let seed = if selected { child } else { self.discard() };
                let Some(value) = seq.next_element_seed(seed)? else {
                    break;
                };
                if selected {
                    picked = value;
                }
                i += 1;
            }
            return Ok(picked);
        }
        if self.op == Projection::Check {
            self.reserve(ARRAY)?;
            while seq.next_element_seed(self)?.is_some() {}
            return Ok(Pick::Found(Value::Null));
        }
        if self.op == Projection::Value {
            self.reserve(ARRAY)?;
            let mut items = Vec::new();
            while let Some(item) = seq.next_element_seed(self)? {
                let Pick::Found(v) = item else {
                    return Err(A::Error::custom("Missing array item"));
                };
                items.push(v);
            }
            return Ok(Pick::Found(items.into()));
        }
        let mut count = 0usize;
        while seq.next_element_seed(self.discard())?.is_some() {
            count += 1
        }
        Ok(match self.op {
            Projection::Keys if count > MAX_TEXT / 2 => Pick::Large,
            Projection::Keys => Pick::Found(Value::Array((0..count).map(Value::from).collect())),
            Projection::Length => Pick::Found(count.into()),
            Projection::MatchString(_) => Pick::Missing,
            _ => Pick::Found(Value::Null),
        })
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> std::result::Result<Pick, M::Error> {
        if let Some((part, child)) = self.descend() {
            let wanted = if part.contains('~') {
                Cow::Owned(part.replace("~1", "/").replace("~0", "~"))
            } else {
                Cow::Borrowed(part)
            };
            let mut picked = Pick::Missing;
            while let Some(Key(key)) = map.next_key()? {
                if key == wanted {
                    picked = map.next_value_seed(child)?;
                } else {
                    map.next_value_seed(self.discard())?;
                }
            }
            return Ok(picked);
        }
        if self.op == Projection::Check {
            self.reserve(MAP)?;
            while map.next_key::<Key>()?.is_some() {
                self.reserve(KEY)?;
                map.next_value_seed(self)?;
            }
            return Ok(Pick::Found(Value::Null));
        }
        if self.op == Projection::Value {
            self.reserve(MAP)?;
            let mut fields = Map::new();
            while let Some(Key(key)) = map.next_key()? {
                self.reserve(KEY)?;
                let Pick::Found(value) = map.next_value_seed(self)? else {
                    return Err(M::Error::custom("Missing field"));
                };
                fields.insert(key.into_owned(), value);
            }
            return Ok(Pick::Found(Value::Object(fields)));
        }
        let mut names = BTreeSet::new();
        while let Some(Key(key)) = map.next_key()? {
            if matches!(self.op, Projection::Keys | Projection::Length) {
                names.insert(key);
            }
            map.next_value_seed(self.discard())?;
        }
        Ok(match self.op {
            Projection::Keys if names.len() > MAX_TEXT / 3 => Pick::Large,
            Projection::Keys => Pick::Found(Value::Array(
                names
                    .into_iter()
                    .map(|k| Value::String(k.into_owned()))
                    .collect(),
            )),
            Projection::Length => Pick::Found(names.len().into()),
            Projection::MatchString(_) => Pick::Missing,
            _ => Pick::Found(Value::Null),
        })
    }
}
