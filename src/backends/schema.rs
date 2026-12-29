use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

// Catalogs have many tiny, immutable objects. Keep just their entries instead
// of reserving a B-tree node per object for the lifetime of the session.
#[derive(Clone, Deserialize)]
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
        match (self, value) {
            (Self::Object(a), Value::Object(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(k, v)| b.get(k).is_some_and(|other| v.matches(other)))
            }
            (Self::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.matches(y))
            }
            (Self::Scalar(a), b) => a == b,
            _ => false,
        }
    }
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
