use super::ast::{Expr, Op, Selector};
use crate::{Error, MAX_TEXT, Result, document, encoded_len};
use regex::{Regex, RegexBuilder};
use serde_json::Value;
use std::{collections::BTreeMap, time::Instant};

const MAX_EXPR_OPS: usize = 4096;
const MAX_STRING_BYTES: usize = MAX_TEXT;
pub(super) const MAX_COLLECTION_LEN: usize = 1024;
const MAX_BINDING_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_BINDING_UNITS: usize = document::MAX_UNITS;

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

#[derive(Default)]
pub(super) struct Bindings {
    values: BTreeMap<String, (Value, usize, usize)>,
    bytes: usize,
    units: usize,
}
impl Bindings {
    pub fn bind(&mut self, id: &str, v: Value) -> Result<()> {
        super::ast::check_depth(&v, 128)?;
        let size = encoded_len(&v);
        let units = document::retained_units(&v);
        let (old_size, old_units) = self.values.get(id).map_or((0, 0), |(_, b, u)| (*b, *u));
        if self.bytes - old_size + size > MAX_BINDING_JSON_BYTES {
            return Err(Error::limit("Plan bindings exceed 2 MiB"));
        }
        if self.units - old_units + units > MAX_BINDING_UNITS {
            return Err(Error::limit("Plan bindings exceed 131072 retained units"));
        }
        self.bytes = self.bytes - old_size + size;
        self.units = self.units - old_units + units;
        self.values.insert(id.into(), (v, size, units));
        Ok(())
    }
    pub fn remove(&mut self, id: &str) {
        if let Some((_, bytes, units)) = self.values.remove(id) {
            self.bytes -= bytes;
            self.units -= units;
        }
    }
    pub fn get(&self, id: &str) -> &Value {
        self.values.get(id).map_or(&Value::Null, |(v, _, _)| v)
    }
}

#[derive(Default)]
pub(super) struct Budget {
    bytes: usize,
    units: usize,
}

impl Budget {
    fn charge(&mut self, bytes: usize, units: usize) -> Result<()> {
        self.bytes += bytes;
        self.units += units;
        if self.bytes > MAX_BINDING_JSON_BYTES {
            return Err(Error::limit("Expression exceeds 2 MiB"));
        }
        if self.units > MAX_BINDING_UNITS {
            return Err(Error::limit("Expression exceeds 131072 retained units"));
        }
        Ok(())
    }
    pub fn charge_value(&mut self, v: &Value, separators: usize) -> Result<()> {
        self.charge(encoded_len(v) + separators, document::retained_units(v))
    }
    fn copy(&mut self, v: &Value) -> Result<Value> {
        self.charge_value(v, 0)?;
        Ok(v.clone())
    }
    fn scalar(&mut self, v: Value) -> Result<Value> {
        self.charge_value(&v, 0)?;
        Ok(v)
    }
    pub fn array(&mut self, len: usize) -> Result<()> {
        self.charge(2 + len.saturating_sub(1), document::ARRAY)
    }
    fn copy_array<'a>(&mut self, values: impl Iterator<Item = &'a Value>) -> Result<Value> {
        self.array(0)?;
        let mut out = Vec::new();
        for v in values {
            self.charge_value(v, usize::from(!out.is_empty()))?;
            out.push(v.clone());
        }
        Ok(Value::Array(out))
    }
    fn string(&mut self, s: &str) -> Result<Value> {
        self.charge(encoded_len(s), 1)?;
        Ok(s.into())
    }
    fn append(&mut self, out: &mut String, s: &str) -> Result<()> {
        if out.len() + s.len() > MAX_STRING_BYTES {
            return Err(Error::limit("String exceeds 128 KiB"));
        }
        self.charge(encoded_len(s) - 2, 0)?;
        out.push_str(s);
        Ok(())
    }
}

pub(super) struct Eval {
    pub env: Bindings,
    pub deadline: Instant,
    ops: usize,
    budget: Budget,
}
pub(super) const PLAN_TIMEOUT: &str =
    "Plan exceeded limits.timeout_ms. Reduce work or increase timeout_ms up to 30000";

pub(super) fn check_time(deadline: Instant) -> Result<()> {
    if Instant::now() >= deadline {
        return Err(Error::new("timeout", PLAN_TIMEOUT));
    }
    Ok(())
}
impl Eval {
    pub fn new(deadline: Instant) -> Self {
        Self {
            env: Bindings::default(),
            deadline,
            ops: 0,
            budget: Budget::default(),
        }
    }
    pub fn condition(&mut self, e: &Expr) -> Result<bool> {
        boolean(&self.eval_root(e)?)
    }
    pub fn eval_root(&mut self, e: &Expr) -> Result<Value> {
        self.budget = Budget::default();
        self.eval(e)
    }
    pub fn object_root(
        &mut self,
        m: &BTreeMap<String, Expr>,
    ) -> Result<serde_json::Map<String, Value>> {
        self.budget = Budget::default();
        self.object(m)
    }
    fn eval(&mut self, e: &Expr) -> Result<Value> {
        check_time(self.deadline)?;
        self.ops += 1;
        if self.ops > MAX_EXPR_OPS {
            return Err(Error::limit("Plan exceeds 4096 expression evaluations"));
        }
        let v = match e {
            Expr::Literal(v) => self.budget.copy(v)?,
            Expr::Ref(id, parts) => {
                let mut v = self.env.get(id);
                for part in parts {
                    v = match part {
                        Selector::Key(k) => &v[k],
                        Selector::Index(i) => &v[*i],
                    };
                }
                self.budget.copy(v)?
            }
            Expr::Array(a) => {
                self.budget.array(a.len())?;
                Value::Array(self.items(a)?)
            }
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
    fn object(&mut self, m: &BTreeMap<String, Expr>) -> Result<serde_json::Map<String, Value>> {
        self.budget
            .charge(2 + m.len().saturating_sub(1), document::MAP)?;
        m.iter()
            .map(|(k, e)| {
                self.budget.charge(encoded_len(k) + 1, document::KEY)?;
                Ok((
                    k.clone(),
                    self.eval(e)
                        .map_err(|err| super::context(err, super::excerpt(k, 80)))?,
                ))
            })
            .collect()
    }
    fn items(&mut self, a: &[Expr]) -> Result<Vec<Value>> {
        if a.len() > MAX_COLLECTION_LEN {
            return Err(Error::limit("Collection exceeds 1024 items"));
        }
        a.iter().map(|e| self.eval(e)).collect()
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
                    if boolean(&self.eval(e)?)? == (op == Or) {
                        return self.budget.scalar((op == Or).into());
                    }
                }
                return self.budget.scalar((op == And).into());
            }
            Concat => {
                self.budget.charge(2, 1)?;
                let mut s = String::new();
                for e in args {
                    let part = self.eval(e)?;
                    self.budget.append(&mut s, string(&part)?)?
                }
                return Ok(s.into());
            }
            _ => {}
        }
        let values = self.items(args)?;
        let a = &values[0];
        let b = values.get(1).unwrap_or(&Value::Null);
        let scalar = match op {
            Get => {
                return self.budget.copy(match b {
                    Value::String(k) if k.starts_with('/') => a.pointer(k).unwrap_or(&Value::Null),
                    Value::String(k) => &a[k],
                    _ => &a[index(b)?],
                });
            }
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
            Trim => return self.budget.string(string(a)?.trim()),
            Lines | NonblankLines => {
                self.budget.array(0)?;
                let mut out = Vec::new();
                for line in string(a)?
                    .lines()
                    .filter(|s| op == Lines || !s.trim().is_empty())
                    .take(MAX_COLLECTION_LEN + 1)
                {
                    self.budget.charge(usize::from(!out.is_empty()), 0)?;
                    out.push(self.budget.string(line)?);
                }
                return Ok(Value::Array(out));
            }
            Join => {
                self.budget.charge(2, 1)?;
                let mut out = String::new();
                let sep = string(b)?;
                for (i, v) in array(a)?.iter().enumerate() {
                    if i > 0 {
                        self.budget.append(&mut out, sep)?
                    }
                    self.budget.append(&mut out, string(v)?)?;
                }
                return Ok(out.into());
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
                let item = if op == First { a.first() } else { a.last() };
                return self.budget.copy(item.unwrap_or(&Value::Null));
            }
            Slice => {
                let a = array(a)?;
                let end = index(&values[2])?.min(a.len());
                return self.budget.copy_array(a[index(b)?.min(end)..end].iter());
            }
            Pluck | FilterEq => {
                let k = string(b)?;
                let a = array(a)?;
                if op == Pluck {
                    return self.budget.copy_array(a.iter().map(|v| &v[k]));
                }
                return self
                    .budget
                    .copy_array(a.iter().filter(|v| v.get(k) == Some(&values[2])));
            }
            RegexExtract => {
                let re = regex(string(b)?)?;
                if let Some(m) = re
                    .captures(string(a)?)
                    .and_then(|c| c.get(usize::from(c.len() > 1)))
                {
                    return self.budget.string(m.as_str());
                }
                Value::Null
            }
            Coalesce | And | Or | Concat => unreachable!("handled before evaluating arguments"),
        };
        self.budget.scalar(scalar)
    }
}
