//! Secrets of workers: `<home>/works/secrets.json` has each value sealed
//! (`canvas_sys::secret`), and everything else has only its name. The runner
//! opens them for the worker's environment and takes the values out of the
//! output ([`Redactor`]).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Why a secret is not there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoSecret {
    /// Nobody set it, or its text is damaged: a failure with its name.
    Missing(String),
    /// The store cannot be opened now: the step waits, and it is no try.
    Locked(String),
}

impl std::fmt::Display for NoSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            NoSecret::Missing(name) => write!(f, "The secret {name} is not set (atelier factory secret set {name})."),
            NoSecret::Locked(why) => write!(f, "The store of secrets cannot be opened now: {why}"),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Sealed {
    version: u32,
    secrets: BTreeMap<String, String>,
}

fn path(home: &Path) -> PathBuf {
    super::root(home).join("secrets.json")
}

fn read(home: &Path) -> io::Result<Sealed> {
    let sealed: Sealed = match std::fs::read(path(home)) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Sealed::default()),
        Err(e) => return Err(e),
    };
    if sealed.version > 1 { Err(io::Error::other("it is of a newer version of Atelier")) } else { Ok(sealed) }
}

fn is_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// Sets a secret. A value is one line of at least 6 characters: a shorter one
/// cannot be taken out of an output without damage to other words.
pub fn set(home: &Path, name: &str, value: &str) -> Result<(), String> {
    if !is_name(name) {
        return Err(format!("{name:?} is not a name for a secret (letters, digits, - _ .)."));
    }
    if value.len() < 6 || value.chars().any(char::is_control) {
        return Err("A secret is one line of 6 characters or more.".into());
    }
    let written = || -> io::Result<()> {
        super::make_dir(&super::root(home))?;
        let mut all = read(home)?;
        all.version = 1;
        all.secrets.insert(name.to_owned(), canvas_sys::secret::seal(home, value.as_bytes(), "Atelier worker secret")?);
        canvas_sys::fs::write_private(&path(home), &serde_json::to_vec_pretty(&all)?)
    };
    written().map_err(|e| format!("The secret {name} cannot be stored: {e}"))
}

pub fn get(home: &Path, name: &str) -> Result<String, NoSecret> {
    let all = read(home).map_err(|e| NoSecret::Locked(e.to_string()))?;
    let sealed = all.secrets.get(name).ok_or_else(|| NoSecret::Missing(name.to_owned()))?;
    let bytes = canvas_sys::secret::open(home, sealed).map_err(|e| if e.kind() == io::ErrorKind::InvalidData { NoSecret::Missing(name.to_owned()) } else { NoSecret::Locked(e.to_string()) })?;
    String::from_utf8(bytes).map_err(|_| NoSecret::Missing(name.to_owned()))
}

pub fn names(home: &Path) -> Vec<String> {
    read(home).map(|all| all.secrets.into_keys().collect()).unwrap_or_default()
}

/// A cleaner that knows every value of the store. One that is locked is an
/// error: its value could be in the text.
pub fn redactor(home: &Path) -> Result<Redactor, String> {
    let mut all = Vec::new();
    for name in read(home).map_err(|e| format!("the store of secrets cannot be read: {e}"))?.secrets.into_keys() {
        match get(home, &name) {
            Ok(value) => all.push((name, value)),
            // Nobody here can open it, so no worker got it.
            Err(NoSecret::Missing(_)) => {}
            Err(why) => return Err(why.to_string()),
        }
    }
    Ok(Redactor::new(&all))
}

/// How the tokens of well-known services begin.
const TOKENS: [&str; 24] = [
    "ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_", "glpat-", "sk-", "sk_live_", "sk_test_", "rk_live_", "xoxa-", "xoxb-", "xoxp-", "xoxr-", "xoxs-", "xapp-", "npm_", "pypi-", "hf_", "AKIA", "ASIA", "AIza", "eyJ",
];
const TOKEN_MIN: usize = 16;

/// `text` without words that look like a token of a well-known service.
fn without_tokens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let begins = !out.ends_with(|c: char| c.is_ascii_alphanumeric()) && TOKENS.iter().any(|begin| rest.starts_with(begin));
        let len = if begins { rest.find(|c: char| !(c.is_ascii_alphanumeric() || "-_.=+/".contains(c))).unwrap_or(rest.len()) } else { 0 };
        // A name such as `npm_config_registry` has no digit.
        if len >= TOKEN_MIN && rest[..len].contains(|c: char| c.is_ascii_digit()) {
            out.push_str("[token]");
            rest = &rest[len..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// Whether all secrets of a run can be opened: asked before the run starts,
/// so that a locked store holds the step.
pub fn ready(home: &Path, wanted: &[(String, String)]) -> Result<(), NoSecret> {
    wanted.iter().try_for_each(|(_, name)| get(home, name).map(drop))
}

/// `value` as it stands between the quotes of a JSON text.
fn in_json(value: &str) -> String {
    let text = Value::from(value).to_string();
    text[1..text.len() - 1].to_owned()
}

/// Takes the values of secrets out of a stream, also one that comes in parts.
#[derive(Clone, Default)]
pub struct Redactor {
    /// (value, what stands in its place), the longest first.
    secrets: Vec<(Vec<u8>, Vec<u8>)>,
    /// The end of the last part, which can be the start of a value.
    open: Vec<u8>,
}

impl Redactor {
    /// (name, value) of each secret.
    pub fn new(secrets: &[(String, String)]) -> Redactor {
        let mut secrets: Vec<_> = secrets
            .iter()
            .filter(|(_, value)| !value.is_empty())
            // Also as a program writes it in JSON.
            .flat_map(|(name, value)| [value.clone(), in_json(value)].map(|value| (value.into_bytes(), format!("[secret {name}]").into_bytes())))
            .collect();
        secrets.sort_by(|(a, _), (b, _)| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        secrets.dedup();
        Redactor { secrets, open: Vec::new() }
    }

    /// A whole text without the values and without tokens of known forms.
    pub fn text(&self, text: &str) -> String {
        let place = |text: String, (value, name): &(Vec<u8>, Vec<u8>)| text.replace(&*String::from_utf8_lossy(value), &String::from_utf8_lossy(name));
        without_tokens(&self.secrets.iter().fold(text.to_owned(), place))
    }

    /// Takes the values out of a file, in JSON also when they are written with
    /// other escapes. A file that cannot be cleaned is deleted; an error:
    /// it is still there.
    pub fn clean(&self, path: &Path, max: u64) -> io::Result<()> {
        let cleaned = || -> io::Result<()> {
            if std::fs::metadata(path)?.len() > max {
                return Err(io::Error::other("it is too large"));
            }
            let bytes = std::fs::read(path)?;
            let text = String::from_utf8_lossy(&bytes);
            let mut clean = self.text(&text);
            if let Ok(before) = serde_json::from_str::<Value>(&clean) {
                let after = self.value(before.clone());
                if after != before {
                    clean = after.to_string();
                }
            }
            if clean == text { Ok(()) } else { canvas_sys::fs::write_private(path, clean.as_bytes()) }
        };
        match cleaned() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(_) => std::fs::remove_file(path),
            Ok(()) => Ok(()),
        }
    }

    /// Each text in `value`, and nothing else: its form stays.
    pub fn texts(&self, value: Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.text(&text)),
            Value::Array(all) => all.into_iter().map(|value| self.texts(value)).collect(),
            Value::Object(all) => Value::Object(all.into_iter().map(|(name, value)| (self.text(&name), self.texts(value))).collect()),
            other => other,
        }
    }

    fn value(&self, value: Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.text(&text)),
            Value::Array(all) => all.into_iter().map(|value| self.value(value)).collect(),
            Value::Object(all) => Value::Object(all.into_iter().map(|(name, value)| (self.text(&name), self.value(value))).collect()),
            // A secret of digits only can stand as a number.
            Value::Number(n) if self.text(&n.to_string()) != n.to_string() => Value::String(self.text(&n.to_string())),
            other => other,
        }
    }

    /// What can be shown after `bytes` came.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        if self.secrets.is_empty() {
            return bytes.to_vec();
        }
        self.open.extend_from_slice(bytes);
        let mut out = Vec::with_capacity(self.open.len());
        let mut at = 0;
        while at < self.open.len() {
            let rest = &self.open[at..];
            // A longer secret that is not whole yet comes before a shorter one in it.
            match self.secrets.iter().find(|(value, _)| rest.starts_with(value) || value.starts_with(rest)) {
                Some((value, name)) if rest.len() >= value.len() => {
                    out.extend_from_slice(name);
                    at += value.len();
                }
                Some(_) => break,
                None => {
                    out.push(rest[0]);
                    at += 1;
                }
            }
        }
        self.open.drain(..at);
        out
    }

    /// The rest at the end of the stream. A part of a value is not shown.
    pub fn finish(&mut self) -> Vec<u8> {
        let rest = std::mem::take(&mut self.open);
        if rest.len() >= 4 { b"[part of a secret]".to_vec() } else { rest }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::testing::Temp;

    #[test]
    fn a_secret_is_stored_without_its_value() {
        let home = Temp::new("secrets");
        assert_eq!(get(&home, "tracker"), Err(NoSecret::Missing("tracker".into())));
        set(&home, "tracker", "s3cret-value").unwrap();
        set(&home, "other", "another-value").unwrap();
        assert_eq!(get(&home, "tracker").unwrap(), "s3cret-value");
        assert_eq!(names(&home), ["other", "tracker"]);
        assert!(!std::fs::read_to_string(path(&home)).unwrap().contains("s3cret"));
        for (name, value) in [("a b", "long-enough"), ("", "long-enough"), ("x", "short"), ("x", "two\nlines")] {
            assert!(set(&home, name, value).is_err(), "{name:?} {value:?}");
        }
    }

    #[test]
    fn a_locked_store_is_a_hold_and_not_a_try() {
        let home = Temp::new("locked");
        let wanted = [("KEY".to_owned(), "tracker".to_owned())];
        assert_eq!(ready(&home, &wanted), Err(NoSecret::Missing("tracker".into())));
        set(&home, "tracker", "s3cret-value").unwrap();
        assert_eq!(ready(&home, &wanted), Ok(()));
        // A store that cannot be read: here of a newer version.
        std::fs::write(path(&home), r#"{"version":2}"#).unwrap();
        assert!(matches!(ready(&home, &wanted), Err(NoSecret::Locked(_))));
        assert!(set(&home, "x", "long-enough").is_err());
        assert_eq!(std::fs::read(path(&home)).unwrap(), br#"{"version":2}"#);
    }

    #[test]
    fn a_file_loses_the_values_in_each_way_of_writing() {
        let temp = Temp::new("clean");
        let path = temp.join("report.json");
        let redactor = Redactor::new(&[("tracker".to_owned(), "s3\"cret/value".to_owned())]);
        for (text, clean) in [
            (r#"{"line":"a s3\"cret/value b"}"#, r#"{"line":"a [secret tracker] b"}"#),
            (r#"{"s3\u0022cret\/value":["\u00733\"cret/value"]}"#, r#"{"[secret tracker]":["[secret tracker]"]}"#),
            (r#"{"line":"s3\"cret/value"#, r#"{"line":"[secret tracker]"#),
            (r#"{ "line": "nothing" }"#, r#"{ "line": "nothing" }"#),
        ] {
            std::fs::write(&path, text).unwrap();
            redactor.clean(&path, 1_000).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), clean);
        }
        redactor.clean(&path, 5).unwrap();
        assert!(!path.exists(), "one that is too large to read");
        redactor.clean(&path, 5).unwrap();
    }

    #[test]
    fn tokens_of_known_forms_go_and_other_words_stay() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let clean = Redactor::new(&[]);
        assert_eq!(clean.text(&format!("use {token}, then \"{token}\"")), "use [token], then \"[token]\"");
        assert_eq!(clean.text(&format!("jwt eyJ{}.e30.x1", "a1".repeat(10))), "jwt [token]");
        for same in ["task-0123456789-0123456789", "npm_config_registry_address", "sk-1", "ghp_ä", "0123456789abcdef0123456789abcdef"] {
            assert_eq!(clean.text(same), same);
        }
    }

    #[test]
    fn a_value_is_taken_out_wherever_the_parts_end() {
        let secrets = [("short".to_owned(), "abcdef".to_owned()), ("long".to_owned(), "abcdefgh".to_owned())];
        let text = b"x abcdefgh y abcdef-ababcdef\nabcde";
        for size in 1..text.len() {
            let mut redactor = Redactor::new(&secrets);
            let mut out: Vec<u8> = text.chunks(size).flat_map(|part| redactor.feed(part)).collect();
            out.extend(redactor.finish());
            assert_eq!(String::from_utf8(out).unwrap(), "x [secret long] y [secret short]-ab[secret short]\n[part of a secret]", "parts of {size}");
        }
        assert_eq!(Redactor::new(&[]).feed(text), text);
    }
}
