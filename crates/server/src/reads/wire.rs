//! Reading a request's payload as upstream's schemas decode it, and writing
//! failures as upstream encodes them.
//!
//! A payload Rust cannot read exactly as upstream would is left to upstream,
//! so its refusal reads as upstream words it: every reader here returns
//! `None` for anything it is not sure upstream accepts.

use serde_json::{Map, Value};

/// A payload's fields, when it is an object.
pub struct Fields<'a>(&'a Map<String, Value>);

impl<'a> Fields<'a> {
    pub fn of(payload: &'a Value) -> Option<Self> {
        payload.as_object().map(Self)
    }

    /// A field that must be present. `Ok(None)` means the payload is
    /// invalid.
    fn required(&self, name: &str) -> Option<&'a Value> {
        self.0.get(name)
    }

    /// `Ok(None)` for an absent field, `Err(())` for one of the wrong type.
    fn optional(&self, name: &str) -> Result<Option<&'a Value>, ()> {
        match self.0.get(name) {
            None => Ok(None),
            // `Schema.optional` takes a missing key, not `null`.
            Some(Value::Null) => Err(()),
            Some(value) => Ok(Some(value)),
        }
    }

    /// `Schema.String`.
    pub fn string(&self, name: &str) -> Option<&'a str> {
        self.required(name)?.as_str()
    }

    /// `TrimmedString`: trimmed as JavaScript's `trim` does.
    pub fn trimmed(&self, name: &str) -> Option<&'a str> {
        self.string(name).map(js_trim)
    }

    /// `TrimmedNonEmptyString`.
    pub fn trimmed_non_empty(&self, name: &str) -> Option<&'a str> {
        self.trimmed(name).filter(|value| !value.is_empty())
    }

    pub fn optional_trimmed(&self, name: &str) -> Option<Option<&'a str>> {
        match self.optional(name).ok()? {
            None => Some(None),
            Some(value) => value.as_str().map(|value| Some(js_trim(value))),
        }
    }

    pub fn optional_trimmed_non_empty(&self, name: &str) -> Option<Option<&'a str>> {
        match self.optional_trimmed(name)? {
            Some("") => None,
            value => Some(value),
        }
    }

    pub fn boolean(&self, name: &str) -> Option<bool> {
        self.required(name)?.as_bool()
    }

    pub fn optional_boolean(&self, name: &str) -> Option<Option<bool>> {
        match self.optional(name).ok()? {
            None => Some(None),
            Some(value) => value.as_bool().map(Some),
        }
    }

    /// `Schema.Int` between `min` and `max`.
    pub fn int(&self, name: &str, min: i64, max: i64) -> Option<i64> {
        let number = self.required(name)?.as_f64()?;
        (number.fract() == 0.0 && number >= min as f64 && number <= max as f64)
            .then_some(number as i64)
    }

    /// `Schema.Int` between `min` and `max`, or absent.
    pub fn optional_int(&self, name: &str, min: i64, max: i64) -> Option<Option<i64>> {
        match self.optional(name).ok()? {
            None => Some(None),
            Some(_) => self.int(name, min, max).map(Some),
        }
    }

    /// One of `choices`, or absent.
    pub fn optional_literal(
        &self,
        name: &str,
        choices: &[&'static str],
    ) -> Option<Option<&'static str>> {
        match self.optional(name).ok()? {
            None => Some(None),
            Some(value) => {
                let value = value.as_str()?;
                choices
                    .iter()
                    .find(|choice| **choice == value)
                    .map(|choice| Some(*choice))
            }
        }
    }

    pub fn array(&self, name: &str) -> Option<&'a Vec<Value>> {
        self.required(name)?.as_array()
    }
}

/// JavaScript's `String.prototype.trim`: whitespace and line terminators as
/// ECMAScript defines them, which is Unicode `White_Space` without U+0085,
/// plus U+FEFF.
pub fn js_trim(value: &str) -> &str {
    value.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

/// The length JavaScript reports for a string: UTF-16 code units.
pub fn js_length(value: &str) -> usize {
    super::node::utf16_len(value)
}

/// An error as `Schema.Defect` encodes it: its name, message and cause.
#[derive(Debug, Clone)]
pub struct Defect {
    pub name: &'static str,
    pub message: String,
    pub cause: Option<Box<Defect>>,
}

impl Defect {
    pub fn new(name: &'static str, message: impl Into<String>) -> Self {
        Self {
            name,
            message: message.into(),
            cause: None,
        }
    }

    pub fn caused_by(mut self, cause: Defect) -> Self {
        self.cause = Some(Box::new(cause));
        self
    }

    /// A Node `fs` error, which carries the plain `Error` name.
    pub fn fs(error: &std::io::Error, syscall: &str, path: Option<&str>) -> Self {
        Self::new("Error", super::node::fs_error_message(error, syscall, path))
    }

    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("name".to_owned(), Value::from(self.name));
        map.insert("message".to_owned(), Value::from(self.message.clone()));
        if let Some(cause) = &self.cause {
            map.insert("cause".to_owned(), cause.to_value());
        }
        Value::Object(map)
    }
}

/// Builds a tagged error's fields in schema order, leaving out absent ones.
pub struct ErrorValue(Map<String, Value>);

impl ErrorValue {
    pub fn new(tag: &str) -> Self {
        let mut map = Map::new();
        map.insert("_tag".to_owned(), Value::from(tag));
        Self(map)
    }

    pub fn field(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.0.insert(name.to_owned(), value.into());
        self
    }

    pub fn maybe(self, name: &str, value: Option<impl Into<Value>>) -> Self {
        match value {
            Some(value) => self.field(name, value),
            None => self,
        }
    }

    pub fn cause(self, cause: &Defect) -> Self {
        self.field("cause", cause.to_value())
    }

    pub fn build(self) -> Value {
        Value::Object(self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fields_decode_as_upstream_schemas_do() {
        let payload = json!({
            "cwd": "  /a \u{3000}",
            "blank": " \n",
            "nulled": null,
            "limit": 5.0,
            "fraction": 1.5,
            "kind": "file",
        });
        let fields = Fields::of(&payload).unwrap();
        assert_eq!(fields.trimmed_non_empty("cwd"), Some("/a"));
        assert_eq!(fields.trimmed_non_empty("blank"), None);
        assert_eq!(fields.optional_trimmed("missing"), Some(None));
        assert_eq!(fields.optional_trimmed("nulled"), None);
        assert_eq!(fields.int("limit", 1, 200), Some(5));
        assert_eq!(fields.int("limit", 6, 200), None);
        assert_eq!(fields.int("fraction", 1, 200), None);
        assert_eq!(
            fields.optional_literal("kind", &["file", "directory"]),
            Some(Some("file"))
        );
        assert_eq!(fields.optional_literal("cwd", &["file"]), None);
        assert!(Fields::of(&json!([])).is_none());
    }

    #[test]
    fn defects_encode_their_cause_chain() {
        let defect = Defect::new("Outer", "outer").caused_by(Defect::new("Error", "inner"));
        assert_eq!(
            defect.to_value(),
            json!({"name": "Outer", "message": "outer", "cause": {"name": "Error", "message": "inner"}})
        );
    }
}
