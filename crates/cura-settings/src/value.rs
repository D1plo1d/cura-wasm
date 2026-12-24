use serde_json::Value as Json;
use std::fmt;

/// What a setting or a formula can be. Python's `int` and `float` are one kind here:
/// a whole number prints without a fraction, as Cura sends it to the engine.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    None,
    Bool(bool),
    Num(f64),
    Str(String),
    List(Vec<Value>),
}

impl Value {
    pub fn from_json(j: &Json) -> Value {
        match j {
            Json::Null => Value::None,
            Json::Bool(b) => Value::Bool(*b),
            Json::Number(n) => Value::Num(n.as_f64().unwrap_or(0.0)),
            Json::String(s) => Value::Str(s.clone()),
            Json::Array(a) => Value::List(a.iter().map(Value::from_json).collect()),
            Json::Object(_) => Value::None,
        }
    }

    pub fn to_json(&self) -> Json {
        match self {
            Value::None => Json::Null,
            Value::Bool(b) => Json::Bool(*b),
            Value::Num(n) => {
                if n.fract() == 0.0 && n.abs() < 1e15 {
                    Json::from(*n as i64)
                } else {
                    serde_json::Number::from_f64(*n).map_or(Json::Null, Json::Number)
                }
            }
            Value::Str(s) => Json::String(s.clone()),
            Value::List(l) => Json::Array(l.iter().map(Value::to_json).collect()),
        }
    }

    pub fn truthy(&self) -> bool {
        match self {
            Value::None => false,
            Value::Bool(b) => *b,
            Value::Num(n) => *n != 0.0,
            Value::Str(s) => !s.is_empty(),
            Value::List(l) => !l.is_empty(),
        }
    }

    pub fn num(&self) -> Option<f64> {
        match self {
            Value::Bool(b) => Some(*b as u8 as f64),
            Value::Num(n) => Some(*n),
            Value::Str(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    /// Reads the text of a profile: `settingValueFromString`
    pub fn read(s: &str, kind: &str) -> Value {
        let word = |s: &str| match s.trim() {
            "True" => Some(Value::Bool(true)),
            "False" => Some(Value::Bool(false)),
            t => t.parse().ok().filter(|n: &f64| n.is_finite()).map(Value::Num),
        };
        match kind {
            "float" => word(&s.replace(',', ".")).unwrap_or(Value::Num(0.0)),
            "bool" | "int" | "extruder" | "optional_extruder" => word(s).unwrap_or_else(|| Value::Str(s.into())),
            "polygon" | "polygons" => Value::Str(s.into()).coerce(kind),
            _ => Value::Str(s.into()),
        }
    }

    /// Turns a value into the kind its setting is declared as.
    pub fn coerce(self, kind: &str) -> Value {
        match (kind, self) {
            ("bool", Value::Str(s)) => Value::Bool(matches!(s.trim(), "True" | "true" | "1")),
            ("bool", v) => Value::Bool(v.truthy()),
            ("int", v) => v.num().map_or(Value::Num(0.0), |n| Value::Num(n.trunc())),
            ("float", v) => v.num().map_or(Value::Num(0.0), Value::Num),
            ("extruder" | "optional_extruder", v) => Value::Num(v.num().unwrap_or(-1.0)),
            ("[int]" | "polygon" | "polygons", Value::Str(s)) => {
                serde_json::from_str::<Json>(&s).map_or(Value::List(vec![]), |j| Value::from_json(&j))
            }
            (_, v) => v,
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::None => write!(f, "None"),
            Value::Bool(b) => write!(f, "{}", if *b { "True" } else { "False" }),
            Value::Num(n) => write!(f, "{}", n),
            Value::Str(s) => write!(f, "{}", s),
            Value::List(l) => {
                write!(f, "[")?;
                for (i, v) in l.iter().enumerate() {
                    if i > 0 {
                        write!(f, ",")?;
                    }
                    write!(f, "{}", v)?;
                }
                write!(f, "]")
            }
        }
    }
}
