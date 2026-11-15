//! A deliberately small JSON reader for OAuth token responses.
//!
//! The crate has no approved JSON dependency (see `docs/DECISIONS.md`, human
//! approvals #4). Token endpoint responses from Google, Microsoft and Dropbox
//! are flat objects with string/number members, so this module accepts exactly
//! that shape and rejects everything else. It never retains the input, never
//! quotes input back in an error, and bounds every allocation.

use std::collections::BTreeMap;

/// The largest response body this reader accepts. Token responses are far
/// smaller; the bound keeps a hostile endpoint from forcing a large allocation.
pub(crate) const MAX_DOCUMENT_BYTES: usize = 64 * 1024;
const MAX_STRING_BYTES: usize = 16 * 1024;
const MAX_KEYS: usize = 64;
const MAX_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    String(String),
    Number(f64),
    Bool(bool),
    Null,
    /// A nested object or array. OAuth token responses have none; the reader
    /// skips it without retaining it.
    Skipped,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Object {
    values: BTreeMap<String, Value>,
}

impl Object {
    pub(crate) fn contains(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    pub(crate) fn get_str(&self, key: &str) -> Option<&str> {
        match self.values.get(key) {
            Some(Value::String(value)) => Some(value),
            _ => None,
        }
    }

    /// A non-negative integer that fits exactly in a `u64` (`expires_in`).
    pub(crate) fn get_u64(&self, key: &str) -> Option<u64> {
        match self.values.get(key) {
            Some(Value::Number(number))
                if number.is_finite()
                    && *number >= 0.0
                    && number.fract() == 0.0
                    && *number <= 9_007_199_254_740_992.0 =>
            {
                Some(*number as u64)
            }
            _ => None,
        }
    }

    fn insert(&mut self, key: String, value: Value) -> Result<(), JsonError> {
        if !self.values.contains_key(&key) && self.values.len() >= MAX_KEYS {
            return Err(JsonError::TooManyKeys);
        }
        if self.values.insert(key, value).is_some() {
            return Err(JsonError::DuplicateKey);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JsonError {
    Empty,
    TooLarge,
    Syntax,
    InvalidString,
    DuplicateKey,
    TooManyKeys,
}

pub(crate) fn parse_flat_object(input: &str) -> Result<Object, JsonError> {
    if input.len() > MAX_DOCUMENT_BYTES {
        return Err(JsonError::TooLarge);
    }
    let mut parser = Parser {
        bytes: input.as_bytes(),
        position: 0,
    };
    parser.skip_whitespace();
    if parser.at_end() {
        return Err(JsonError::Empty);
    }
    if parser.peek() != Some(b'{') {
        return Err(JsonError::Syntax);
    }
    parser.position += 1;

    let mut object = Object::default();
    parser.skip_whitespace();
    if parser.peek() == Some(b'}') {
        parser.position += 1;
        parser.finish()?;
        return Ok(object);
    }

    loop {
        parser.skip_whitespace();
        let key = parser.parse_string()?;
        parser.skip_whitespace();
        parser.expect(b':')?;
        parser.skip_whitespace();
        let value = parser.parse_value(1)?;
        object.insert(key, value)?;
        parser.skip_whitespace();
        match parser.next() {
            Some(b',') => continue,
            Some(b'}') => break,
            _ => return Err(JsonError::Syntax),
        }
    }
    parser.finish()?;
    Ok(object)
}

struct Parser<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl Parser<'_> {
    fn at_end(&self) -> bool {
        self.position >= self.bytes.len()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.position += 1;
        Some(byte)
    }

    fn expect(&mut self, expected: u8) -> Result<(), JsonError> {
        if self.next() == Some(expected) {
            Ok(())
        } else {
            Err(JsonError::Syntax)
        }
    }

    fn expect_keyword(&mut self, keyword: &str) -> Result<(), JsonError> {
        for expected in keyword.bytes() {
            if self.next() != Some(expected) {
                return Err(JsonError::Syntax);
            }
        }
        Ok(())
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.position += 1;
        }
    }

    fn finish(&mut self) -> Result<(), JsonError> {
        self.skip_whitespace();
        if self.at_end() {
            Ok(())
        } else {
            Err(JsonError::Syntax)
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<Value, JsonError> {
        match self.peek().ok_or(JsonError::Syntax)? {
            b'{' | b'[' => {
                self.skip_container(depth + 1)?;
                Ok(Value::Skipped)
            }
            b'"' => Ok(Value::String(self.parse_string()?)),
            b't' => {
                self.position += 1;
                self.expect_keyword("rue")?;
                Ok(Value::Bool(true))
            }
            b'f' => {
                self.position += 1;
                self.expect_keyword("alse")?;
                Ok(Value::Bool(false))
            }
            b'n' => {
                self.position += 1;
                self.expect_keyword("ull")?;
                Ok(Value::Null)
            }
            b'-' | b'0'..=b'9' => Ok(Value::Number(self.parse_number()?)),
            _ => Err(JsonError::Syntax),
        }
    }

    fn skip_container(&mut self, depth: usize) -> Result<(), JsonError> {
        if depth > MAX_DEPTH {
            return Err(JsonError::Syntax);
        }
        match self.next() {
            Some(b'{') => {
                self.skip_whitespace();
                if self.peek() == Some(b'}') {
                    self.position += 1;
                    return Ok(());
                }
                loop {
                    self.skip_whitespace();
                    self.parse_string()?;
                    self.skip_whitespace();
                    self.expect(b':')?;
                    self.skip_whitespace();
                    self.parse_value(depth + 1)?;
                    self.skip_whitespace();
                    match self.next() {
                        Some(b',') => continue,
                        Some(b'}') => return Ok(()),
                        _ => return Err(JsonError::Syntax),
                    }
                }
            }
            Some(b'[') => {
                self.skip_whitespace();
                if self.peek() == Some(b']') {
                    self.position += 1;
                    return Ok(());
                }
                loop {
                    self.skip_whitespace();
                    self.parse_value(depth + 1)?;
                    self.skip_whitespace();
                    match self.next() {
                        Some(b',') => continue,
                        Some(b']') => return Ok(()),
                        _ => return Err(JsonError::Syntax),
                    }
                }
            }
            _ => Err(JsonError::Syntax),
        }
    }

    fn parse_string(&mut self) -> Result<String, JsonError> {
        self.expect(b'"')?;
        let mut value = String::new();
        loop {
            match self.next().ok_or(JsonError::Syntax)? {
                b'"' => return Ok(value),
                b'\\' => {
                    let escape = self.next().ok_or(JsonError::Syntax)?;
                    match escape {
                        b'"' => value.push('"'),
                        b'\\' => value.push('\\'),
                        b'/' => value.push('/'),
                        b'b' => value.push('\u{8}'),
                        b'f' => value.push('\u{c}'),
                        b'n' => value.push('\n'),
                        b'r' => value.push('\r'),
                        b't' => value.push('\t'),
                        b'u' => value.push(self.parse_unicode_escape()?),
                        _ => return Err(JsonError::InvalidString),
                    }
                }
                control @ 0x00..=0x1f => {
                    let _ = control;
                    return Err(JsonError::InvalidString);
                }
                ascii @ 0x20..=0x7f => value.push(ascii as char),
                lead => {
                    let length = utf8_length(lead).ok_or(JsonError::InvalidString)?;
                    let start = self.position - 1;
                    let end = start + length;
                    let bytes = self.bytes.get(start..end).ok_or(JsonError::InvalidString)?;
                    let text = std::str::from_utf8(bytes).map_err(|_| JsonError::InvalidString)?;
                    value.push_str(text);
                    self.position = end;
                }
            }
            if value.len() > MAX_STRING_BYTES {
                return Err(JsonError::TooLarge);
            }
        }
    }

    fn parse_unicode_escape(&mut self) -> Result<char, JsonError> {
        let high = self.parse_hex4()?;
        if (0xd800..=0xdbff).contains(&high) {
            if self.next() != Some(b'\\') || self.next() != Some(b'u') {
                return Err(JsonError::InvalidString);
            }
            let low = self.parse_hex4()?;
            if !(0xdc00..=0xdfff).contains(&low) {
                return Err(JsonError::InvalidString);
            }
            let code = 0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00);
            char::from_u32(code).ok_or(JsonError::InvalidString)
        } else if (0xdc00..=0xdfff).contains(&high) {
            Err(JsonError::InvalidString)
        } else {
            char::from_u32(high).ok_or(JsonError::InvalidString)
        }
    }

    fn parse_hex4(&mut self) -> Result<u32, JsonError> {
        let mut value = 0u32;
        for _ in 0..4 {
            let digit = self.next().ok_or(JsonError::Syntax)?;
            let nibble = match digit {
                b'0'..=b'9' => u32::from(digit - b'0'),
                b'a'..=b'f' => u32::from(digit - b'a' + 10),
                b'A'..=b'F' => u32::from(digit - b'A' + 10),
                _ => return Err(JsonError::InvalidString),
            };
            value = value * 16 + nibble;
        }
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<f64, JsonError> {
        let start = self.position;
        if self.peek() == Some(b'-') {
            self.position += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.position += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(JsonError::Syntax);
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.position += 1;
                }
            }
            _ => return Err(JsonError::Syntax),
        }
        if self.peek() == Some(b'.') {
            self.position += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(JsonError::Syntax);
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.position += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.position += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.position += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(JsonError::Syntax);
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.position += 1;
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.position])
            .map_err(|_| JsonError::Syntax)?;
        let number: f64 = text.parse().map_err(|_| JsonError::Syntax)?;
        if number.is_finite() {
            Ok(number)
        } else {
            Err(JsonError::Syntax)
        }
    }
}

fn utf8_length(lead: u8) -> Option<usize> {
    match lead {
        0x00..=0x7f => Some(1),
        0xc2..=0xdf => Some(2),
        0xe0..=0xef => Some(3),
        0xf0..=0xf4 => Some(4),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SENTINEL: &str = "sentinel-json-3f9a";

    #[test]
    fn reads_a_flat_token_response() {
        let object = parse_flat_object(
            r#"{
                "access_token": "token-value",
                "token_type": "Bearer",
                "expires_in": 3599,
                "scope": "drive.readonly",
                "refresh_token": "refresh-value",
                "nested": {"ignored": true},
                "list": [1, 2, {"deep": null}],
                "exact": 1.5,
                "negative": -2,
                "flag": false,
                "nothing": null
            }"#,
        )
        .unwrap();
        assert_eq!(object.get_str("access_token"), Some("token-value"));
        assert_eq!(object.get_str("token_type"), Some("Bearer"));
        assert_eq!(object.get_u64("expires_in"), Some(3599));
        assert_eq!(object.get_u64("exact"), None);
        assert_eq!(object.get_u64("negative"), None);
        assert_eq!(object.get_str("nested"), None);
        assert_eq!(object.get_str("flag"), None);
    }

    #[test]
    fn handles_escapes_and_surrogate_pairs() {
        let object = parse_flat_object(
            r#"{"a":"quote\" slash\/ back\\ tab\t unicode\u00e9 pair\uD83D\uDE00"}"#,
        )
        .unwrap();
        assert_eq!(
            object.get_str("a"),
            Some("quote\" slash/ back\\ tab\t unicode\u{e9} pair\u{1f600}")
        );
    }

    #[test]
    fn rejects_malformed_documents() {
        for bad in [
            "",
            "[]",
            r#"{"a":1"#,
            r#"{"a":01}"#,
            r#"{"a":1,}"#,
            r#"{"a":tru}"#,
            r#"{"a":"unterminated}"#,
            r#"{"a":"line
break"}"#,
            r#"{"a":1}{"b":2}"#,
            r#"{"a":1,"a":2}"#,
            r#"{"a":1,}"#,
        ] {
            assert!(
                parse_flat_object(bad).is_err(),
                "accepted malformed document {bad:?}"
            );
        }
        assert_eq!(parse_flat_object(""), Err(JsonError::Empty));
        assert_eq!(
            parse_flat_object(r#"{"a":1,"a":2}"#),
            Err(JsonError::DuplicateKey)
        );
    }

    #[test]
    fn rejects_oversized_documents_and_strings() {
        let huge = format!(r#"{{"a":"{}"}}"#, "x".repeat(MAX_DOCUMENT_BYTES));
        assert_eq!(parse_flat_object(&huge), Err(JsonError::TooLarge));

        let long_value = format!(r#"{{"a":"{}"}}"#, "x".repeat(MAX_STRING_BYTES + 1));
        assert_eq!(parse_flat_object(&long_value), Err(JsonError::TooLarge));
    }

    #[test]
    fn rejects_too_many_keys() {
        let many = (0..=MAX_KEYS)
            .map(|index| format!("\"k{index}\":1"))
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(
            parse_flat_object(&format!("{{{many}}}")),
            Err(JsonError::TooManyKeys)
        );
    }

    #[test]
    fn errors_do_not_retain_input() {
        let document = format!(r#"{{"access_token":"{SENTINEL}",}}"#);
        let error = parse_flat_object(&document).unwrap_err();
        assert!(!format!("{error:?}").contains(SENTINEL));
    }

    #[test]
    fn numbers_parse_and_reject_non_finite() {
        let object = parse_flat_object(r#"{"a":1e3,"b":-0,"c":1e999}"#);
        // 1e999 is not finite, so the document is rejected as a whole.
        assert_eq!(object, Err(JsonError::Syntax));
        let object = parse_flat_object(r#"{"a":1e3,"b":3600,"c":0}"#).unwrap();
        assert_eq!(object.get_u64("a"), Some(1000));
        assert_eq!(object.get_u64("b"), Some(3600));
        assert_eq!(object.get_u64("c"), Some(0));
    }
}
