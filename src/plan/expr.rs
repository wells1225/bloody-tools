use super::ast::{Expr, Op, Selector};
use crate::{Error, MAX_TEXT, Result, encoded_len};
use regex::{Regex, RegexBuilder};
use serde_json::Value;
use std::{collections::BTreeMap, time::Instant};

const MAX_EXPR_OPS: usize = 4096;
const MAX_STRING_BYTES: usize = MAX_TEXT;
pub(super) const MAX_COLLECTION_LEN: usize = 1024;
pub(super) const MAX_BINDING_JSON_BYTES: usize = 2 * 1024 * 1024;

pub(super) fn regex(pattern: &str) -> Result<Regex> {
    if pattern.len() > 4096 {
        return Err(Error::limit("Regex pattern exceeds 4096 bytes"));
    }
    RegexBuilder::new(pattern)
        .size_limit(1024 * 1024)
        .dfa_size_limit(1024 * 1024)
        .build()
        .map_err(|e| Error::invalid(format!("Invalid regex: {:.240}", e.to_string())))
}
pub(super) fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() => "integer",
        Value::Number(n) if n.is_u64() => "unsigned integer above i64::MAX",
        Value::Number(_) => "decimal",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}
fn expected(want: &str, v: &Value) -> Error {
    Error::new("type_error", format!("Expected {want}, got {}", kind(v)))
}
fn pair(want: &str, a: &Value, b: &Value) -> Error {
    Error::new(
        "type_error",
        format!("Expected {want}, got {} and {}", kind(a), kind(b)),
    )
}
fn string(v: &Value) -> Result<&str> {
    v.as_str().ok_or_else(|| expected("string", v))
}
fn array(v: &Value) -> Result<&[Value]> {
    v.as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| expected("array", v))
}
fn boolean(v: &Value) -> Result<bool> {
    v.as_bool().ok_or_else(|| expected("boolean", v))
}
fn index(v: &Value) -> Result<usize> {
    v.as_u64()
        .and_then(|i| usize::try_from(i).ok())
        .ok_or_else(|| expected("nonnegative index", v))
}
fn append(out: &mut String, s: &str) -> Result<()> {
    if out.len() + s.len() > MAX_STRING_BYTES {
        return Err(Error::limit("String exceeds 128 KiB"));
    }
    out.push_str(s);
    Ok(())
}

#[derive(Default)]
pub(super) struct Bindings {
    values: BTreeMap<String, Value>,
    bytes: usize,
}
impl Bindings {
    pub fn bind(&mut self, id: &str, v: Value) -> Result<()> {
        super::ast::check_depth(&v, 128)?;
        let size = encoded_len(&v);
        let retained = self.bytes - self.values.get(id).map_or(0, encoded_len);
        if retained + size > MAX_BINDING_JSON_BYTES {
            return Err(Error::limit("Plan bindings exceed 2 MiB"));
        }
        self.bytes = retained + size;
        self.values.insert(id.into(), v);
        Ok(())
    }
    pub fn remove(&mut self, id: &str) {
        if let Some(v) = self.values.remove(id) {
            self.bytes -= encoded_len(&v)
        }
    }
    pub fn get(&self, id: &str) -> &Value {
        self.values.get(id).unwrap_or(&Value::Null)
    }
}

pub(super) struct Eval {
    pub env: Bindings,
    pub deadline: Instant,
    pub ops: usize,
}
pub(super) fn check_time(deadline: Instant) -> Result<()> {
    if Instant::now() >= deadline {
        return Err(Error::new(
            "timeout",
            "Plan exceeded limits.timeout_ms. Reduce work or increase timeout_ms up to 30000",
        ));
    }
    Ok(())
}
impl Eval {
    pub fn condition(&mut self, e: &Expr) -> Result<bool> {
        boolean(&self.eval(e)?)
    }
    pub fn eval(&mut self, e: &Expr) -> Result<Value> {
        check_time(self.deadline)?;
        self.ops += 1;
        if self.ops > MAX_EXPR_OPS {
            return Err(Error::limit("Plan exceeds 4096 expression evaluations"));
        }
        let v = match e {
            Expr::Literal(v) => v.clone(),
            Expr::Ref(id, parts) => {
                let mut v = self.env.get(id);
                for part in parts {
                    v = match part {
                        Selector::Key(k) => &v[k],
                        Selector::Index(i) => &v[*i],
                    };
                }
                v.clone()
            }
            Expr::Array(a) => Value::Array(self.items(a)?),
            Expr::Object(m) => Value::Object(self.object(m)?),
            Expr::Apply(op, args) => self.apply(*op, args).map_err(|e| {
                let name = serde_json::json!(op);
                super::context(e, format!("${}", name.as_str().unwrap()))
            })?,
        };
        match &v {
            Value::String(s) if s.len() > MAX_STRING_BYTES => {
                Err(Error::limit("String exceeds 128 KiB"))
            }
            Value::Array(a) if a.len() > MAX_COLLECTION_LEN => {
                Err(Error::limit("Collection exceeds 1024 items"))
            }
            _ => Ok(v),
        }
    }
    pub fn object(&mut self, m: &BTreeMap<String, Expr>) -> Result<serde_json::Map<String, Value>> {
        let mut size = 0;
        m.iter()
            .map(|(k, e)| {
                Ok((
                    k.clone(),
                    self.member(e, &mut size)
                        .map_err(|err| super::context(err, super::excerpt(k, 80)))?,
                ))
            })
            .collect()
    }
    fn items(&mut self, a: &[Expr]) -> Result<Vec<Value>> {
        if a.len() > MAX_COLLECTION_LEN {
            return Err(Error::limit("Collection exceeds 1024 items"));
        }
        let mut size = 0;
        a.iter().map(|e| self.member(e, &mut size)).collect()
    }
    fn member(&mut self, e: &Expr, size: &mut usize) -> Result<Value> {
        let v = self.eval(e)?;
        *size += encoded_len(&v);
        if *size > MAX_BINDING_JSON_BYTES {
            return Err(Error::limit("Expression exceeds 2 MiB"));
        }
        Ok(v)
    }
    fn apply(&mut self, op: Op, args: &[Expr]) -> Result<Value> {
        use Op::*;
        match op {
            Coalesce => {
                for e in args {
                    let v = self.eval(e)?;
                    if !v.is_null() {
                        return Ok(v);
                    }
                }
                return Ok(Value::Null);
            }
            And | Or => {
                for e in args {
                    if self.condition(e)? == (op == Or) {
                        return Ok((op == Or).into());
                    }
                }
                return Ok((op == And).into());
            }
            Concat => {
                let mut s = String::new();
                for e in args {
                    append(&mut s, string(&self.eval(e)?)?)?
                }
                return Ok(s.into());
            }
            _ => {}
        }
        let values = self.items(args)?;
        let a = &values[0];
        let b = values.get(1).unwrap_or(&Value::Null);
        Ok(match op {
            Get => match b {
                Value::String(k) if k.starts_with('/') => a.pointer(k).cloned().unwrap_or_default(),
                Value::String(k) => a[k].clone(),
                _ => a[index(b)?].clone(),
            },
            Eq | Ne => ((a == b) == (op == Eq)).into(),
            Lt | Lte | Gt | Gte => {
                let ordering = match (a, b) {
                    (Value::String(x), Value::String(y)) => x.cmp(y),
                    _ if a.is_u64() && b.is_u64() => a.as_u64().cmp(&b.as_u64()),
                    _ if a.is_i64() && b.is_i64() => a.as_i64().cmp(&b.as_i64()),
                    _ => a
                        .as_f64()
                        .zip(b.as_f64())
                        .and_then(|(x, y)| x.partial_cmp(&y))
                        .ok_or_else(|| pair("two numbers or two strings", a, b))?,
                };
                match op {
                    Lt => ordering.is_lt(),
                    Lte => ordering.is_le(),
                    Gt => ordering.is_gt(),
                    _ => ordering.is_ge(),
                }
                .into()
            }
            Not => (!boolean(a)?).into(),
            Exists => (!a.is_null()).into(),
            Add | Sub | Mul | Div | Mod => {
                let (x, y) = a
                    .as_i64()
                    .zip(b.as_i64())
                    .ok_or_else(|| pair("two i64 integers", a, b))?;
                if y == 0 && matches!(op, Div | Mod) {
                    return Err(Error::new(
                        "arithmetic",
                        if op == Div {
                            "Division by zero. Use a nonzero divisor"
                        } else {
                            "Modulo by zero. Use a nonzero divisor"
                        },
                    ));
                }
                match op {
                    Add => x.checked_add(y),
                    Sub => x.checked_sub(y),
                    Mul => x.checked_mul(y),
                    Div => x.checked_div(y),
                    _ => x.checked_rem(y),
                }
                .ok_or_else(|| {
                    Error::new(
                        "arithmetic",
                        "Signed 64-bit integer overflow. Use smaller operands",
                    )
                })?
                .into()
            }
            Trim => string(a)?.trim().into(),
            Lines | NonblankLines => Value::Array(
                string(a)?
                    .lines()
                    .filter(|s| op == Lines || !s.trim().is_empty())
                    .take(MAX_COLLECTION_LEN + 1)
                    .map(Value::from)
                    .collect(),
            ),
            Join => {
                let mut out = String::new();
                let sep = string(b)?;
                for (i, v) in array(a)?.iter().enumerate() {
                    if i > 0 {
                        append(&mut out, sep)?
                    }
                    append(&mut out, string(v)?)?;
                }
                out.into()
            }
            Contains => string(a)?.contains(string(b)?).into(),
            StartsWith => string(a)?.starts_with(string(b)?).into(),
            EndsWith => string(a)?.ends_with(string(b)?).into(),
            Len => match a {
                Value::String(s) => s.chars().count(),
                Value::Object(m) => m.len(),
                _ => array(a)?.len(),
            }
            .into(),
            Count => array(a)?.len().into(),
            First | Last => {
                let a = array(a)?;
                if op == First { a.first() } else { a.last() }
                    .cloned()
                    .unwrap_or_default()
            }
            Slice => {
                let a = array(a)?;
                let end = index(&values[2])?.min(a.len());
                Value::Array(a[index(b)?.min(end)..end].to_vec())
            }
            Pluck | FilterEq => {
                let k = string(b)?;
                let a = array(a)?;
                Value::Array(if op == Pluck {
                    a.iter().map(|v| v[k].clone()).collect()
                } else {
                    a.iter()
                        .filter(|v| v.get(k) == Some(&values[2]))
                        .cloned()
                        .collect()
                })
            }
            RegexExtract => {
                let re = regex(string(b)?)?;
                re.captures(string(a)?)
                    .and_then(|c| c.get(usize::from(c.len() > 1)))
                    .map(|m| Value::from(m.as_str()))
                    .unwrap_or_default()
            }
            Coalesce | And | Or | Concat => unreachable!("handled before evaluating arguments"),
        })
    }
}
