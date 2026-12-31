//! Issues for the stand-in `gh` (`fake_gh.rs`): `gh api --include` calls of
//! the ticket source, answered from `issues/<owner>-<repo>.json` in the
//! fixtures' folder in the API's own shapes. A change is taken only for a
//! repository whose fixture says `"writes": true`; anything else is refused.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use canvas_common::paths::{format_rfc3339_ms, now_ms, parse_rfc3339_ms};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// One repository as the stand-in serves it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Fixture {
    pub writes: bool,
    /// As the API lists them.
    pub issues: Vec<Value>,
    /// (issue number, comment)
    pub comments: Vec<(u64, Value)>,
}

pub fn fixture_path(dir: &Path, owner: &str, repo: &str) -> PathBuf {
    dir.join("issues").join(format!("{owner}-{repo}.json"))
}

fn time(issue: &Value) -> u64 {
    issue["updated_at"].as_str().and_then(parse_rfc3339_ms).unwrap_or(0)
}

fn reply(status: &str, body: &Value) -> String {
    format!("HTTP/2.0 {status}\nContent-Type: application/json; charset=utf-8\r\nX-Ratelimit-Remaining: 4999\r\n\r\n{body}")
}

/// Answers one call: status line, headers and body, as `gh api --include`
/// prints them.
pub fn answer(dir: &Path, method: &str, path: &str, body: &str) -> Result<String> {
    let (route, query) = path.split_once('?').unwrap_or((path, ""));
    let query = |name: &str| query.split('&').filter_map(|p| p.split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v);
    let words: Vec<&str> = route.split('/').collect();
    let ["repos", owner, repo, rest @ ..] = words.as_slice() else { bail!("stand-in gh: unexpected api path {path}") };
    let not_found = || Ok(reply("404 Not Found", &json!({ "message": "Not Found" })));
    let file = fixture_path(dir, owner, repo);
    let Ok(bytes) = std::fs::read(&file) else { return not_found() };
    let mut fixture: Fixture = serde_json::from_slice(&bytes).context("unreadable fixture")?;
    let paged = |items: Vec<Value>| {
        let number = |name, or| query(name).and_then(|v| v.parse::<usize>().ok()).unwrap_or(or);
        let (size, page) = (number("per_page", 30), number("page", 1).max(1));
        Ok(reply("200 OK", &Value::Array(items.into_iter().skip(size * (page - 1)).take(size).collect())))
    };
    if method == "GET" && rest.is_empty() {
        return Ok(reply("200 OK", &json!({ "id": 42, "full_name": format!("{owner}/{repo}") })));
    }
    if method == "GET" && rest == ["issues"] {
        let since = query("since").and_then(parse_rfc3339_ms).unwrap_or(0);
        let mut found: Vec<Value> = fixture.issues.iter().filter(|i| time(i) >= since && (query("state") == Some("all") || i["state"] == "open")).cloned().collect();
        if query("sort") == Some("updated") {
            found.sort_by_key(time);
        }
        return paged(found);
    }
    let ["issues", number, rest @ ..] = rest else { bail!("stand-in gh: unexpected api path {path}") };
    let number: u64 = number.parse().with_context(|| format!("stand-in gh: unexpected api path {path}"))?;
    let Some(at) = fixture.issues.iter().position(|i| i["number"] == number) else { return not_found() };
    match (method, rest) {
        ("GET", []) => return Ok(reply("200 OK", &fixture.issues[at])),
        ("GET", ["comments"]) => return paged(fixture.comments.iter().filter(|(n, _)| *n == number).map(|(_, c)| c.clone()).collect()),
        ("PATCH", []) | ("POST", ["comments"]) if fixture.writes => {}
        _ => bail!("stand-in gh: {method} {route} is refused (only a fixture with \"writes\" takes a change)"),
    }
    let body: Value = serde_json::from_str(body).context("the body is not JSON")?;
    fixture.issues[at]["updated_at"] = format_rfc3339_ms(now_ms()).into();
    let answer = if method == "PATCH" {
        fixture.issues[at]["state"] = body["state"].clone();
        fixture.issues[at]["state_reason"] = body["state_reason"].clone();
        reply("200 OK", &fixture.issues[at])
    } else {
        let comment = json!({ "id": 9_000 + fixture.comments.len(), "user": { "login": "me" }, "body": body["body"], "created_at": format_rfc3339_ms(now_ms()) });
        fixture.comments.push((number, comment.clone()));
        fixture.issues[at]["comments"] = fixture.comments.iter().filter(|(n, _)| *n == number).count().into();
        reply("201 Created", &comment)
    };
    let temp = file.with_extension("tmp");
    std::fs::write(&temp, serde_json::to_vec_pretty(&fixture)?)?;
    std::fs::rename(&temp, &file)?;
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stand_in_serves_issues_and_takes_changes_only_where_it_may() {
        let dir = std::env::temp_dir().join(format!("cc-fake-issues-{}", uuid::Uuid::new_v4()));
        let issue = |n: u64, state: &str| json!({ "number": n, "title": "T", "state": state, "updated_at": "2026-12-01T10:00:00Z", "comments": 0 });
        let mut fixture = Fixture { writes: false, issues: vec![issue(1, "open"), issue(2, "closed")], comments: vec![] };
        let path = fixture_path(&dir, "example", "paint");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let write = |f: &Fixture| std::fs::write(&path, serde_json::to_vec(f).unwrap()).unwrap();
        write(&fixture);
        let call = |method: &str, path: &str, body: &str| answer(&dir, method, path, body);
        assert!(call("GET", "repos/example/none/issues", "").unwrap().starts_with("HTTP/2.0 404"));
        let open = call("GET", "repos/example/paint/issues?state=open&per_page=100&page=1", "").unwrap();
        assert!(open.starts_with("HTTP/2.0 200") && open.contains("\"number\":1") && !open.contains("\"number\":2"));
        assert!(call("GET", "repos/example/paint/issues?state=all&since=2026-12-02T00:00:00Z", "").unwrap().ends_with("[]"));
        for (method, path) in [("PATCH", "repos/example/paint/issues/1"), ("POST", "repos/example/paint/issues/1/comments"), ("DELETE", "repos/example/paint/issues/1"), ("GET", "user")] {
            assert!(call(method, path, "{}").unwrap_err().to_string().starts_with("stand-in gh"), "{method} {path}");
        }
        fixture.writes = true;
        write(&fixture);
        assert!(call("PATCH", "repos/example/paint/issues/1", r#"{"state":"closed","state_reason":"completed"}"#).unwrap().contains("\"closed\""));
        assert!(call("POST", "repos/example/paint/issues/1/comments", r#"{"body":"Done."}"#).unwrap().starts_with("HTTP/2.0 201"));
        assert!(call("GET", "repos/example/paint/issues/1", "").unwrap().contains("\"comments\":1"));
        assert!(call("DELETE", "repos/example/paint/issues/1", "").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
