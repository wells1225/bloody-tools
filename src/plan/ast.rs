use crate::{Error, MAX_TEXT, Result, catalog::Access};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub enum Effect {
    Read,
    Blood,
    Write,
    Git,
    System,
    Net,
    Backend(String),
}
impl From<Access> for Effect {
    fn from(access: Access) -> Self {
        match access {
            Access::Read => Self::Read,
            Access::Blood => Self::Blood,
            Access::Change => Self::Write,
            Access::Git => Self::Git,
            Access::System => Self::System,
            Access::Browser | Access::Firecrawl => Self::Net,
        }
    }
}
impl From<Effect> for String {
    fn from(effect: Effect) -> String {
        match effect {
            Effect::Read => "read",
            Effect::Blood => "blood",
            Effect::Write => "write",
            Effect::Git => "git",
            Effect::System => "system",
            Effect::Net => "net",
            Effect::Backend(alias) => return format!("backend:{alias}"),
        }
        .into()
    }
}
impl TryFrom<String> for Effect {
    type Error = String;
    fn try_from(name: String) -> std::result::Result<Self, String> {
        match name.as_str() {
            "read" => Ok(Self::Read),
            "blood" => Ok(Self::Blood),
            "write" => Ok(Self::Write),
            "git" => Ok(Self::Git),
            "system" => Ok(Self::System),
            "net" => Ok(Self::Net),
            _ => name
                .strip_prefix("backend:")
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .map(|s| Self::Backend(s.into()))
                .ok_or_else(|| format!("Unknown capability {name:.80}")),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub version: u8,
    pub needs: Vec<Effect>,
    #[serde(default)]
    pub scope: Scope,
    #[serde(default)]
    pub limits: Limits,
    pub steps: Vec<Step>,
    pub output: Expr,
}
impl Plan {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_TEXT {
            return Err(Error::limit("Plan exceeds 128 KiB"));
        }
        let bytes = crate::without_bom(bytes);
        crate::document::check_complexity(bytes)?;
        // Bound recursion before deserializing nested tagged enums or expressions.
        let value = crate::document::parse(bytes)?;
        check_depth(&value, 40)?;
        for (field, min, max) in [
            ("max_calls", 1, 64),
            ("max_output_bytes", 1, MAX_TEXT as u64),
            ("timeout_ms", 100, 30000),
        ] {
            if let Some(v) = value["limits"].get(field)
                && !v.as_u64().is_some_and(|n| (min..=max).contains(&n))
            {
                return Err(Error::limit(format!(
                    "limits.{field} is {:.64}. Use an integer in {min}..={max}",
                    v.to_string()
                )));
            }
        }
        serde_json::from_value(value)
            .map_err(|e| Error::invalid(super::excerpt(&e.to_string(), 480)))
    }
}
pub(super) fn check_depth(v: &Value, depth: usize) -> Result<()> {
    if depth == 0 {
        return Err(Error::limit(
            "JSON nesting exceeds the depth limit. Flatten nested arrays or objects",
        ));
    }
    match v {
        Value::Array(a) => a.iter().try_for_each(|v| check_depth(v, depth - 1)),
        Value::Object(m) => m.values().try_for_each(|v| check_depth(v, depth - 1)),
        _ => Ok(()),
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    #[serde(default, deserialize_with = "paths")]
    pub paths: Option<Vec<String>>,
}
fn paths<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Vec<String>>, D::Error> {
    Vec::deserialize(d).map(Some)
}
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub max_calls: usize,
    pub max_output_bytes: usize,
    pub timeout_ms: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_calls: 32,
            max_output_bytes: crate::DEFAULT_BYTES,
            timeout_ms: 15000,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    Call {
        id: String,
        tool: String,
        args: BTreeMap<String, Expr>,
    },
    Let {
        id: String,
        expr: Expr,
    },
    If {
        id: String,
        cond: Expr,
        then: Vec<Step>,
        #[serde(default, rename = "else")]
        otherwise: Vec<Step>,
    },
    ForEach {
        id: String,
        over: Expr,
        item: String,
        max_iters: usize,
        steps: Vec<Step>,
        #[serde(default, deserialize_with = "optional_expr")]
        collect: Option<Expr>,
        #[serde(default, deserialize_with = "optional_expr")]
        break_if: Option<Expr>,
    },
    Parallel {
        id: String,
        steps: Vec<Step>,
    },
    ExitIf {
        id: String,
        cond: Expr,
        output: Expr,
    },
}
fn optional_expr<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Expr>, D::Error> {
    Expr::deserialize(d).map(Some)
}
impl Step {
    pub(super) fn label(&self) -> String {
        match self {
            Self::Call { id, tool, .. } => format!("Step {id} ({})", super::excerpt(tool, 80)),
            _ => format!("Step {}", self.id()),
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Call { id, .. }
            | Self::Let { id, .. }
            | Self::If { id, .. }
            | Self::ForEach { id, .. }
            | Self::Parallel { id, .. }
            | Self::ExitIf { id, .. } => id,
        }
    }
}

#[derive(Deserialize)]
#[serde(try_from = "Value")]
pub enum Expr {
    Literal(Value),
    Array(Vec<Expr>),
    Object(BTreeMap<String, Expr>),
    Ref(String, Vec<Selector>),
    Apply(Op, Vec<Expr>),
}
pub enum Selector {
    Key(String),
    Index(usize),
}
#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Get,
    Coalesce,
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
    And,
    Or,
    Not,
    Exists,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Concat,
    Trim,
    Lines,
    NonblankLines,
    Join,
    Contains,
    StartsWith,
    EndsWith,
    Len,
    First,
    Last,
    Slice,
    Pluck,
    FilterEq,
    Count,
    RegexExtract,
}

impl TryFrom<Value> for Expr {
    type Error = String;
    fn try_from(v: Value) -> std::result::Result<Self, String> {
        use Op::*;
        let items = |a: Vec<Value>| {
            a.into_iter()
                .map(Self::try_from)
                .collect::<std::result::Result<Vec<_>, _>>()
        };
        Ok(match v {
            Value::Array(a) => Self::Array(items(a)?),
            Value::Object(m) if m.keys().any(|k| k.starts_with('$')) => {
                if m.len() != 1 {
                    return Err("An expression must have exactly one operator".into());
                }
                let (name, v) = m.into_iter().next().unwrap();
                if name == "$ref" {
                    return reference(
                        v.as_str()
                            .ok_or("$ref expects a string such as step.data[0]")?,
                    );
                }
                let op: Op = serde_json::from_value(Value::String(name[1..].into()))
                    .map_err(|_| format!("Unknown expression {name:.80}"))?;
                let arity = match op {
                    Not | Exists | Trim | Lines | NonblankLines | Len | First | Last | Count => {
                        1..=1
                    }
                    Coalesce | And | Or | Concat => 1..=1024,
                    Slice | FilterEq => 3..=3,
                    _ => 2..=2,
                };
                let args = match v {
                    _ if *arity.end() == 1 => vec![Self::try_from(v)?],
                    Value::Array(a) if arity.contains(&a.len()) => items(a)?,
                    _ => return Err(format!("{name} expects an array of {arity:?} operands")),
                };
                Self::Apply(op, args)
            }
            Value::Object(m) => Self::Object(
                m.into_iter()
                    .map(|(k, v)| Ok((k, Self::try_from(v)?)))
                    .collect::<std::result::Result<_, String>>()?,
            ),
            scalar => Self::Literal(scalar),
        })
    }
}
fn reference(mut s: &str) -> std::result::Result<Expr, String> {
    let root = &s[..s.find(['.', '[']).unwrap_or(s.len())];
    if root.is_empty() {
        return Err("$ref requires a nonempty root identifier, for example step.data[0]".into());
    }
    s = &s[root.len()..];
    let mut parts = Vec::new();
    while !s.is_empty() {
        if let Some(rest) = s.strip_prefix('.') {
            let end = rest.find(['.', '[']).unwrap_or(rest.len());
            if end == 0 {
                return Err("Empty $ref key. Supply a field name after each dot".into());
            }
            parts.push(Selector::Key(rest[..end].into()));
            s = &rest[end..];
        } else if let Some((index, rest)) = s.strip_prefix('[').and_then(|s| s.split_once(']')) {
            parts.push(Selector::Index(
                index
                    .parse()
                    .map_err(|_| "$ref index must be a nonnegative integer")?,
            ));
            s = rest;
        } else {
            return Err("Invalid $ref syntax. Use binding.key[index]".into());
        }
    }
    Ok(Expr::Ref(root.into(), parts))
}
