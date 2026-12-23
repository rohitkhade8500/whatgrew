use std::fmt::Write as _;

use crate::error::CoreError;
use crate::model::{
    validate_folder_label, FolderInput, FolderObservation, RawSample, SessionDocument,
    SessionInput, SessionInputDocument, SessionInputV2, SessionInputV3, SessionResult,
    SessionResultV2, SessionResultV3, FOLDER_METRIC_ALLOCATED_UNIQUE, MAX_ELAPSED_MS, MAX_FOLDERS,
    MAX_REPLAY_BYTES, MAX_SAMPLES, MIN_SAMPLES, SCHEMA_VERSION, SCHEMA_VERSION_V2,
    SCHEMA_VERSION_V3,
};

/// Maximum length of a canonical decimal `u64` string (`18446744073709551615`).
const MAX_U64_DIGITS: usize = 20;

/// Strictly parses a v1 replay JSON document without panicking or allocating unbounded memory.
pub fn parse_session_input(bytes: &[u8]) -> Result<SessionInput, CoreError> {
    match parse_session_document(bytes)? {
        SessionInputDocument::V1(v1) => Ok(v1),
        SessionInputDocument::V2(_) | SessionInputDocument::V3(_) => Err(CoreError::InvalidSchema),
    }
}

/// Strictly parses a v1, v2, or v3 replay JSON document without panicking or allocating unbounded memory.
pub fn parse_session_document(bytes: &[u8]) -> Result<SessionInputDocument, CoreError> {
    if bytes.len() > MAX_REPLAY_BYTES {
        return Err(CoreError::InputTooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| CoreError::InvalidJson)?;
    if text.starts_with('\u{feff}') {
        return Err(CoreError::InvalidJson);
    }

    let mut parser = Parser::new(text);
    parser.skip_ws();
    let doc = parser.parse_root_object()?;
    parser.skip_ws();
    if !parser.is_eof() {
        return Err(CoreError::InvalidJson);
    }
    Ok(doc)
}

fn write_json_escaped(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_samples(out: &mut String, samples: &[RawSample]) {
    out.push_str(",\"samples\":[");
    for (idx, sample) in samples.iter().enumerate() {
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
    out.push(']');
}

fn write_folders(out: &mut String, folders: &[FolderInput]) {
    out.push_str(",\"folders\":[");
    for (fi, folder) in folders.iter().enumerate() {
        if fi > 0 {
            out.push(',');
        }
        out.push_str("{\"label\":");
        write_json_escaped(out, &folder.label);
        out.push_str(",\"observations\":[");
        for (oi, obs) in folder.observations.iter().enumerate() {
            if oi > 0 {
                out.push(',');
            }
            out.push_str("{\"started_ms\":");
            let _ = write!(out, "{}", obs.started_ms);
            out.push_str(",\"finished_ms\":");
            let _ = write!(out, "{}", obs.finished_ms);
            out.push_str(",\"bytes\":");
            match obs.bytes {
                Some(b) => {
                    out.push('"');
                    let _ = write!(out, "{b}");
                    out.push('"');
                }
                None => out.push_str("null"),
            }
            out.push_str(",\"files\":");
            let _ = write!(out, "{}", obs.files);
            out.push_str(",\"unreadable_dirs\":");
            let _ = write!(out, "{}", obs.unreadable_dirs);
            out.push_str(",\"cloud_only_files\":");
            let _ = write!(out, "{}", obs.cloud_only_files);
            out.push_str(",\"complete\":");
            out.push_str(if obs.complete { "true" } else { "false" });
            out.push('}');
        }
        out.push_str("]}");
    }
    out.push(']');
}

fn write_watched_allocated_bytes(out: &mut String, watched: &[Option<u64>]) {
    out.push_str(",\"watched_allocated_bytes\":[");
    for (idx, item) in watched.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        match item {
            Some(bytes) => {
                out.push('"');
                let _ = write!(out, "{bytes}");
                out.push('"');
            }
            None => out.push_str("null"),
        }
    }
    out.push(']');
}

fn write_opt_i128(out: &mut String, value: Option<i128>) {
    match value {
        Some(v) => {
            out.push('"');
            let _ = write!(out, "{v}");
            out.push('"');
        }
        None => out.push_str("null"),
    }
}

/// Serializes a validated v1 session result as one compact JSON object ending in `\n`.
pub fn serialize_session_result(result: &SessionResult) -> String {
    let capacity = result.samples.len().saturating_mul(48).saturating_add(160);
    let mut out = String::with_capacity(capacity);
    out.push_str("{\"version\":");
    let _ = write!(out, "{}", result.version);
    write_samples(&mut out, &result.samples);
    out.push_str(",\"summary\":{\"peak_bytes\":\"");
    let _ = write!(out, "{}", result.summary.peak_bytes);
    out.push_str("\",\"peak_at_ms\":");
    let _ = write!(out, "{}", result.summary.peak_at_ms);
    out.push_str(",\"net_bytes\":");
    write_opt_i128(&mut out, result.summary.net_bytes);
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

/// Serializes a validated v2 session result as one compact JSON object ending in `\n`.
pub fn serialize_session_result_v2(result: &SessionResultV2) -> String {
    let mut out =
        String::with_capacity(result.samples.len().saturating_mul(48).saturating_add(512));
    out.push_str("{\"version\":");
    let _ = write!(out, "{}", result.version);
    write_samples(&mut out, &result.samples);
    write_folders(&mut out, &result.folders);
    out.push_str(",\"summary\":{\"peak_bytes\":\"");
    let _ = write!(out, "{}", result.summary.peak_bytes);
    out.push_str("\",\"peak_at_ms\":");
    let _ = write!(out, "{}", result.summary.peak_at_ms);
    out.push_str(",\"net_bytes\":");
    write_opt_i128(&mut out, result.summary.net_bytes);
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
    out.push_str(",\"folders\":[");
    for (idx, fs) in result.summary.folders.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str("{\"peak_change_bytes\":");
        write_opt_i128(&mut out, fs.peak_change_bytes);
        out.push_str(",\"final_change_bytes\":");
        write_opt_i128(&mut out, fs.final_change_bytes);
        out.push('}');
    }
    out.push_str("],\"unexplained_final_bytes\":");
    write_opt_i128(&mut out, result.summary.unexplained_final_bytes);
    out.push_str("}}\n");
    out
}

/// Serializes a validated v3 session result as one compact JSON object ending in `\n`.
pub fn serialize_session_result_v3(result: &SessionResultV3) -> String {
    let mut out =
        String::with_capacity(result.samples.len().saturating_mul(48).saturating_add(640));
    out.push_str("{\"version\":");
    let _ = write!(out, "{}", result.version);
    out.push_str(",\"folder_metric\":");
    write_json_escaped(&mut out, &result.folder_metric);
    write_samples(&mut out, &result.samples);
    write_folders(&mut out, &result.folders);
    write_watched_allocated_bytes(&mut out, &result.watched_allocated_bytes);
    out.push_str(",\"summary\":{\"peak_bytes\":\"");
    let _ = write!(out, "{}", result.summary.peak_bytes);
    out.push_str("\",\"peak_at_ms\":");
    let _ = write!(out, "{}", result.summary.peak_at_ms);
    out.push_str(",\"net_bytes\":");
    write_opt_i128(&mut out, result.summary.net_bytes);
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
    out.push_str(",\"folders\":[");
    for (idx, fs) in result.summary.folders.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str("{\"peak_change_bytes\":");
        write_opt_i128(&mut out, fs.peak_change_bytes);
        out.push_str(",\"final_change_bytes\":");
        write_opt_i128(&mut out, fs.final_change_bytes);
        out.push('}');
    }
    out.push_str("],\"watched_final_change_bytes\":");
    write_opt_i128(&mut out, result.summary.watched_final_change_bytes);
    out.push_str(",\"unexplained_final_bytes\":");
    write_opt_i128(&mut out, result.summary.unexplained_final_bytes);
    out.push_str("}}\n");
    out
}

/// Serializes a v1, v2, or v3 session result.
pub fn serialize_session_document(doc: &SessionDocument) -> String {
    match doc {
        SessionDocument::V1(v1) => serialize_session_result(v1),
        SessionDocument::V2(v2) => serialize_session_result_v2(v2),
        SessionDocument::V3(v3) => serialize_session_result_v3(v3),
    }
}

/// Serializes a v1, v2, or v3 session as canonical replay input (omitting `summary`).
pub fn serialize_session_input_document(doc: &SessionDocument) -> String {
    let mut out = String::new();
    match doc {
        SessionDocument::V1(v1) => {
            out.push_str("{\"version\":");
            let _ = write!(out, "{}", v1.version);
            write_samples(&mut out, &v1.samples);
            out.push_str("}\n");
        }
        SessionDocument::V2(v2) => {
            out.push_str("{\"version\":");
            let _ = write!(out, "{}", v2.version);
            write_samples(&mut out, &v2.samples);
            write_folders(&mut out, &v2.folders);
            out.push_str("}\n");
        }
        SessionDocument::V3(v3) => {
            out.push_str("{\"version\":");
            let _ = write!(out, "{}", v3.version);
            out.push_str(",\"folder_metric\":");
            write_json_escaped(&mut out, &v3.folder_metric);
            write_samples(&mut out, &v3.samples);
            write_folders(&mut out, &v3.folders);
            write_watched_allocated_bytes(&mut out, &v3.watched_allocated_bytes);
            out.push_str("}\n");
        }
    }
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

    fn parse_root_object(&mut self) -> Result<SessionInputDocument, CoreError> {
        self.expect_byte(b'{')?;
        self.skip_ws();
        if self.peek() == Some(b'}') {
            return Err(CoreError::InvalidSchema);
        }

        let mut version: Option<u64> = None;
        let mut folder_metric: Option<String> = None;
        let mut samples: Option<Vec<RawSample>> = None;
        let mut folders: Option<Vec<FolderInput>> = None;
        let mut watched_allocated_bytes: Option<Vec<Option<u64>>> = None;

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
                    if v != SCHEMA_VERSION && v != SCHEMA_VERSION_V2 && v != SCHEMA_VERSION_V3 {
                        return Err(CoreError::InvalidSchema);
                    }
                    version = Some(v);
                }
                "folder_metric" => {
                    if folder_metric.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    if self.peek() != Some(b'"') {
                        return Err(CoreError::InvalidSchema);
                    }
                    let text = self.parse_string()?;
                    if text != FOLDER_METRIC_ALLOCATED_UNIQUE {
                        return Err(CoreError::InvalidSchema);
                    }
                    folder_metric = Some(text);
                }
                "samples" => {
                    if samples.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    samples = Some(self.parse_samples_array()?);
                }
                "folders" => {
                    if folders.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    folders = Some(self.parse_folders_array()?);
                }
                "watched_allocated_bytes" => {
                    if watched_allocated_bytes.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    watched_allocated_bytes = Some(self.parse_watched_allocated_array()?);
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
        match version {
            SCHEMA_VERSION => {
                if folders.is_some() || folder_metric.is_some() || watched_allocated_bytes.is_some()
                {
                    return Err(CoreError::InvalidSchema);
                }
                Ok(SessionInputDocument::V1(SessionInput { version, samples }))
            }
            SCHEMA_VERSION_V2 => {
                if folder_metric.is_some() || watched_allocated_bytes.is_some() {
                    return Err(CoreError::InvalidSchema);
                }
                let folders = folders.ok_or(CoreError::InvalidSchema)?;
                Ok(SessionInputDocument::V2(SessionInputV2 {
                    version,
                    samples,
                    folders,
                }))
            }
            SCHEMA_VERSION_V3 => {
                let folder_metric = folder_metric.ok_or(CoreError::InvalidSchema)?;
                let folders = folders.ok_or(CoreError::InvalidSchema)?;
                let watched_allocated_bytes =
                    watched_allocated_bytes.ok_or(CoreError::InvalidSchema)?;
                Ok(SessionInputDocument::V3(SessionInputV3 {
                    version,
                    folder_metric,
                    samples,
                    folders,
                    watched_allocated_bytes,
                }))
            }
            _ => Err(CoreError::InvalidSchema),
        }
    }

    fn parse_watched_allocated_array(&mut self) -> Result<Vec<Option<u64>>, CoreError> {
        if self.peek() != Some(b'[') {
            return Err(CoreError::InvalidSchema);
        }
        self.pos += 1;
        self.skip_ws();
        if self.peek() == Some(b']') {
            return Err(CoreError::InvalidSchema);
        }

        let mut items = Vec::new();
        loop {
            if items.len() >= MAX_SAMPLES {
                return Err(CoreError::InvalidSchema);
            }
            self.skip_ws();
            items.push(self.parse_nullable_bytes()?);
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

        if items.is_empty() {
            return Err(CoreError::InvalidSchema);
        }
        Ok(items)
    }

    fn parse_folders_array(&mut self) -> Result<Vec<FolderInput>, CoreError> {
        if self.peek() != Some(b'[') {
            return Err(CoreError::InvalidSchema);
        }
        self.pos += 1;
        self.skip_ws();
        if self.peek() == Some(b']') {
            return Err(CoreError::InvalidSchema);
        }

        let mut folders = Vec::new();
        loop {
            if folders.len() >= MAX_FOLDERS {
                return Err(CoreError::InvalidSchema);
            }
            self.skip_ws();
            folders.push(self.parse_folder_object()?);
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

        if folders.is_empty() {
            return Err(CoreError::InvalidSchema);
        }
        Ok(folders)
    }

    fn parse_folder_object(&mut self) -> Result<FolderInput, CoreError> {
        if self.peek() != Some(b'{') {
            return Err(CoreError::InvalidSchema);
        }
        self.pos += 1;
        self.skip_ws();
        if self.peek() == Some(b'}') {
            return Err(CoreError::InvalidSchema);
        }

        let mut label: Option<String> = None;
        let mut observations: Option<Vec<FolderObservation>> = None;

        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            self.expect_byte(b':')?;
            self.skip_ws();

            match key.as_str() {
                "label" => {
                    if label.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    if self.peek() != Some(b'"') {
                        return Err(CoreError::InvalidSchema);
                    }
                    let text = self.parse_string()?;
                    validate_folder_label(&text)?;
                    label = Some(text);
                }
                "observations" => {
                    if observations.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    observations = Some(self.parse_observations_array()?);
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

        Ok(FolderInput {
            label: label.ok_or(CoreError::InvalidSchema)?,
            observations: observations.ok_or(CoreError::InvalidSchema)?,
        })
    }

    fn parse_observations_array(&mut self) -> Result<Vec<FolderObservation>, CoreError> {
        if self.peek() != Some(b'[') {
            return Err(CoreError::InvalidSchema);
        }
        self.pos += 1;
        self.skip_ws();
        if self.peek() == Some(b']') {
            return Err(CoreError::InvalidSchema);
        }

        let mut observations = Vec::new();
        loop {
            if observations.len() >= MAX_SAMPLES {
                return Err(CoreError::InvalidSchema);
            }
            self.skip_ws();
            observations.push(self.parse_observation_object()?);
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

        if observations.is_empty() {
            return Err(CoreError::InvalidSchema);
        }
        Ok(observations)
    }

    fn parse_observation_object(&mut self) -> Result<FolderObservation, CoreError> {
        if self.peek() != Some(b'{') {
            return Err(CoreError::InvalidSchema);
        }
        self.pos += 1;
        self.skip_ws();
        if self.peek() == Some(b'}') {
            return Err(CoreError::InvalidSchema);
        }

        let mut started_ms: Option<u64> = None;
        let mut finished_ms: Option<u64> = None;
        let mut bytes: Option<Option<u64>> = None;
        let mut files: Option<u64> = None;
        let mut unreadable_dirs: Option<u64> = None;
        let mut cloud_only_files: Option<u64> = None;
        let mut complete: Option<bool> = None;

        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            self.expect_byte(b':')?;
            self.skip_ws();

            match key.as_str() {
                "started_ms" => {
                    if started_ms.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    let ms = self.parse_u64_json_number(CoreError::InvalidTimestamp)?;
                    if ms > MAX_ELAPSED_MS {
                        return Err(CoreError::InvalidTimestamp);
                    }
                    started_ms = Some(ms);
                }
                "finished_ms" => {
                    if finished_ms.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    let ms = self.parse_u64_json_number(CoreError::InvalidTimestamp)?;
                    if ms > MAX_ELAPSED_MS {
                        return Err(CoreError::InvalidTimestamp);
                    }
                    finished_ms = Some(ms);
                }
                "bytes" => {
                    if bytes.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    bytes = Some(self.parse_nullable_bytes()?);
                }
                "files" => {
                    if files.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    let n = self.parse_u64_json_number(CoreError::InvalidSchema)?;
                    if n > MAX_ELAPSED_MS {
                        return Err(CoreError::InvalidSchema);
                    }
                    files = Some(n);
                }
                "unreadable_dirs" => {
                    if unreadable_dirs.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    let n = self.parse_u64_json_number(CoreError::InvalidSchema)?;
                    if n > MAX_ELAPSED_MS {
                        return Err(CoreError::InvalidSchema);
                    }
                    unreadable_dirs = Some(n);
                }
                "cloud_only_files" => {
                    if cloud_only_files.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    let n = self.parse_u64_json_number(CoreError::InvalidSchema)?;
                    if n > MAX_ELAPSED_MS {
                        return Err(CoreError::InvalidSchema);
                    }
                    cloud_only_files = Some(n);
                }
                "complete" => {
                    if complete.is_some() {
                        return Err(CoreError::InvalidSchema);
                    }
                    complete = Some(self.parse_bool()?);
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

        let started_ms = started_ms.ok_or(CoreError::InvalidSchema)?;
        let finished_ms = finished_ms.ok_or(CoreError::InvalidSchema)?;
        let bytes = bytes.ok_or(CoreError::InvalidSchema)?;
        let files = files.ok_or(CoreError::InvalidSchema)?;
        let unreadable_dirs = unreadable_dirs.ok_or(CoreError::InvalidSchema)?;
        let cloud_only_files = cloud_only_files.ok_or(CoreError::InvalidSchema)?;
        let complete = complete.ok_or(CoreError::InvalidSchema)?;

        if complete != bytes.is_some() {
            return Err(CoreError::InvalidSchema);
        }
        if complete && unreadable_dirs > 0 {
            return Err(CoreError::InvalidSchema);
        }

        Ok(FolderObservation {
            started_ms,
            finished_ms,
            bytes,
            files,
            unreadable_dirs,
            cloud_only_files,
            complete,
        })
    }

    fn parse_bool(&mut self) -> Result<bool, CoreError> {
        match self.peek() {
            Some(b't') => {
                self.consume_literal(b"true")?;
                Ok(true)
            }
            Some(b'f') => {
                self.consume_literal(b"false")?;
                Ok(false)
            }
            Some(_) => Err(CoreError::InvalidSchema),
            None => Err(CoreError::InvalidJson),
        }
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

    #[test]
    fn parses_and_round_trips_v2_and_rejects_v1_v2_mixing() {
        let v2_raw = r#"{"folders":[{"observations":[{"cloud_only_files":1,"unreadable_dirs":0,"files":3,"bytes":"100","finished_ms":100,"started_ms":0,"complete":true},{"started_ms":900,"finished_ms":1000,"bytes":"140","files":4,"unreadable_dirs":0,"cloud_only_files":1,"complete":true}],"label":"build"}],"samples":[{"elapsed_ms":0,"available_bytes":"1000"},{"elapsed_ms":1000,"available_bytes":"950"}],"version":2}"#;
        let doc_in = parse_session_document(v2_raw.as_bytes()).unwrap();
        let computed = crate::measure::compute_session_document(doc_in).unwrap();
        let out = serialize_session_document(&computed);
        assert_eq!(
            out,
            "{\"version\":2,\"samples\":[{\"elapsed_ms\":0,\"available_bytes\":\"1000\"},{\"elapsed_ms\":1000,\"available_bytes\":\"950\"}],\"folders\":[{\"label\":\"build\",\"observations\":[{\"started_ms\":0,\"finished_ms\":100,\"bytes\":\"100\",\"files\":3,\"unreadable_dirs\":0,\"cloud_only_files\":1,\"complete\":true},{\"started_ms\":900,\"finished_ms\":1000,\"bytes\":\"140\",\"files\":4,\"unreadable_dirs\":0,\"cloud_only_files\":1,\"complete\":true}]}],\"summary\":{\"peak_bytes\":\"50\",\"peak_at_ms\":1000,\"net_bytes\":\"50\",\"returned_bytes\":\"0\",\"incomplete\":false,\"folders\":[{\"peak_change_bytes\":\"40\",\"final_change_bytes\":\"40\"}],\"unexplained_final_bytes\":\"10\"}}\n"
        );

        let canonical_in = serialize_session_input_document(&computed);
        assert!(!canonical_in.contains("summary"));
        let reparsed = parse_session_document(canonical_in.as_bytes()).unwrap();
        assert_eq!(
            crate::measure::compute_session_document(reparsed).unwrap(),
            computed
        );

        // v1 parser rejects v2.
        assert_eq!(
            parse_session_input(v2_raw.as_bytes()),
            Err(CoreError::InvalidSchema)
        );
        // v1 rejects folders field.
        let v1_with_folders = br#"{"version":1,"samples":[{"elapsed_ms":0,"available_bytes":"1"},{"elapsed_ms":1,"available_bytes":"1"}],"folders":[]}"#;
        assert_eq!(
            parse_session_document(v1_with_folders),
            Err(CoreError::InvalidSchema)
        );
        // v2 requires folders field.
        let v2_no_folders = br#"{"version":2,"samples":[{"elapsed_ms":0,"available_bytes":"1"},{"elapsed_ms":1,"available_bytes":"1"}]}"#;
        assert_eq!(
            parse_session_document(v2_no_folders),
            Err(CoreError::InvalidSchema)
        );
        // v2 rejects empty folders and complete/bytes mismatch.
        let v2_empty_folders = br#"{"version":2,"samples":[{"elapsed_ms":0,"available_bytes":"1"},{"elapsed_ms":1,"available_bytes":"1"}],"folders":[]}"#;
        assert_eq!(
            parse_session_document(v2_empty_folders),
            Err(CoreError::InvalidSchema)
        );
        let v2_bad_complete = br#"{"version":2,"samples":[{"elapsed_ms":0,"available_bytes":"1"},{"elapsed_ms":1,"available_bytes":"1"}],"folders":[{"label":"a","observations":[{"started_ms":0,"finished_ms":1,"bytes":"1","files":0,"unreadable_dirs":0,"cloud_only_files":0,"complete":false}]}]}"#;
        assert_eq!(
            parse_session_document(v2_bad_complete),
            Err(CoreError::InvalidSchema)
        );
        let v2_complete_with_unreadable = br#"{"version":2,"samples":[{"elapsed_ms":0,"available_bytes":"1"},{"elapsed_ms":1,"available_bytes":"1"}],"folders":[{"label":"a","observations":[{"started_ms":0,"finished_ms":1,"bytes":"1","files":1,"unreadable_dirs":1,"cloud_only_files":0,"complete":true}]}]}"#;
        assert_eq!(
            parse_session_document(v2_complete_with_unreadable),
            Err(CoreError::InvalidSchema)
        );
        let v2_bad_obs_extra = br#"{"version":2,"samples":[{"elapsed_ms":0,"available_bytes":"1"},{"elapsed_ms":1,"available_bytes":"1"}],"folders":[{"label":"a","observations":[{"started_ms":0,"finished_ms":1,"bytes":"1","files":0,"unreadable_dirs":0,"cloud_only_files":0,"complete":true,"extra":1}]}]}"#;
        assert_eq!(
            parse_session_document(v2_bad_obs_extra),
            Err(CoreError::InvalidSchema)
        );
    }

    #[test]
    fn parses_and_round_trips_v3_and_rejects_mixing_and_invalid_metric() {
        let v3_raw = r#"{"version":3,"folder_metric":"allocated_unique","samples":[{"elapsed_ms":0,"available_bytes":"10000"},{"elapsed_ms":1000,"available_bytes":"4880"}],"folders":[{"label":"root-a","observations":[{"started_ms":0,"finished_ms":10,"bytes":"0","files":0,"unreadable_dirs":0,"cloud_only_files":0,"complete":true},{"started_ms":990,"finished_ms":1000,"bytes":"4096","files":1,"unreadable_dirs":0,"cloud_only_files":0,"complete":true}]},{"label":"root-b","observations":[{"started_ms":10,"finished_ms":20,"bytes":"0","files":0,"unreadable_dirs":0,"cloud_only_files":0,"complete":true},{"started_ms":1000,"finished_ms":1010,"bytes":"4096","files":1,"unreadable_dirs":0,"cloud_only_files":0,"complete":true}]}],"watched_allocated_bytes":["0","4096"]}"#;
        let parsed = parse_session_document(v3_raw.as_bytes()).unwrap();
        let computed = crate::measure::compute_session_document(parsed).unwrap();
        let out = serialize_session_document(&computed);
        assert!(out.contains("\"folder_metric\":\"allocated_unique\""));
        assert!(out.contains("\"watched_allocated_bytes\":[\"0\",\"4096\"]"));
        assert!(out.contains("\"watched_final_change_bytes\":\"4096\""));
        assert!(out.contains("\"unexplained_final_bytes\":\"1024\""));

        let saved_in = serialize_session_input_document(&computed);
        assert!(!saved_in.contains("summary"));
        assert!(saved_in.contains("\"watched_allocated_bytes\":[\"0\",\"4096\"]"));
        let reparsed = parse_session_document(saved_in.as_bytes()).unwrap();
        assert_eq!(
            crate::measure::compute_session_document(reparsed).unwrap(),
            computed
        );

        // v1 parser rejects v3.
        assert_eq!(
            parse_session_input(v3_raw.as_bytes()),
            Err(CoreError::InvalidSchema)
        );
        // v2-shaped object with version 3 fails.
        let v2_as_v3 = br#"{"version":3,"samples":[{"elapsed_ms":0,"available_bytes":"1"},{"elapsed_ms":1,"available_bytes":"1"}],"folders":[{"label":"a","observations":[{"started_ms":0,"finished_ms":1,"bytes":"1","files":1,"unreadable_dirs":0,"cloud_only_files":0,"complete":true}]}]}"#;
        assert_eq!(
            parse_session_document(v2_as_v3),
            Err(CoreError::InvalidSchema)
        );
        // Wrong folder_metric rejected.
        let bad_metric = br#"{"version":3,"folder_metric":"logical","samples":[{"elapsed_ms":0,"available_bytes":"1"},{"elapsed_ms":1,"available_bytes":"1"}],"folders":[{"label":"a","observations":[{"started_ms":0,"finished_ms":1,"bytes":"1","files":1,"unreadable_dirs":0,"cloud_only_files":0,"complete":true}]}],"watched_allocated_bytes":["1"]}"#;
        assert_eq!(
            parse_session_document(bad_metric),
            Err(CoreError::InvalidSchema)
        );
        // v2 rejects folder_metric and watched_allocated_bytes.
        let v2_metric = br#"{"version":2,"folder_metric":"allocated_unique","samples":[{"elapsed_ms":0,"available_bytes":"1"},{"elapsed_ms":1,"available_bytes":"1"}],"folders":[{"label":"a","observations":[{"started_ms":0,"finished_ms":1,"bytes":"1","files":1,"unreadable_dirs":0,"cloud_only_files":0,"complete":true}]}]}"#;
        assert_eq!(
            parse_session_document(v2_metric),
            Err(CoreError::InvalidSchema)
        );
    }
}
