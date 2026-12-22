//! Finds and calls `gh`, the GitHub CLI of the service's machine, with the
//! user's own sign-in. Pull requests (`prs.rs`) run its commands; the ticket
//! source calls the API through it ([`Api`]). It never prompts.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::agents::{self, config};

/// Names the program (else PATH, else the package managers' folders).
const PROGRAM_ENV: &str = "ATELIER_GH";
/// No prompts, no update checks, no colours.
pub(super) const ENV: &[(&str, &str)] = &[("GH_PROMPT_DISABLED", "1"), ("GH_NO_UPDATE_NOTIFIER", "1"), ("NO_COLOR", "1")];
/// One call at most.
const TIMEOUT: Duration = Duration::from_secs(60);

/// The program's file names on this system.
fn candidates() -> [String; 1] {
    [canvas_sys::host::exe_name("gh")]
}

/// The `gh` to run, or why there is none.
pub(super) fn program() -> Result<PathBuf, String> {
    let named = canvas_common::env::var_os(PROGRAM_ENV).map(PathBuf::from).filter(|p| p.is_file());
    let names = candidates();
    let found = named
        .or_else(|| names.iter().find_map(|n| super::find_on_path(n)))
        .or_else(|| names.iter().find_map(|n| agents::find_installed(n)))
        .ok_or("gh (GitHub CLI) is not installed on the service's machine")?;
    agents::ensure_not_batch(&found, PROGRAM_ENV).map_err(|e| e.to_string())?;
    Ok(found)
}

/// An answer of the API, whatever its status.
#[derive(Clone, Debug, Default, PartialEq)]
#[allow(dead_code)] // the ticket source reads it
pub(super) struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

#[allow(dead_code)]
impl Reply {
    /// A header by name, in any case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
}

/// Reads what `gh api --include` prints: the status line, the headers, an
/// empty line, the body. `None`: it is no such answer.
#[allow(dead_code)]
pub(super) fn parse_reply(stdout: &str) -> Option<Reply> {
    let (first, mut rest) = stdout.split_once('\n')?;
    let mut words = first.split_whitespace();
    let status = words.next().filter(|w| w.starts_with("HTTP/")).and(words.next())?.parse().ok()?;
    let mut headers = Vec::new();
    // The status line may end in "\n" and the headers in "\r\n".
    while !rest.is_empty() {
        let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
        rest = after;
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            headers.push((key.trim().to_owned(), value.trim().to_owned()));
        }
    }
    Some(Reply { status, headers, body: rest.to_owned() })
}

/// The API of a GitHub host. `Err`: no answer came (not signed in, no
/// network, no program); a refusal of the server is a [`Reply`].
#[allow(dead_code)]
pub(super) trait Api: Send {
    fn call(&self, host: &str, method: &str, path: &str, body: Option<&Value>) -> Result<Reply, String>;
}

/// [`Api`] through the user's `gh`.
#[allow(dead_code)]
pub(super) struct Gh;

/// The arguments of one call: never any text of a ticket.
fn arguments<'a>(host: &'a str, method: &'a str, path: &'a str, body: bool) -> Result<Vec<&'a str>, String> {
    // `gh` replaces `{owner}` in a path, and reads a word with '-' as an option.
    if [host, method, path].iter().any(|w| w.is_empty() || w.starts_with('-') || w.contains(['{', '}']) || w.chars().any(|c| c.is_control() || c.is_whitespace())) {
        return Err("not a call of the GitHub API".into());
    }
    let mut args = vec!["api", "--include", "--method", method, path, "--hostname", host];
    if body {
        args.extend(["--input", "-"]);
    }
    Ok(args)
}

fn call_program(program: &Path, host: &str, method: &str, path: &str, body: Option<&Value>) -> Result<Reply, String> {
    let body = body.map(Value::to_string);
    let args = arguments(host, method, path, body.is_some())?;
    let input = config::RunInput { env: ENV, clear_env: false, stdin: body.as_deref().map(str::as_bytes), timeout: TIMEOUT };
    let out = config::run_raw(&program.display().to_string(), &args, input).map_err(|e| format!("{e:#}"))?;
    parse_reply(&out.stdout).ok_or_else(|| out.error())
}

impl Api for Gh {
    fn call(&self, host: &str, method: &str, path: &str, body: Option<&Value>) -> Result<Reply, String> {
        call_program(&program()?, host, method, path, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_has_status_headers_and_body() {
        let reply = parse_reply("HTTP/2.0 403 Forbidden\r\nX-Ratelimit-Remaining: 0\r\nX-Ratelimit-Reset: 1793000600\r\n\r\n{\"message\":\"m\"}").unwrap();
        assert_eq!(reply.status, 403);
        assert_eq!(reply.header("x-ratelimit-reset"), Some("1793000600"));
        assert_eq!(reply.body, "{\"message\":\"m\"}");
        // The real program ends the status line with "\n" only; a body may hold empty lines.
        let reply = parse_reply("HTTP/2.0 200 OK\nDate: Mon, 21 Dec 2026 10:00:00 GMT\r\n\r\n[\n\n]").unwrap();
        assert_eq!((reply.status, reply.header("date"), reply.body.as_str()), (200, Some("Mon, 21 Dec 2026 10:00:00 GMT"), "[\n\n]"));
        assert_eq!(parse_reply("HTTP/2.0 204 No Content\r\n\r\n").unwrap().body, "");
        for text in ["", "{}", "HTTP/2.0\n\n", "gh version 2\n", "HTTP/2.0 x\n\n"] {
            assert_eq!(parse_reply(text), None, "{text:?}");
        }
    }

    #[test]
    fn the_name_of_gh_is_this_systems() {
        assert_eq!(candidates()[0], canvas_sys::host::exe_name("gh"));
    }

    #[test]
    fn a_call_has_no_text_of_a_ticket_in_its_arguments() {
        assert_eq!(arguments("github.com", "GET", "repos/example/paint/issues/7", false).unwrap(), ["api", "--include", "--method", "GET", "repos/example/paint/issues/7", "--hostname", "github.com"]);
        assert_eq!(arguments("github.com", "POST", "repos/example/paint/issues/7/comments", true).unwrap()[7..], ["--input", "-"]);
        for path in ["", "-X", "--jq", "repos/{owner}/x", "a b", "a\nb"] {
            assert!(arguments("github.com", "GET", path, false).is_err(), "{path:?}");
        }
        assert!(arguments("--jq", "GET", "repos/a/b", false).is_err());
    }
}
