//! Data-driven, offline storage recognition engine (zero external dependencies).
//!
//! Rules mirror the version-controlled declarative specification in
//! `core/data/recognition-rules.json`. No runtime downloads, no regexes, no
//! executable rules, and no symlink following or file-content inspection.

use std::path::{Component, Path, PathBuf};

use crate::activity::{
    ActivityCategory, KnownAppAnchors, CATEGORY_ARCHIVES, CATEGORY_HUGGINGFACE_CACHE,
    CATEGORY_NODE_MODULES, CATEGORY_OLLAMA_MODELS, CATEGORY_OTHER, CATEGORY_VIDEO,
    CATEGORY_XCODE_DERIVED_DATA,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecognitionPlatform {
    Windows,
    Macos,
    Linux,
    Other,
}

impl RecognitionPlatform {
    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else {
            Self::Other
        }
    }
}

pub const CATEGORY_LM_STUDIO_MODELS: ActivityCategory = ActivityCategory {
    id: "lm-studio-models",
    label: "LM Studio models",
    hint: "Often contains downloaded local language model files.",
};

pub const CATEGORY_CARGO_REGISTRY: ActivityCategory = ActivityCategory {
    id: "cargo-registry",
    label: "Cargo registry cache",
    hint: "Often contains downloaded Rust crates and registry indexes.",
};

pub const CATEGORY_NPM_CACHE: ActivityCategory = ActivityCategory {
    id: "npm-cache",
    label: "npm cache",
    hint: "Often contains cached npm package tarballs and indexes.",
};

pub const CATEGORY_PNPM_STORE: ActivityCategory = ActivityCategory {
    id: "pnpm-store",
    label: "pnpm store",
    hint: "Often contains content-addressed JavaScript packages shared across projects.",
};

pub const CATEGORY_PIP_CACHE: ActivityCategory = ActivityCategory {
    id: "python-pip-cache",
    label: "pip cache",
    hint: "Often contains cached Python wheel and HTTP downloads.",
};

pub const CATEGORY_GRADLE_CACHES: ActivityCategory = ActivityCategory {
    id: "gradle-caches",
    label: "Gradle caches",
    hint: "Often contains downloaded JVM/Android dependencies and build caches.",
};

pub const CATEGORY_MAVEN_REPOSITORY: ActivityCategory = ActivityCategory {
    id: "maven-repository",
    label: "Maven repository",
    hint: "Often contains downloaded Maven artifacts and metadata.",
};

pub const CATEGORY_ANDROID_SDK_CACHE: ActivityCategory = ActivityCategory {
    id: "android-sdk-cache",
    label: "Android cache",
    hint: "Often contains cached Android SDK tool downloads.",
};

pub const CATEGORY_STEAM_LIBRARY: ActivityCategory = ActivityCategory {
    id: "steam-library",
    label: "Steam game files",
    hint: "Often contains installed Steam game files inside a library folder.",
};

pub const CATEGORY_MODEL_WEIGHTS: ActivityCategory = ActivityCategory {
    id: "model-weights",
    label: "Model weights",
    hint: "Standardized local AI model weight format.",
};

/// Declarative rule matcher variants evaluated deterministically by priority descending.
#[derive(Clone, Copy, Debug)]
enum MatchKind {
    HomeSuffix(&'static [&'static str]),
    OllamaModels,
    HuggingFaceCache,
    CargoRegistry,
    NpmCache,
    PnpmStore,
    PipCache,
    ParentSequence(&'static [&'static str]),
    ParentSegment(&'static str),
    Extensions(&'static [&'static str]),
}

#[derive(Clone, Copy, Debug)]
struct RuleSpec {
    #[cfg_attr(not(test), allow(dead_code))]
    id: &'static str,
    #[cfg_attr(not(test), allow(dead_code))]
    category_group: &'static str,
    priority: u16,
    platforms: &'static [RecognitionPlatform],
    matcher: MatchKind,
    category: ActivityCategory,
}

const ALL_PLATFORMS: &[RecognitionPlatform] = &[
    RecognitionPlatform::Windows,
    RecognitionPlatform::Macos,
    RecognitionPlatform::Linux,
];
const MACOS_ONLY: &[RecognitionPlatform] = &[RecognitionPlatform::Macos];

const MODEL_WEIGHT_EXTS: &[&str] = &["gguf", "safetensors"];
const ARCHIVE_EXTS: &[&str] = &[
    "tar.gz", "tar.xz", "tar.zst", "tar.bz2", "tgz", "zip", "7z", "rar", "tar", "gz", "bz2", "xz",
    "zst", "iso", "dmg",
];
const VIDEO_EXTS: &[&str] = &[
    "mp4", "mov", "mkv", "avi", "webm", "m4v", "wmv", "flv", "mts",
];

// Ordered strictly by priority descending (ties broken deterministically by table order).
const RULES: &[RuleSpec] = &[
    RuleSpec {
        id: "xcode-derived-data",
        category_group: "development",
        priority: 100,
        platforms: MACOS_ONLY,
        matcher: MatchKind::HomeSuffix(&["Library", "Developer", "Xcode", "DerivedData"]),
        category: CATEGORY_XCODE_DERIVED_DATA,
    },
    RuleSpec {
        id: "ollama-models",
        category_group: "local-ai",
        priority: 100,
        platforms: ALL_PLATFORMS,
        matcher: MatchKind::OllamaModels,
        category: CATEGORY_OLLAMA_MODELS,
    },
    RuleSpec {
        id: "huggingface-cache",
        category_group: "local-ai",
        priority: 100,
        platforms: ALL_PLATFORMS,
        matcher: MatchKind::HuggingFaceCache,
        category: CATEGORY_HUGGINGFACE_CACHE,
    },
    RuleSpec {
        id: "lm-studio-models",
        category_group: "local-ai",
        priority: 100,
        platforms: ALL_PLATFORMS,
        matcher: MatchKind::HomeSuffix(&[".lmstudio", "models"]),
        category: CATEGORY_LM_STUDIO_MODELS,
    },
    RuleSpec {
        id: "cargo-registry",
        category_group: "development",
        priority: 100,
        platforms: ALL_PLATFORMS,
        matcher: MatchKind::CargoRegistry,
        category: CATEGORY_CARGO_REGISTRY,
    },
    RuleSpec {
        id: "npm-cache",
        category_group: "development",
        priority: 100,
        platforms: ALL_PLATFORMS,
        matcher: MatchKind::NpmCache,
        category: CATEGORY_NPM_CACHE,
    },
    RuleSpec {
        id: "pnpm-store",
        category_group: "development",
        priority: 100,
        platforms: ALL_PLATFORMS,
        matcher: MatchKind::PnpmStore,
        category: CATEGORY_PNPM_STORE,
    },
    RuleSpec {
        id: "python-pip-cache",
        category_group: "development",
        priority: 100,
        platforms: ALL_PLATFORMS,
        matcher: MatchKind::PipCache,
        category: CATEGORY_PIP_CACHE,
    },
    RuleSpec {
        id: "gradle-caches",
        category_group: "development",
        priority: 100,
        platforms: ALL_PLATFORMS,
        matcher: MatchKind::HomeSuffix(&[".gradle", "caches"]),
        category: CATEGORY_GRADLE_CACHES,
    },
    RuleSpec {
        id: "maven-repository",
        category_group: "development",
        priority: 100,
        platforms: ALL_PLATFORMS,
        matcher: MatchKind::HomeSuffix(&[".m2", "repository"]),
        category: CATEGORY_MAVEN_REPOSITORY,
    },
    RuleSpec {
        id: "android-sdk-cache",
        category_group: "development",
        priority: 100,
        platforms: ALL_PLATFORMS,
        matcher: MatchKind::HomeSuffix(&[".android", "cache"]),
        category: CATEGORY_ANDROID_SDK_CACHE,
    },
    RuleSpec {
        id: "steam-library",
        category_group: "games",
        priority: 90,
        platforms: ALL_PLATFORMS,
        matcher: MatchKind::ParentSequence(&["steamapps", "common"]),
        category: CATEGORY_STEAM_LIBRARY,
    },
    RuleSpec {
        id: "node-modules",
        category_group: "development",
        priority: 50,
        platforms: ALL_PLATFORMS,
        matcher: MatchKind::ParentSegment("node_modules"),
        category: CATEGORY_NODE_MODULES,
    },
    RuleSpec {
        id: "model-weights",
        category_group: "local-ai",
        priority: 25,
        platforms: ALL_PLATFORMS,
        matcher: MatchKind::Extensions(MODEL_WEIGHT_EXTS),
        category: CATEGORY_MODEL_WEIGHTS,
    },
    RuleSpec {
        id: "archives",
        category_group: "archives",
        priority: 20,
        platforms: ALL_PLATFORMS,
        matcher: MatchKind::Extensions(ARCHIVE_EXTS),
        category: CATEGORY_ARCHIVES,
    },
    RuleSpec {
        id: "video",
        category_group: "media",
        priority: 20,
        platforms: ALL_PLATFORMS,
        matcher: MatchKind::Extensions(VIDEO_EXTS),
        category: CATEGORY_VIDEO,
    },
];

/// Splits a path into normalized components (handles both `/` and `\` safely across OSes).
fn normalized_components(path: &Path, case_insensitive: bool) -> Vec<String> {
    let raw = path.to_string_lossy();
    let mut out = Vec::new();
    for piece in raw.split(['/', '\\']) {
        if piece.is_empty() || piece == "." {
            continue;
        }
        let s = if case_insensitive {
            piece.to_ascii_lowercase()
        } else {
            piece.to_string()
        };
        out.push(s);
    }
    let _ = Component::RootDir;
    out
}

fn matches_anchored_suffix(
    parent_comps: &[String],
    anchor: &Path,
    suffix: &[&str],
    case_insensitive: bool,
) -> bool {
    let anchor_comps = normalized_components(anchor, case_insensitive);
    if anchor_comps.is_empty() {
        return false;
    }
    let expected_len = anchor_comps.len() + suffix.len();
    if parent_comps.len() < expected_len {
        return false;
    }
    if parent_comps[..anchor_comps.len()] != anchor_comps[..] {
        return false;
    }
    for (idx, part) in suffix.iter().enumerate() {
        let target = if case_insensitive {
            part.to_ascii_lowercase()
        } else {
            (*part).to_string()
        };
        if parent_comps[anchor_comps.len() + idx] != target {
            return false;
        }
    }
    true
}

fn contains_sequence(parent_comps: &[String], seq: &[&str], case_insensitive: bool) -> bool {
    if seq.is_empty() || parent_comps.len() < seq.len() {
        return false;
    }
    parent_comps.windows(seq.len()).any(|win| {
        win.iter().zip(seq.iter()).all(|(a, b)| {
            if case_insensitive {
                a.eq_ignore_ascii_case(b)
            } else {
                a == b
            }
        })
    })
}

fn has_extension(file_name: &str, extensions: &[&str]) -> bool {
    let lower = file_name.to_ascii_lowercase();
    extensions.iter().any(|ext| {
        lower.len() > ext.len()
            && lower.ends_with(ext)
            && lower.as_bytes()[lower.len() - ext.len() - 1] == b'.'
    })
}

fn match_rule(
    rule: &RuleSpec,
    parent_comps: &[String],
    file_name: &str,
    anchors: &KnownAppAnchors,
    case_insensitive: bool,
    platform: RecognitionPlatform,
) -> bool {
    if !rule.platforms.contains(&platform) {
        return false;
    }
    match rule.matcher {
        MatchKind::HomeSuffix(suffix) => anchors
            .home_dirs
            .iter()
            .any(|h| matches_anchored_suffix(parent_comps, h, suffix, case_insensitive)),
        MatchKind::OllamaModels => {
            anchors.home_dirs.iter().any(|h| {
                matches_anchored_suffix(parent_comps, h, &[".ollama", "models"], case_insensitive)
            }) || anchors
                .ollama_model_dirs
                .iter()
                .any(|d| matches_anchored_suffix(parent_comps, d, &[], case_insensitive))
        }
        MatchKind::HuggingFaceCache => {
            anchors.home_dirs.iter().any(|h| {
                matches_anchored_suffix(
                    parent_comps,
                    h,
                    &[".cache", "huggingface"],
                    case_insensitive,
                )
            }) || anchors.xdg_cache_homes.iter().any(|c| {
                matches_anchored_suffix(parent_comps, c, &["huggingface"], case_insensitive)
            })
        }
        MatchKind::CargoRegistry => {
            anchors.home_dirs.iter().any(|h| {
                matches_anchored_suffix(parent_comps, h, &[".cargo", "registry"], case_insensitive)
            }) || anchors
                .cargo_homes
                .iter()
                .any(|c| matches_anchored_suffix(parent_comps, c, &["registry"], case_insensitive))
        }
        MatchKind::NpmCache => match platform {
            RecognitionPlatform::Windows => anchors.local_app_data_dirs.iter().any(|d| {
                matches_anchored_suffix(parent_comps, d, &["npm-cache"], case_insensitive)
            }),
            _ => anchors
                .home_dirs
                .iter()
                .any(|h| matches_anchored_suffix(parent_comps, h, &[".npm"], case_insensitive)),
        },
        MatchKind::PnpmStore => match platform {
            RecognitionPlatform::Windows => anchors.local_app_data_dirs.iter().any(|d| {
                matches_anchored_suffix(parent_comps, d, &["pnpm", "store"], case_insensitive)
            }),
            RecognitionPlatform::Macos => anchors.home_dirs.iter().any(|h| {
                matches_anchored_suffix(
                    parent_comps,
                    h,
                    &["Library", "pnpm", "store"],
                    case_insensitive,
                )
            }),
            _ => anchors.home_dirs.iter().any(|h| {
                matches_anchored_suffix(
                    parent_comps,
                    h,
                    &[".local", "share", "pnpm", "store"],
                    case_insensitive,
                )
            }),
        },
        MatchKind::PipCache => match platform {
            RecognitionPlatform::Windows => anchors.local_app_data_dirs.iter().any(|d| {
                matches_anchored_suffix(parent_comps, d, &["pip", "Cache"], case_insensitive)
            }),
            RecognitionPlatform::Macos => anchors.home_dirs.iter().any(|h| {
                matches_anchored_suffix(
                    parent_comps,
                    h,
                    &["Library", "Caches", "pip"],
                    case_insensitive,
                )
            }),
            _ => anchors.home_dirs.iter().any(|h| {
                matches_anchored_suffix(parent_comps, h, &[".cache", "pip"], case_insensitive)
            }),
        },
        MatchKind::ParentSequence(seq) => contains_sequence(parent_comps, seq, case_insensitive),
        MatchKind::ParentSegment(seg) => parent_comps.iter().any(|c| {
            if case_insensitive {
                c.eq_ignore_ascii_case(seg)
            } else {
                c == seg
            }
        }),
        MatchKind::Extensions(exts) => has_extension(file_name, exts),
    }
}

/// Evaluates the declarative rule table deterministically for a target platform.
///
/// Always excludes the basename itself from directory-component matching so a file
/// named `node_modules` or `registry` is never misclassified as a directory cache.
pub fn classify_with_rules(
    full_path: &Path,
    anchors: &KnownAppAnchors,
    case_insensitive: bool,
    platform: RecognitionPlatform,
) -> ActivityCategory {
    let full_comps = normalized_components(full_path, case_insensitive);
    let parent_comps = if full_comps.len() > 1 {
        &full_comps[..full_comps.len() - 1]
    } else {
        &[]
    };
    let file_name = full_path
        .to_string_lossy()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_string();

    let mut best: Option<(u16, ActivityCategory)> = None;
    for rule in RULES {
        if let Some((best_prio, _)) = best {
            if rule.priority < best_prio {
                break;
            }
        }
        if match_rule(
            rule,
            parent_comps,
            &file_name,
            anchors,
            case_insensitive,
            platform,
        ) {
            best = Some((rule.priority, rule.category));
            break;
        }
    }
    let _ = PathBuf::new;
    best.map(|(_, c)| c).unwrap_or(CATEGORY_OTHER)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_anchors(platform: RecognitionPlatform) -> KnownAppAnchors {
        match platform {
            RecognitionPlatform::Windows => KnownAppAnchors {
                home_dirs: vec![PathBuf::from(r"C:\Users\alex")],
                xdg_cache_homes: vec![],
                ollama_model_dirs: vec![],
                cargo_homes: vec![],
                local_app_data_dirs: vec![PathBuf::from(r"C:\Users\alex\AppData\Local")],
            },
            RecognitionPlatform::Macos => KnownAppAnchors {
                home_dirs: vec![PathBuf::from("/Users/alex")],
                xdg_cache_homes: vec![],
                ollama_model_dirs: vec![],
                cargo_homes: vec![],
                local_app_data_dirs: vec![],
            },
            _ => KnownAppAnchors {
                home_dirs: vec![PathBuf::from("/home/alex")],
                xdg_cache_homes: vec![PathBuf::from("/home/alex/.xdg-cache")],
                ollama_model_dirs: vec![],
                cargo_homes: vec![PathBuf::from("/home/alex/.custom-cargo")],
                local_app_data_dirs: vec![],
            },
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    enum JVal {
        Obj(Vec<(String, JVal)>),
        Arr(Vec<JVal>),
        Str(String),
        Num(u64),
    }

    impl JVal {
        fn get(&self, key: &str) -> Option<&JVal> {
            match self {
                Self::Obj(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
                _ => None,
            }
        }
        fn as_str(&self) -> Option<&str> {
            match self {
                Self::Str(s) => Some(s.as_str()),
                _ => None,
            }
        }
        fn as_u64(&self) -> Option<u64> {
            match self {
                Self::Num(n) => Some(*n),
                _ => None,
            }
        }
        fn as_arr(&self) -> Option<&[JVal]> {
            match self {
                Self::Arr(a) => Some(a.as_slice()),
                _ => None,
            }
        }
    }

    struct MiniJson<'a> {
        bytes: &'a [u8],
        pos: usize,
    }

    impl<'a> MiniJson<'a> {
        fn new(input: &'a str) -> Self {
            Self {
                bytes: input.as_bytes(),
                pos: 0,
            }
        }
        fn skip_ws(&mut self) {
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
        }
        fn peek(&mut self) -> Option<u8> {
            self.skip_ws();
            self.bytes.get(self.pos).copied()
        }
        fn expect_byte(&mut self, expected: u8) -> Result<(), String> {
            self.skip_ws();
            match self.bytes.get(self.pos).copied() {
                Some(b) if b == expected => {
                    self.pos += 1;
                    Ok(())
                }
                _ => Err(format!(
                    "expected '{}' at byte {}",
                    expected as char, self.pos
                )),
            }
        }
        fn parse_str(&mut self) -> Result<String, String> {
            self.expect_byte(b'"')?;
            let mut out = String::new();
            while self.pos < self.bytes.len() {
                let b = self.bytes[self.pos];
                self.pos += 1;
                match b {
                    b'"' => return Ok(out),
                    b'\\' => {
                        let esc = *self
                            .bytes
                            .get(self.pos)
                            .ok_or_else(|| "truncated escape".to_string())?;
                        self.pos += 1;
                        match esc {
                            b'"' => out.push('"'),
                            b'\\' => out.push('\\'),
                            b'/' => out.push('/'),
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            _ => return Err(format!("unsupported escape \\{}", esc as char)),
                        }
                    }
                    _ => {
                        let ch = std::str::from_utf8(&self.bytes[self.pos - 1..])
                            .map_err(|_| "invalid utf-8".to_string())?
                            .chars()
                            .next()
                            .ok_or_else(|| "truncated char".to_string())?;
                        self.pos += ch.len_utf8() - 1;
                        out.push(ch);
                    }
                }
            }
            Err("unterminated string".to_string())
        }
        fn parse_u64(&mut self) -> Result<u64, String> {
            self.skip_ws();
            let start = self.pos;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
            std::str::from_utf8(&self.bytes[start..self.pos])
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or_else(|| format!("invalid integer at byte {start}"))
        }
        fn parse_val(&mut self) -> Result<JVal, String> {
            match self.peek().ok_or_else(|| "unexpected EOF".to_string())? {
                b'{' => {
                    self.pos += 1;
                    let mut entries = Vec::new();
                    if self.peek() == Some(b'}') {
                        self.pos += 1;
                        return Ok(JVal::Obj(entries));
                    }
                    loop {
                        let k = self.parse_str()?;
                        self.expect_byte(b':')?;
                        let v = self.parse_val()?;
                        entries.push((k, v));
                        match self.peek() {
                            Some(b',') => self.pos += 1,
                            Some(b'}') => {
                                self.pos += 1;
                                return Ok(JVal::Obj(entries));
                            }
                            _ => return Err("expected ',' or '}'".to_string()),
                        }
                    }
                }
                b'[' => {
                    self.pos += 1;
                    let mut items = Vec::new();
                    if self.peek() == Some(b']') {
                        self.pos += 1;
                        return Ok(JVal::Arr(items));
                    }
                    loop {
                        items.push(self.parse_val()?);
                        match self.peek() {
                            Some(b',') => self.pos += 1,
                            Some(b']') => {
                                self.pos += 1;
                                return Ok(JVal::Arr(items));
                            }
                            _ => return Err("expected ',' or ']'".to_string()),
                        }
                    }
                }
                b'"' => Ok(JVal::Str(self.parse_str()?)),
                b'0'..=b'9' => Ok(JVal::Num(self.parse_u64()?)),
                other => Err(format!("unexpected byte '{}'", other as char)),
            }
        }
    }

    fn parse_platform_str(s: &str) -> Result<RecognitionPlatform, String> {
        match s {
            "windows" => Ok(RecognitionPlatform::Windows),
            "macos" => Ok(RecognitionPlatform::Macos),
            "linux" => Ok(RecognitionPlatform::Linux),
            _ => Err(format!("unknown platform: {s}")),
        }
    }

    fn str_vec(val: &JVal, key: &str) -> Result<Vec<String>, String> {
        let arr = val
            .get(key)
            .and_then(JVal::as_arr)
            .ok_or_else(|| format!("missing array field '{key}'"))?;
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            out.push(
                item.as_str()
                    .ok_or_else(|| format!("non-string entry in '{key}'"))?
                    .to_string(),
            );
        }
        Ok(out)
    }

    fn rule_matcher_spec(
        matcher: MatchKind,
    ) -> (
        &'static str,
        Option<&'static str>,
        Vec<&'static str>,
        Vec<&'static str>,
    ) {
        match matcher {
            MatchKind::HomeSuffix(c) => ("anchored_parent", Some("home"), c.to_vec(), vec![]),
            MatchKind::OllamaModels => (
                "anchored_parent",
                Some("ollama_models_or_home"),
                vec![".ollama", "models"],
                vec![],
            ),
            MatchKind::HuggingFaceCache => (
                "anchored_parent",
                Some("xdg_or_home_cache"),
                vec![".cache", "huggingface"],
                vec![],
            ),
            MatchKind::CargoRegistry => (
                "anchored_parent",
                Some("cargo_or_home"),
                vec![".cargo", "registry"],
                vec![],
            ),
            MatchKind::NpmCache => (
                "anchored_parent",
                Some("local_app_data_or_home"),
                vec![".npm"],
                vec![],
            ),
            MatchKind::PnpmStore => (
                "anchored_parent",
                Some("platform_pnpm_store"),
                vec![".local", "share", "pnpm", "store"],
                vec![],
            ),
            MatchKind::PipCache => (
                "anchored_parent",
                Some("platform_pip_cache"),
                vec![".cache", "pip"],
                vec![],
            ),
            MatchKind::ParentSequence(c) => ("parent_sequence", None, c.to_vec(), vec![]),
            MatchKind::ParentSegment(s) => ("parent_segment", None, vec![s], vec![]),
            MatchKind::Extensions(e) => ("extension", None, vec![], e.to_vec()),
        }
    }

    fn verify_json_against_rules(json: &str, rules: &[RuleSpec]) -> Result<(usize, usize), String> {
        let root = MiniJson::new(json).parse_val()?;
        let arr = root
            .get("rules")
            .and_then(JVal::as_arr)
            .ok_or_else(|| "missing rules array".to_string())?;
        if arr.len() != rules.len() {
            return Err(format!(
                "rule count mismatch: json={} rust={}",
                arr.len(),
                rules.len()
            ));
        }

        let mut prev_priority = u16::MAX;
        let mut pos_executed = 0usize;
        let mut neg_executed = 0usize;

        for (entry, spec) in arr.iter().zip(rules.iter()) {
            let id = entry
                .get("id")
                .and_then(JVal::as_str)
                .ok_or_else(|| "missing id".to_string())?;
            if id != spec.id {
                return Err(format!("id mismatch: json={id} rust={}", spec.id));
            }
            let display_name = entry
                .get("display_name")
                .and_then(JVal::as_str)
                .ok_or_else(|| format!("{id}: missing display_name"))?;
            if display_name != spec.category.label {
                return Err(format!(
                    "{id}: display_name mismatch: json={display_name:?} rust={:?}",
                    spec.category.label
                ));
            }
            let explanation = entry
                .get("explanation")
                .and_then(JVal::as_str)
                .ok_or_else(|| format!("{id}: missing explanation"))?;
            if explanation != spec.category.hint {
                return Err(format!(
                    "{id}: explanation mismatch: json={explanation:?} rust={:?}",
                    spec.category.hint
                ));
            }
            let cat_group = entry
                .get("category")
                .and_then(JVal::as_str)
                .ok_or_else(|| format!("{id}: missing category"))?;
            if cat_group != spec.category_group {
                return Err(format!(
                    "{id}: category mismatch: json={cat_group} rust={}",
                    spec.category_group
                ));
            }
            let prio = entry
                .get("priority")
                .and_then(JVal::as_u64)
                .ok_or_else(|| format!("{id}: missing priority"))?;
            if prio != u64::from(spec.priority) {
                return Err(format!(
                    "{id}: priority mismatch: json={prio} rust={}",
                    spec.priority
                ));
            }
            if spec.priority > prev_priority {
                return Err(format!(
                    "{id}: precedence violation ({} > {})",
                    spec.priority, prev_priority
                ));
            }
            prev_priority = spec.priority;

            let json_plats: Vec<RecognitionPlatform> = str_vec(entry, "platforms")?
                .iter()
                .map(|s| parse_platform_str(s))
                .collect::<Result<_, _>>()?;
            if json_plats.as_slice() != spec.platforms {
                return Err(format!(
                    "{id}: platforms mismatch: json={json_plats:?} rust={:?}",
                    spec.platforms
                ));
            }

            let m = entry
                .get("match")
                .ok_or_else(|| format!("{id}: missing match"))?;
            let json_kind = m
                .get("kind")
                .and_then(JVal::as_str)
                .ok_or_else(|| format!("{id}: missing match.kind"))?;
            let json_anchor = m.get("anchor").and_then(JVal::as_str);
            let (exp_kind, exp_anchor, exp_comps, exp_exts) = rule_matcher_spec(spec.matcher);
            if json_kind != exp_kind {
                return Err(format!(
                    "{id}: match.kind mismatch: json={json_kind} rust={exp_kind}"
                ));
            }
            if json_anchor != exp_anchor {
                return Err(format!(
                    "{id}: anchor mismatch: json={json_anchor:?} rust={exp_anchor:?}"
                ));
            }
            if exp_kind == "extension" {
                let got_exts = str_vec(m, "extensions")?;
                let exp: Vec<String> = exp_exts.into_iter().map(ToString::to_string).collect();
                if got_exts != exp {
                    return Err(format!(
                        "{id}: extensions mismatch: json={got_exts:?} rust={exp:?}"
                    ));
                }
            } else {
                let got_comps = str_vec(m, "components")?;
                let exp: Vec<String> = exp_comps.into_iter().map(ToString::to_string).collect();
                if got_comps != exp {
                    return Err(format!(
                        "{id}: components mismatch: json={got_comps:?} rust={exp:?}"
                    ));
                }
            }

            // Execute EVERY JSON positive & negative example against the real Rust classifier!
            for ex in entry
                .get("positive_examples")
                .and_then(JVal::as_arr)
                .ok_or_else(|| format!("{id}: missing positive_examples"))?
            {
                let p =
                    parse_platform_str(ex.get("platform").and_then(JVal::as_str).unwrap_or(""))?;
                let path_str = ex.get("path").and_then(JVal::as_str).unwrap_or("");
                let got = classify_with_rules(
                    Path::new(path_str),
                    &test_anchors(p),
                    p == RecognitionPlatform::Windows,
                    p,
                );
                if got.id != id {
                    return Err(format!(
                        "{id}: positive example failed ({p:?} {path_str}): expected {id}, got {}",
                        got.id
                    ));
                }
                pos_executed += 1;
            }
            for ex in entry
                .get("negative_examples")
                .and_then(JVal::as_arr)
                .ok_or_else(|| format!("{id}: missing negative_examples"))?
            {
                let p =
                    parse_platform_str(ex.get("platform").and_then(JVal::as_str).unwrap_or(""))?;
                let path_str = ex.get("path").and_then(JVal::as_str).unwrap_or("");
                let got = classify_with_rules(
                    Path::new(path_str),
                    &test_anchors(p),
                    p == RecognitionPlatform::Windows,
                    p,
                );
                if got.id == id {
                    return Err(format!(
                        "{id}: negative example falsely matched ({p:?} {path_str})"
                    ));
                }
                neg_executed += 1;
            }
        }
        Ok((pos_executed, neg_executed))
    }

    #[test]
    fn json_spec_matches_rust_rules_semantically_and_executes_all_fixtures() {
        let json = include_str!("../data/recognition-rules.json");
        let (pos_count, neg_count) =
            verify_json_against_rules(json, RULES).expect("semantic parity + fixture execution");
        assert!(pos_count >= RULES.len(), "executed {pos_count} positives");
        assert!(neg_count >= RULES.len(), "executed {neg_count} negatives");
    }

    #[test]
    fn semantic_consistency_detects_platform_priority_component_and_copy_mutations() {
        let base = include_str!("../data/recognition-rules.json");

        let mut_platform = base.replacen(
            "\"platforms\": [\"macos\"]",
            "\"platforms\": [\"macos\", \"windows\"]",
            1,
        );
        assert!(verify_json_against_rules(&mut_platform, RULES)
            .unwrap_err()
            .contains("platforms mismatch"));

        let mut_priority = base.replacen("\"priority\": 90", "\"priority\": 91", 1);
        assert!(verify_json_against_rules(&mut_priority, RULES)
            .unwrap_err()
            .contains("priority mismatch"));

        let mut_component = base.replacen("\"steamapps\"", "\"steam_alt\"", 1);
        assert!(verify_json_against_rules(&mut_component, RULES)
            .unwrap_err()
            .contains("components mismatch"));

        let mut_ext = base.replacen("\"gguf\"", "\"gguf2\"", 1);
        assert!(verify_json_against_rules(&mut_ext, RULES)
            .unwrap_err()
            .contains("extensions mismatch"));

        let mut_label = base.replacen("\"Steam game files\"", "\"Steam files\"", 1);
        assert!(verify_json_against_rules(&mut_label, RULES)
            .unwrap_err()
            .contains("display_name mismatch"));

        let mut_expl = base.replacen(
            "Standardized local AI model weight format.",
            "Different explanation text.",
            1,
        );
        assert!(verify_json_against_rules(&mut_expl, RULES)
            .unwrap_err()
            .contains("explanation mismatch"));
    }

    #[test]
    fn p18_p19_p20_positives_negatives_and_precedence() {
        let linux = test_anchors(RecognitionPlatform::Linux);
        let mac = test_anchors(RecognitionPlatform::Macos);
        let win = test_anchors(RecognitionPlatform::Windows);

        // P18: every implemented rule matches its positive synthetic fixture.
        assert_eq!(
            classify_with_rules(
                Path::new("/Users/alex/Library/Developer/Xcode/DerivedData/App/Build.data"),
                &mac,
                false,
                RecognitionPlatform::Macos
            ),
            CATEGORY_XCODE_DERIVED_DATA
        );
        assert_eq!(
            classify_with_rules(
                Path::new("/home/alex/.ollama/models/blobs/sha256-sample"),
                &linux,
                false,
                RecognitionPlatform::Linux
            ),
            CATEGORY_OLLAMA_MODELS
        );
        assert_eq!(
            classify_with_rules(
                Path::new("/home/alex/.cache/huggingface/hub/models--demo/blob"),
                &linux,
                false,
                RecognitionPlatform::Linux
            ),
            CATEGORY_HUGGINGFACE_CACHE
        );
        assert_eq!(
            classify_with_rules(
                Path::new("/Users/alex/.lmstudio/models/demo/model.bin"),
                &mac,
                false,
                RecognitionPlatform::Macos
            ),
            CATEGORY_LM_STUDIO_MODELS
        );
        assert_eq!(
            classify_with_rules(
                Path::new("/home/alex/.custom-cargo/registry/cache/demo.crate"),
                &linux,
                false,
                RecognitionPlatform::Linux
            ),
            CATEGORY_CARGO_REGISTRY
        );
        assert_eq!(
            classify_with_rules(
                Path::new(r"C:\Users\alex\AppData\Local\npm-cache\_cacache\blob"),
                &win,
                true,
                RecognitionPlatform::Windows
            ),
            CATEGORY_NPM_CACHE
        );
        assert_eq!(
            classify_with_rules(
                Path::new(r"C:\Users\alex\AppData\Local\pnpm\store\v3\files\ab"),
                &win,
                true,
                RecognitionPlatform::Windows
            ),
            CATEGORY_PNPM_STORE
        );
        assert_eq!(
            classify_with_rules(
                Path::new("/Users/alex/Library/Caches/pip/wheels/demo.whl"),
                &mac,
                false,
                RecognitionPlatform::Macos
            ),
            CATEGORY_PIP_CACHE
        );
        assert_eq!(
            classify_with_rules(
                Path::new("/home/alex/.gradle/caches/modules-2/demo.jar"),
                &linux,
                false,
                RecognitionPlatform::Linux
            ),
            CATEGORY_GRADLE_CACHES
        );
        assert_eq!(
            classify_with_rules(
                Path::new("/home/alex/.m2/repository/org/example/demo.jar"),
                &linux,
                false,
                RecognitionPlatform::Linux
            ),
            CATEGORY_MAVEN_REPOSITORY
        );
        assert_eq!(
            classify_with_rules(
                Path::new("/home/alex/.android/cache/sdkbin-1"),
                &linux,
                false,
                RecognitionPlatform::Linux
            ),
            CATEGORY_ANDROID_SDK_CACHE
        );
        assert_eq!(
            classify_with_rules(
                Path::new(r"D:\SteamLibrary\steamapps\common\DemoGame\pak0.bin"),
                &win,
                true,
                RecognitionPlatform::Windows
            ),
            CATEGORY_STEAM_LIBRARY
        );
        assert_eq!(
            classify_with_rules(
                Path::new("/home/alex/app/node_modules/pkg/index.js"),
                &linux,
                false,
                RecognitionPlatform::Linux
            ),
            CATEGORY_NODE_MODULES
        );
        assert_eq!(
            classify_with_rules(
                Path::new("/home/alex/Downloads/demo-7b.gguf"),
                &linux,
                false,
                RecognitionPlatform::Linux
            ),
            CATEGORY_MODEL_WEIGHTS
        );
        assert_eq!(
            classify_with_rules(
                Path::new("/home/alex/Downloads/bundle.tar.gz"),
                &linux,
                false,
                RecognitionPlatform::Linux
            ),
            CATEGORY_ARCHIVES
        );
        assert_eq!(
            classify_with_rules(
                Path::new("/home/alex/Downloads/clip.MKV"),
                &linux,
                false,
                RecognitionPlatform::Linux
            ),
            CATEGORY_VIDEO
        );

        // P19: misleading generic folder names and wrong platforms never trigger false attribution.
        for misleading in [
            "/home/alex/models/demo.bin",
            "/home/alex/Chrome/data.bin",
            "/home/alex/target/release/app",
            "/home/alex/cache/data.bin",
            "/home/alex/Downloads/file.bin",
            "/home/alex/node_modules",
            "/home/alex/my_node_modules/index.js",
            "/home/alex/projects/ollama/models/file.bin",
            "/home/alex/steamapps/notes.txt",
            "/home/alex/weights/gguf.txt",
        ] {
            assert_eq!(
                classify_with_rules(
                    Path::new(misleading),
                    &linux,
                    false,
                    RecognitionPlatform::Linux
                ),
                CATEGORY_OTHER,
                "should not misclassify {misleading}"
            );
        }
        // Xcode DerivedData must not fire on Windows/Linux.
        assert_eq!(
            classify_with_rules(
                Path::new(r"C:\Users\alex\Library\Developer\Xcode\DerivedData\App\x"),
                &win,
                true,
                RecognitionPlatform::Windows
            ),
            CATEGORY_OTHER
        );

        // P20: higher-priority anchored rule beats lower-priority generic extension / segment rules.
        assert_eq!(
            classify_with_rules(
                Path::new("/home/alex/.ollama/models/demo.gguf"),
                &linux,
                false,
                RecognitionPlatform::Linux
            ),
            CATEGORY_OLLAMA_MODELS
        );
        assert_eq!(
            classify_with_rules(
                Path::new("/home/alex/app/node_modules/pkg/demo.tar.gz"),
                &linux,
                false,
                RecognitionPlatform::Linux
            ),
            CATEGORY_NODE_MODULES
        );
        assert_eq!(
            classify_with_rules(
                Path::new("/home/alex/app/node_modules/pkg/video.mp4"),
                &linux,
                false,
                RecognitionPlatform::Linux
            ),
            CATEGORY_NODE_MODULES
        );
    }
}
