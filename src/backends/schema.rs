use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

// Catalogs have many tiny, immutable objects. Keep just their entries instead
// of reserving a B-tree node per object for the lifetime of the session.
#[derive(Clone, Deserialize, PartialEq)]
#[serde(from = "Value")]
pub(super) enum Schema {
    Object(Box<[(String, Self)]>),
    Array(Box<[Self]>),
    Scalar(Value),
}

impl From<Value> for Schema {
    fn from(v: Value) -> Self {
        match v {
            Value::Object(m) => Self::Object(m.into_iter().map(|(k, v)| (k, v.into())).collect()),
            Value::Array(a) => Self::Array(a.into_iter().map(Self::from).collect()),
            other => Self::Scalar(other),
        }
    }
}

impl Schema {
    pub fn value(&self) -> Value {
        match self {
            Self::Object(m) => {
                Value::Object(m.iter().map(|(k, v)| (k.clone(), v.value())).collect())
            }
            Self::Array(a) => Value::Array(a.iter().map(Self::value).collect()),
            Self::Scalar(v) => v.clone(),
        }
    }

    fn fields(&self) -> &[(String, Self)] {
        match self {
            Self::Object(fields) => fields,
            _ => &[],
        }
    }

    fn get(&self, key: &str) -> Option<&Self> {
        self.fields().iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn parameters(&self) -> impl Iterator<Item = &str> {
        self.get("inputSchema")
            .and_then(|schema| schema.get("properties"))
            .into_iter()
            .flat_map(Self::fields)
            .map(|(name, _)| name.as_str())
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        let Self::Scalar(v) = self.get(key)? else {
            return None;
        };
        v.as_str()
    }

    pub fn matches(&self, value: &Value) -> bool {
        self.matches_with(value, Value::eq)
    }

    fn matches_with(&self, value: &Value, equal: fn(&Value, &Value) -> bool) -> bool {
        match (self, value) {
            (Self::Object(a), Value::Object(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(k, v)| b.get(k).is_some_and(|other| v.matches_with(other, equal)))
            }
            (Self::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.matches_with(y, equal))
            }
            (Self::Scalar(a), b) => equal(a, b),
            _ => false,
        }
    }

    fn complex(&self) -> bool {
        ["$ref", "anyOf", "oneOf", "allOf", "not"]
            .iter()
            .any(|k| self.get(k).is_some())
    }

    pub fn validate_arguments(&self, args: &Map<String, Value>) -> Result<(), String> {
        let Some(root) = self
            .get("inputSchema")
            .filter(|s| s.text("type") == Some("object"))
        else {
            return Ok(());
        };
        if let Some(Self::Array(required)) = root.get("required") {
            for key in required {
                if let Self::Scalar(Value::String(key)) = key
                    && !args.contains_key(key)
                {
                    return Err(format!("Missing required argument {key:.80}"));
                }
            }
        }
        let mut known = 0;
        for (key, property) in root.get("properties").map_or(&[][..], Self::fields) {
            let Some(value) = args.get(key) else { continue };
            known += 1;
            if property.complex() {
                continue;
            }
            let valid_type = match property.get("type") {
                Some(Self::Array(types)) if !types.is_empty() => {
                    types.iter().any(|t| t.accepts(value))
                }
                Some(t) => t.accepts(value),
                None => true,
            };
            if !valid_type {
                return Err(format!("Wrong type for argument {key:.80}"));
            }
            if let Some(Self::Array(choices)) = property.get("enum")
                && !choices.iter().any(|c| c.matches_with(value, enum_equal))
            {
                return Err(format!("Argument {key:.80} is outside its enum"));
            }
        }
        if known < args.len()
            && matches!(
                root.get("additionalProperties"),
                Some(Self::Scalar(Value::Bool(false)))
            )
            && !root.complex()
            && root.get("patternProperties").is_none()
            && root.get("if").is_none()
        {
            return Err("Unexpected argument in closed object".into());
        }
        Ok(())
    }

    fn accepts(&self, value: &Value) -> bool {
        let Self::Scalar(Value::String(kind)) = self else {
            return true;
        };
        match kind.as_str() {
            "string" => value.is_string(),
            "boolean" => value.is_boolean(),
            "object" => value.is_object(),
            "array" => value.is_array(),
            "null" => value.is_null(),
            "number" => value.is_number(),
            "integer" => value
                .as_f64()
                .is_some_and(|n| n.is_finite() && n.fract() == 0.0),
            _ => true,
        }
    }
}

// Only enum comparison uses mathematical equality. Live peer contracts stay exact.
fn enum_equal(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    let (float, integer) = match (a.is_f64(), b.is_f64()) {
        (true, false) => (a, b),
        (false, true) => (b, a),
        _ => return false,
    };
    float.as_f64().is_some_and(|n| {
        n.fract() == 0.0
            && integer.as_number().and_then(serde_json::Number::as_i128) == Some(n as i128)
    })
}

impl Serialize for Schema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Object(m) => serializer.collect_map(m.iter().map(|(k, v)| (k, v))),
            Self::Array(a) => serializer.collect_seq(a),
            Self::Scalar(v) => v.serialize(serializer),
        }
    }
}

#[test]
fn cached_contract_matches_the_live_json_value() {
    use serde_json::json;
    let original = json!({
        "description":"λ", "inputSchema":{
            "type":"object", "properties":{"size":{"enum":[null, true, 0.5, u64::MAX, "x"]}}
        }
    });
    let stored: Schema = serde_json::from_slice(&serde_json::to_vec(&original).unwrap()).unwrap();
    assert_eq!(stored.value(), original);
    assert_eq!(serde_json::to_value(&stored).unwrap(), original);
    assert_eq!(stored.text("description"), Some("λ"));
    assert!(stored.matches(&original));
    let path = "/inputSchema/properties/size/enum";
    for replacement in [
        json!([]),
        json!({}),
        json!([true, null, 0.5, u64::MAX, "x"]),
        json!([null, true, 0.5, u64::MAX - 1, "x"]),
    ] {
        let mut live = original.clone();
        *live.pointer_mut(path).unwrap() = replacement;
        assert!(!stored.matches(&live));
    }
    let mut live = original.clone();
    live["inputSchema"]["extra"] = Value::Null;
    assert!(!stored.matches(&live));
    live["inputSchema"].as_object_mut().unwrap().remove("type");
    assert!(!stored.matches(&live));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn valid(input: &Value, args: Value) -> bool {
        Schema::from(json!({"inputSchema":input}))
            .validate_arguments(args.as_object().unwrap())
            .is_ok()
    }

    #[test]
    fn required_and_primitive_types() {
        for (kind, good, bad) in [
            (json!("boolean"), json!(true), json!(1)),
            (json!("string"), json!("x"), json!(null)),
            (json!("object"), json!({}), json!([])),
            (json!("array"), json!([1]), json!({})),
            (json!("null"), json!(null), json!(false)),
            (json!("number"), json!(1), json!("1")),
            (json!("integer"), json!(-2.0), json!(1.1)),
            (json!("integer"), json!(u64::MAX), json!(null)),
            (json!(["string", "null"]), json!(null), json!(1)),
            (json!(["string", "null"]), json!(""), json!([])),
        ] {
            let input = json!({"type":"object","required":["x"],"properties":{"x":{"type":kind}}});
            assert!(!valid(&input, json!({})));
            assert!(valid(&input, json!({"x":good, "other": 1})));
            assert!(!valid(&input, json!({"x":bad})));
        }
    }

    #[test]
    fn enum_compares_nested_numbers_without_rounding_large_integers() {
        let input = json!({"type":"object","properties":{"x":{"enum":[1, -2.0, {"a":[3]}, 9007199254740993_u64]}}});
        for x in [json!(1.0), json!(-2), json!({"a":[3.0]})] {
            assert!(valid(&input, json!({"x":x})));
        }
        for x in [
            json!(true),
            json!(1.1),
            json!({"a":[4]}),
            json!(9007199254740992.0),
        ] {
            assert!(!valid(&input, json!({"x":x})));
        }
    }

    #[test]
    fn closed_objects_and_complex_keywords() {
        let mut input = json!({"type":"object","additionalProperties":false,
            "properties":{"x":{"type":"string","enum":["a"]}}});
        assert!(valid(&input, json!({"x":"a"})));
        assert!(!valid(&input, json!({"extra":1})));
        for key in [
            "$ref",
            "allOf",
            "anyOf",
            "oneOf",
            "not",
            "patternProperties",
            "if",
        ] {
            let mut schema = input.clone();
            schema[key] = json!({});
            assert!(valid(&schema, json!({"extra":1})), "{key}");
            if !matches!(key, "patternProperties" | "if") {
                schema["properties"]["x"][key] = json!({});
                assert!(valid(&schema, json!({"x":false})), "{key}");
            }
        }
        input["type"] = json!("array");
        assert!(valid(&input, json!({"extra":1,"x":2})));
        assert!(valid(
            &json!({"type":"object","properties":{"a":{"minimum":5},"b":{"required":["x"]}}}),
            json!({"a":1,"b":{}})
        ));
    }
}
