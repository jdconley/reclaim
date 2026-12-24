//! A minimal JSON value type with a parser and a writer, built without any crate.
//!
//! This is intentionally small: `reclaim` only needs to (a) read the straightforward JSON that
//! `xcrun simctl ... -j` emits, and (b) write its own `--json` output for known, fixed shapes.
//! It is not a general-purpose, spec-complete JSON library (no `\uXXXX` escape decoding beyond
//! the common cases, no arbitrary-precision numbers): both of those are outside what this tool
//! needs, and pretending otherwise would just be unverified surface area.

use std::collections::BTreeMap;
use std::fmt::Write as _;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Value>),
    /// `BTreeMap` rather than `HashMap` so that writing a `Value` back out is deterministic,
    /// which matters for reproducible `--json` output and for simple test assertions.
    Object(BTreeMap<String, Value>),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&BTreeMap<String, Value>> {
        match self {
            Value::Object(map) => Some(map),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_object().and_then(|map| map.get(key))
    }

    /// Render this value as compact JSON text.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        write_value(self, &mut out);
        out
    }
}

fn write_value(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if n.fract() == 0.0 && n.is_finite() && n.abs() < 1e15 {
                let _ = write!(out, "{}", *n as i64);
            } else {
                let _ = write!(out, "{n}");
            }
        }
        Value::String(s) => write_json_string(s, out),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (i, (key, val)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json_string(key, out);
                out.push(':');
                write_value(val, out);
            }
            out.push('}');
        }
    }
}

fn write_json_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Parse a complete JSON document. Returns `Err` with a short human-readable reason on malformed
/// input rather than panicking: parser input always comes from an external tool's output, which
/// this crate must never trust blindly.
pub fn parse(input: &str) -> Result<Value, String> {
    let mut parser = Parser {
        chars: input.char_indices().peekable(),
        input,
    };
    parser.skip_whitespace();
    let value = parser.parse_value()?;
    parser.skip_whitespace();
    if parser.chars.peek().is_some() {
        return Err("trailing characters after JSON value".to_string());
    }
    Ok(value)
}

struct Parser<'a> {
    chars: std::iter::Peekable<std::str::CharIndices<'a>>,
    input: &'a str,
}

impl<'a> Parser<'a> {
    fn skip_whitespace(&mut self) {
        while let Some(&(_, c)) = self.chars.peek() {
            if c.is_whitespace() {
                self.chars.next();
            } else {
                break;
            }
        }
    }

    fn peek_char(&mut self) -> Option<char> {
        self.chars.peek().map(|&(_, c)| c)
    }

    fn expect(&mut self, expected: char) -> Result<(), String> {
        match self.chars.next() {
            Some((_, c)) if c == expected => Ok(()),
            Some((_, c)) => Err(format!("expected '{expected}', found '{c}'")),
            None => Err(format!("expected '{expected}', found end of input")),
        }
    }

    fn parse_value(&mut self) -> Result<Value, String> {
        self.skip_whitespace();
        match self.peek_char() {
            Some('{') => self.parse_object(),
            Some('[') => self.parse_array(),
            Some('"') => self.parse_string().map(Value::String),
            Some('t') | Some('f') => self.parse_bool(),
            Some('n') => self.parse_null(),
            Some(c) if c == '-' || c.is_ascii_digit() => self.parse_number(),
            Some(c) => Err(format!("unexpected character '{c}'")),
            None => Err("unexpected end of input".to_string()),
        }
    }

    fn parse_object(&mut self) -> Result<Value, String> {
        self.expect('{')?;
        let mut map = BTreeMap::new();
        self.skip_whitespace();
        if self.peek_char() == Some('}') {
            self.chars.next();
            return Ok(Value::Object(map));
        }
        loop {
            self.skip_whitespace();
            let key = self.parse_string()?;
            self.skip_whitespace();
            self.expect(':')?;
            let value = self.parse_value()?;
            map.insert(key, value);
            self.skip_whitespace();
            match self.chars.next() {
                Some((_, ',')) => continue,
                Some((_, '}')) => break,
                Some((_, c)) => return Err(format!("expected ',' or '}}', found '{c}'")),
                None => return Err("unterminated object".to_string()),
            }
        }
        Ok(Value::Object(map))
    }

    fn parse_array(&mut self) -> Result<Value, String> {
        self.expect('[')?;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek_char() == Some(']') {
            self.chars.next();
            return Ok(Value::Array(items));
        }
        loop {
            let value = self.parse_value()?;
            items.push(value);
            self.skip_whitespace();
            match self.chars.next() {
                Some((_, ',')) => continue,
                Some((_, ']')) => break,
                Some((_, c)) => return Err(format!("expected ',' or ']', found '{c}'")),
                None => return Err("unterminated array".to_string()),
            }
        }
        Ok(Value::Array(items))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.expect('"')?;
        let mut result = String::new();
        loop {
            match self.chars.next() {
                Some((_, '"')) => return Ok(result),
                Some((_, '\\')) => match self.chars.next() {
                    Some((_, '"')) => result.push('"'),
                    Some((_, '\\')) => result.push('\\'),
                    Some((_, '/')) => result.push('/'),
                    Some((_, 'n')) => result.push('\n'),
                    Some((_, 't')) => result.push('\t'),
                    Some((_, 'r')) => result.push('\r'),
                    Some((_, 'b')) => result.push('\u{0008}'),
                    Some((_, 'f')) => result.push('\u{000C}'),
                    Some((_, 'u')) => {
                        let code = self.read_hex4()?;
                        if let Some(c) = char::from_u32(code) {
                            result.push(c);
                        }
                    }
                    Some((_, other)) => return Err(format!("invalid escape '\\{other}'")),
                    None => return Err("unterminated escape".to_string()),
                },
                Some((_, c)) => result.push(c),
                None => return Err("unterminated string".to_string()),
            }
        }
    }

    fn read_hex4(&mut self) -> Result<u32, String> {
        let mut value = 0u32;
        for _ in 0..4 {
            let (_, c) = self.chars.next().ok_or("unterminated unicode escape")?;
            let digit = c.to_digit(16).ok_or("invalid unicode escape")?;
            value = value * 16 + digit;
        }
        Ok(value)
    }

    fn parse_bool(&mut self) -> Result<Value, String> {
        if self.input[self.current_offset()..].starts_with("true") {
            self.advance_by(4);
            Ok(Value::Bool(true))
        } else if self.input[self.current_offset()..].starts_with("false") {
            self.advance_by(5);
            Ok(Value::Bool(false))
        } else {
            Err("invalid literal".to_string())
        }
    }

    fn parse_null(&mut self) -> Result<Value, String> {
        if self.input[self.current_offset()..].starts_with("null") {
            self.advance_by(4);
            Ok(Value::Null)
        } else {
            Err("invalid literal".to_string())
        }
    }

    fn parse_number(&mut self) -> Result<Value, String> {
        let start = self.current_offset();
        if self.peek_char() == Some('-') {
            self.chars.next();
        }
        while matches!(self.peek_char(), Some(c) if c.is_ascii_digit()) {
            self.chars.next();
        }
        if self.peek_char() == Some('.') {
            self.chars.next();
            while matches!(self.peek_char(), Some(c) if c.is_ascii_digit()) {
                self.chars.next();
            }
        }
        if matches!(self.peek_char(), Some('e') | Some('E')) {
            self.chars.next();
            if matches!(self.peek_char(), Some('+') | Some('-')) {
                self.chars.next();
            }
            while matches!(self.peek_char(), Some(c) if c.is_ascii_digit()) {
                self.chars.next();
            }
        }
        let end = self.current_offset();
        self.input[start..end]
            .parse::<f64>()
            .map(Value::Number)
            .map_err(|_| "invalid number".to_string())
    }

    fn current_offset(&mut self) -> usize {
        self.chars
            .peek()
            .map(|&(i, _)| i)
            .unwrap_or(self.input.len())
    }

    fn advance_by(&mut self, n: usize) {
        for _ in 0..n {
            self.chars.next();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scalars() {
        assert_eq!(parse("null").unwrap(), Value::Null);
        assert_eq!(parse("true").unwrap(), Value::Bool(true));
        assert_eq!(parse("false").unwrap(), Value::Bool(false));
        assert_eq!(parse("42").unwrap(), Value::Number(42.0));
        assert_eq!(parse("-3.5").unwrap(), Value::Number(-3.5));
        assert_eq!(parse("\"hi\"").unwrap(), Value::String("hi".to_string()));
    }

    #[test]
    fn parses_nested_structure() {
        let text = r#"{"a": [1, 2, {"b": "c"}], "d": null}"#;
        let value = parse(text).unwrap();
        let obj = value.as_object().unwrap();
        let a = obj.get("a").unwrap().as_array().unwrap();
        assert_eq!(a.len(), 3);
        assert_eq!(a[2].get("b").unwrap().as_str().unwrap(), "c");
        assert_eq!(obj.get("d").unwrap(), &Value::Null);
    }

    #[test]
    fn parses_escaped_strings() {
        let value = parse(r#""line\nbreak \"quoted\" \u0041""#).unwrap();
        assert_eq!(value, Value::String("line\nbreak \"quoted\" A".to_string()));
    }

    #[test]
    fn rejects_malformed_input() {
        assert!(parse("{").is_err());
        assert!(parse("[1,").is_err());
        assert!(parse("tru").is_err());
        assert!(parse("").is_err());
    }

    #[test]
    fn round_trips_through_write() {
        let mut map = BTreeMap::new();
        map.insert("name".to_string(), Value::String("reclaim".to_string()));
        map.insert("bytes".to_string(), Value::Number(12345.0));
        map.insert("safe".to_string(), Value::Bool(true));
        let value = Value::Object(map);

        let text = value.to_json();
        let parsed = parse(&text).unwrap();
        assert_eq!(parsed, value);
    }

    #[test]
    fn resembles_simctl_device_list_shape() {
        let text = r#"{
            "devices": {
                "com.apple.CoreSimulator.SimRuntime.iOS-26-2": [
                    {"name": "iPhone 17", "state": "Shutdown", "udid": "ABCD-1234"}
                ]
            }
        }"#;
        let value = parse(text).unwrap();
        let devices = value.get("devices").unwrap().as_object().unwrap();
        let (_, list) = devices.iter().next().unwrap();
        let first = &list.as_array().unwrap()[0];
        assert_eq!(first.get("state").unwrap().as_str().unwrap(), "Shutdown");
    }
}
