use std::fmt::Write as _;

use crate::error::CoreError;
use crate::model::{
    RawSample, SessionInput, SessionResult, MAX_ELAPSED_MS, MAX_REPLAY_BYTES, MAX_SAMPLES,
    MIN_SAMPLES, SCHEMA_VERSION,
};

/// Maximum length of a canonical decimal `u64` string (`18446744073709551615`).
const MAX_U64_DIGITS: usize = 20;

/// Strictly parses a v1 replay JSON document without panicking or allocating unbounded memory.
pub fn parse_session_input(bytes: &[u8]) -> Result<SessionInput, CoreError> {
    if bytes.len() > MAX_REPLAY_BYTES {
        return Err(CoreError::InputTooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| CoreError::InvalidJson)?;
    if text.starts_with('\u{feff}') {
        return Err(CoreError::InvalidJson);
    }

    let mut parser = Parser::new(text);
    parser.skip_ws();
    let input = parser.parse_root_object()?;
    parser.skip_ws();
    if !parser.is_eof() {
        return Err(CoreError::InvalidJson);
    }
    Ok(input)
}

/// Serializes a validated v1 session result as one compact JSON object ending in `\n`.
pub fn serialize_session_result(result: &SessionResult) -> String {
    let capacity = result.samples.len().saturating_mul(48).saturating_add(160);
    let mut out = String::with_capacity(capacity);
    out.push_str("{\"version\":");
    let _ = write!(out, "{}", result.version);
    out.push_str(",\"samples\":[");
    for (idx, sample) in result.samples.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str("{\"elapsed_ms\":");
        let _ = write!(out, "{}", sample.elapsed_ms);
        out.push_str(",\"available_bytes\":");
        match sample.available_bytes {
            Some(bytes) => {
                out.push('"');
                let _ = write!(out, "{bytes}");
                out.push('"');
            }
            None => out.push_str("null"),
        }
        out.push('}');
    }
    out.push_str("],\"summary\":{\"peak_bytes\":\"");
    let _ = write!(out, "{}", result.summary.peak_bytes);
    out.push_str("\",\"peak_at_ms\":");
    let _ = write!(out, "{}", result.summary.peak_at_ms);
    out.push_str(",\"net_bytes\":");
    match result.summary.net_bytes {
        Some(net) => {
            out.push('"');
            let _ = write!(out, "{net}");
            out.push('"');
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"returned_bytes\":");
    match result.summary.returned_bytes {
        Some(returned) => {
            out.push('"');
            let _ = write!(out, "{returned}");
            out.push('"');
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"incomplete\":");
    out.push_str(if result.summary.incomplete {
        "true"
    } else {
        "false"
    });
    out.push_str("}}\n");
    out
}

/// Validates a canonical unsigned decimal string in `0..=u64::MAX`.
pub fn parse_canonical_u64(raw: &str, err: CoreError) -> Result<u64, CoreError> {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_U64_DIGITS {
        return Err(err);
    }
    if bytes.len() > 1 && bytes[0] == b'0' {
        return Err(err);
    }
    let mut acc: u64 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return Err(err);
        }
        acc = acc
            .checked_mul(10)
            .and_then(|v| v.checked_add(u64::from(b - b'0')))
            .ok_or(err)?;
    }
    Ok(acc)
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Result<u8, CoreError> {
        let b = self.peek().ok_or(CoreError::InvalidJson)?;
        self.pos += 1;
        Ok(b)
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), CoreError> {
        if self.next_byte()? == expected {
            Ok(())
        } else {
            Err(CoreError::InvalidJson)
        }
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_root_object(&mut self) -> Result<SessionInput, CoreError> {
        self.expect_byte(b'{')?;
        self.skip_ws();
        if self.peek() == Some(b'}') {
            return Err(CoreError::InvalidSchema);
        }

        let mut version: Option<u64> = None;
        let mut samples: Option<Vec<RawSample>> = None;

        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            self.expect_byte(b':')?;
            self.skip_ws();

            match key.as_str() {
                "version" => {
                    if version.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    let v = self.parse_u64_json_number(CoreError::InvalidSchema)?;
                    if v != SCHEMA_VERSION {
                        return Err(CoreError::InvalidSchema);
                    }
                    version = Some(v);
                }
                "samples" => {
                    if samples.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    samples = Some(self.parse_samples_array()?);
                }
                _ => return Err(CoreError::InvalidSchema),
            }

            self.skip_ws();
            match self.next_byte()? {
                b',' => continue,
                b'}' => break,
                _ => return Err(CoreError::InvalidJson),
            }
        }

        let version = version.ok_or(CoreError::InvalidSchema)?;
        let samples = samples.ok_or(CoreError::InvalidSchema)?;
        Ok(SessionInput { version, samples })
    }

    fn parse_samples_array(&mut self) -> Result<Vec<RawSample>, CoreError> {
        if self.peek() != Some(b'[') {
            return Err(CoreError::InvalidSchema);
        }
        self.pos += 1;
        self.skip_ws();
        if self.peek() == Some(b']') {
            return Err(CoreError::InvalidSchema);
        }

        let mut samples = Vec::new();
        loop {
            if samples.len() >= MAX_SAMPLES {
                return Err(CoreError::InvalidSchema);
            }
            self.skip_ws();
            samples.push(self.parse_sample_object()?);
            self.skip_ws();
            match self.next_byte()? {
                b',' => {
                    self.skip_ws();
                    if self.peek() == Some(b']') {
                        return Err(CoreError::InvalidJson);
                    }
                    continue;
                }
                b']' => break,
                _ => return Err(CoreError::InvalidJson),
            }
        }

        if samples.len() < MIN_SAMPLES {
            return Err(CoreError::InvalidSchema);
        }
        Ok(samples)
    }

    fn parse_sample_object(&mut self) -> Result<RawSample, CoreError> {
        if self.peek() != Some(b'{') {
            return Err(CoreError::InvalidSchema);
        }
        self.pos += 1;
        self.skip_ws();
        if self.peek() == Some(b'}') {
            return Err(CoreError::InvalidSchema);
        }

        let mut elapsed_ms: Option<u64> = None;
        let mut available_bytes: Option<Option<u64>> = None;

        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            self.expect_byte(b':')?;
            self.skip_ws();

            match key.as_str() {
                "elapsed_ms" => {
                    if elapsed_ms.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    let ms = self.parse_u64_json_number(CoreError::InvalidTimestamp)?;
                    if ms > MAX_ELAPSED_MS {
                        return Err(CoreError::InvalidTimestamp);
                    }
                    elapsed_ms = Some(ms);
                }
                "available_bytes" => {
                    if available_bytes.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    available_bytes = Some(self.parse_nullable_bytes()?);
                }
                _ => return Err(CoreError::InvalidSchema),
            }

            self.skip_ws();
            match self.next_byte()? {
                b',' => continue,
                b'}' => break,
                _ => return Err(CoreError::InvalidJson),
            }
        }

        let elapsed_ms = elapsed_ms.ok_or(CoreError::InvalidSchema)?;
        let available_bytes = available_bytes.ok_or(CoreError::InvalidSchema)?;
        Ok(RawSample {
            elapsed_ms,
            available_bytes,
        })
    }

    fn parse_nullable_bytes(&mut self) -> Result<Option<u64>, CoreError> {
        match self.peek() {
            Some(b'n') => {
                self.consume_literal(b"null")?;
                Ok(None)
            }
            Some(b'"') => {
                let raw = self.parse_string()?;
                let value = parse_canonical_u64(&raw, CoreError::InvalidBytes)?;
                Ok(Some(value))
            }
            Some(_) => Err(CoreError::InvalidBytes),
            None => Err(CoreError::InvalidJson),
        }
    }

    fn consume_literal(&mut self, literal: &[u8]) -> Result<(), CoreError> {
        if self.bytes.get(self.pos..self.pos + literal.len()) == Some(literal) {
            self.pos += literal.len();
            Ok(())
        } else {
            Err(CoreError::InvalidJson)
        }
    }

    fn parse_u64_json_number(&mut self, value_err: CoreError) -> Result<u64, CoreError> {
        let first = self.peek().ok_or(CoreError::InvalidJson)?;
        if first != b'-' && !first.is_ascii_digit() {
            return Err(value_err);
        }
        let token = self.read_number_token()?;
        parse_canonical_u64(token, value_err)
    }

    /// Reads one syntactically valid RFC 8259 JSON number token.
    fn read_number_token(&mut self) -> Result<&'a str, CoreError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
            }
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(CoreError::InvalidJson),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let frac_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == frac_start {
                return Err(CoreError::InvalidJson);
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return Err(CoreError::InvalidJson);
            }
        }
        match self.peek() {
            None | Some(b' ' | b'\t' | b'\n' | b'\r' | b',' | b'}' | b']') => {
                Ok(&self.src[start..self.pos])
            }
            Some(_) => Err(CoreError::InvalidJson),
        }
    }

    fn parse_string(&mut self) -> Result<String, CoreError> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        let mut chunk_start = self.pos;

        while let Some(b) = self.peek() {
            match b {
                b'"' => {
                    out.push_str(&self.src[chunk_start..self.pos]);
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    out.push_str(&self.src[chunk_start..self.pos]);
                    self.pos += 1;
                    let esc = self.next_byte()?;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let ch = self.parse_unicode_escape()?;
                            out.push(ch);
                        }
                        _ => return Err(CoreError::InvalidJson),
                    }
                    chunk_start = self.pos;
                }
                0x00..=0x1f => return Err(CoreError::InvalidJson),
                _ => {
                    self.pos += 1;
                }
            }
        }
        Err(CoreError::InvalidJson)
    }

    fn parse_unicode_escape(&mut self) -> Result<char, CoreError> {
        let first = self.parse_hex4()?;
        if (0xD800..=0xDBFF).contains(&first) {
            if self.next_byte()? != b'\\' || self.next_byte()? != b'u' {
                return Err(CoreError::InvalidJson);
            }
            let second = self.parse_hex4()?;
            if !(0xDC00..=0xDFFF).contains(&second) {
                return Err(CoreError::InvalidJson);
            }
            let combined =
                0x10000 + ((u32::from(first) - 0xD800) << 10) + (u32::from(second) - 0xDC00);
            char::from_u32(combined).ok_or(CoreError::InvalidJson)
        } else if (0xDC00..=0xDFFF).contains(&first) {
            Err(CoreError::InvalidJson)
        } else {
            char::from_u32(u32::from(first)).ok_or(CoreError::InvalidJson)
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, CoreError> {
        let mut value: u16 = 0;
        for _ in 0..4 {
            let b = self.next_byte()?;
            let digit = match b {
                b'0'..=b'9' => u16::from(b - b'0'),
                b'a'..=b'f' => u16::from(b - b'a') + 10,
                b'A'..=b'F' => u16::from(b - b'A') + 10,
                _ => return Err(CoreError::InvalidJson),
            };
            value = (value << 4) | digit;
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::measure::compute_session;

    #[test]
    fn parses_and_round_trips_valid_v1_session() {
        let raw = r#"{"version":1,"samples":[{"elapsed_ms":0,"available_bytes":"40"},{"elapsed_ms":1000,"available_bytes":null},{"elapsed_ms":2000,"available_bytes":"42"}]}"#;
        let parsed = parse_session_input(raw.as_bytes()).unwrap();
        let result = compute_session(parsed).unwrap();
        let json = serialize_session_result(&result);
        assert_eq!(
            json,
            "{\"version\":1,\"samples\":[{\"elapsed_ms\":0,\"available_bytes\":\"40\"},{\"elapsed_ms\":1000,\"available_bytes\":null},{\"elapsed_ms\":2000,\"available_bytes\":\"42\"}],\"summary\":{\"peak_bytes\":\"0\",\"peak_at_ms\":0,\"net_bytes\":\"-2\",\"returned_bytes\":\"2\",\"incomplete\":true}}\n"
        );
    }

    #[test]
    fn rejects_bom_duplicate_keys_unknown_fields_and_trailing_data() {
        let bom = b"\xef\xbb\xbf{\"version\":1,\"samples\":[{\"elapsed_ms\":0,\"available_bytes\":\"1\"},{\"elapsed_ms\":1,\"available_bytes\":\"1\"}]}";
        assert_eq!(parse_session_input(bom), Err(CoreError::InvalidJson));

        let dup_root = br#"{"version":1,"version":1,"samples":[{"elapsed_ms":0,"available_bytes":"1"},{"elapsed_ms":1,"available_bytes":"1"}]}"#;
        assert_eq!(parse_session_input(dup_root), Err(CoreError::InvalidSchema));

        let dup_escaped = br#"{"version":1,"\u0076ersion":1,"samples":[{"elapsed_ms":0,"available_bytes":"1"},{"elapsed_ms":1,"available_bytes":"1"}]}"#;
        assert_eq!(
            parse_session_input(dup_escaped),
            Err(CoreError::InvalidSchema)
        );

        let extra_root = br#"{"version":1,"drive":"C:","samples":[{"elapsed_ms":0,"available_bytes":"1"},{"elapsed_ms":1,"available_bytes":"1"}]}"#;
        assert_eq!(
            parse_session_input(extra_root),
            Err(CoreError::InvalidSchema)
        );

        let extra_sample = br#"{"version":1,"samples":[{"elapsed_ms":0,"available_bytes":"1","note":"x"},{"elapsed_ms":1,"available_bytes":"1"}]}"#;
        assert_eq!(
            parse_session_input(extra_sample),
            Err(CoreError::InvalidSchema)
        );

        let trailing = br#"{"version":1,"samples":[{"elapsed_ms":0,"available_bytes":"1"},{"elapsed_ms":1,"available_bytes":"1"}]} true"#;
        assert_eq!(parse_session_input(trailing), Err(CoreError::InvalidJson));

        let trailing_comma = br#"{"version":1,"samples":[{"elapsed_ms":0,"available_bytes":"1"},{"elapsed_ms":1,"available_bytes":"1"},]}"#;
        assert_eq!(
            parse_session_input(trailing_comma),
            Err(CoreError::InvalidJson)
        );
    }

    #[test]
    fn rejects_malformed_numbers_byte_strings_and_control_chars() {
        for bad_bytes in [
            "\"\"",
            "\" 10\"",
            "\"10 \"",
            "\"+10\"",
            "\"-1\"",
            "\"00\"",
            "\"01\"",
            "\"1.0\"",
            "\"4e1\"",
            "\"18446744073709551616\"",
            "40",
            "true",
        ] {
            let doc = format!(
                "{{\"version\":1,\"samples\":[{{\"elapsed_ms\":0,\"available_bytes\":{bad_bytes}}},{{\"elapsed_ms\":1,\"available_bytes\":\"10\"}}]}}"
            );
            assert_eq!(
                parse_session_input(doc.as_bytes()),
                Err(CoreError::InvalidBytes),
                "expected InvalidBytes for {bad_bytes}"
            );
        }

        for bad_ms in ["-0", "-1", "1.0", "1e3", "9007199254740992", "\"1\""] {
            let doc = format!(
                "{{\"version\":1,\"samples\":[{{\"elapsed_ms\":0,\"available_bytes\":\"10\"}},{{\"elapsed_ms\":{bad_ms},\"available_bytes\":\"10\"}}]}}"
            );
            assert!(parse_session_input(doc.as_bytes()).is_err());
        }

        let leading_zero = br#"{"version":1,"samples":[{"elapsed_ms":0,"available_bytes":"10"},{"elapsed_ms":01,"available_bytes":"10"}]}"#;
        assert_eq!(
            parse_session_input(leading_zero),
            Err(CoreError::InvalidJson)
        );

        let bad_version = br#"{"version":1.0,"samples":[{"elapsed_ms":0,"available_bytes":"10"},{"elapsed_ms":1,"available_bytes":"10"}]}"#;
        assert_eq!(
            parse_session_input(bad_version),
            Err(CoreError::InvalidSchema)
        );

        let bad_surrogate = br#"{"version":1,"\uD800":1,"samples":[{"elapsed_ms":0,"available_bytes":"10"},{"elapsed_ms":1,"available_bytes":"10"}]}"#;
        assert_eq!(
            parse_session_input(bad_surrogate),
            Err(CoreError::InvalidJson)
        );
    }

    #[test]
    fn enforces_2_mib_size_limit_and_10000_sample_limit() {
        let oversized = vec![b' '; MAX_REPLAY_BYTES + 1];
        assert_eq!(
            parse_session_input(&oversized),
            Err(CoreError::InputTooLarge)
        );

        let mut too_many = String::from("{\"version\":1,\"samples\":[");
        for i in 0..=MAX_SAMPLES {
            if i > 0 {
                too_many.push(',');
            }
            let _ = write!(too_many, "{{\"elapsed_ms\":{i},\"available_bytes\":\"0\"}}");
        }
        too_many.push_str("]}");
        assert!(too_many.len() < MAX_REPLAY_BYTES);
        assert_eq!(
            parse_session_input(too_many.as_bytes()),
            Err(CoreError::InvalidSchema)
        );
    }
}
