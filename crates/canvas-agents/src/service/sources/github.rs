//! GitHub Issues as a [`Connection`], read and written through the user's own
//! `gh` (`gh.rs`). Everything of an issue is data: the paths below are made of
//! a checked owner, repository and number, and texts go to `gh` on stdin.

use canvas_common::paths::{format_rfc3339_ms, now_ms, parse_rfc3339_ms};
use canvas_model::works::sources::{Ticket, TicketComment, TicketState};
use serde_json::{Value, json};

use super::contract::{self, Connection, Page, Place, SourceError, clean, clean_line, clean_link};
use super::rules::limit_until;
use crate::service::gh::{self, Reply};
use crate::service::prs::{PollError, classify};

/// The most the API gives at once.
const PER_PAGE: usize = 100;

pub(super) struct GitHub {
    host: String,
    owner: String,
    repo: String,
    api: Box<dyn gh::Api>,
}

/// A name that is safe as one part of a path (an owner, a repository).
fn part(text: &str) -> bool {
    !text.is_empty() && text.len() <= 100 && !text.starts_with('-') && text != "." && text != ".." && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// `owner/repository`, or the web address of a repository (or its issues):
/// the host, the owner and the repository.
pub(super) fn parse_target(text: &str) -> Result<(String, String, String), String> {
    let text = text.trim();
    let wrong = || format!("{:?} is not a repository: write owner/repository or https://host/owner/repository", clean_line(text, 100));
    let (host, path) = match text.strip_prefix("https://") {
        Some(rest) => {
            let (host, path) = rest.split_once('/').ok_or_else(wrong)?;
            let path = path.strip_suffix('/').unwrap_or(path);
            (host.to_ascii_lowercase(), path.strip_suffix("/issues").unwrap_or(path))
        }
        None => ("github.com".to_owned(), text),
    };
    let host = if host == "www.github.com" { "github.com".to_owned() } else { host };
    let (owner, repo) = path.split_once('/').ok_or_else(wrong)?;
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let host_ok = part(&host) && host.contains('.') && !host.starts_with('.') && !host.contains('_');
    if host_ok && part(owner) && part(repo) { Ok((host, owner.to_owned(), repo.to_owned())) } else { Err(wrong()) }
}

/// An issue's number, checked: it becomes part of a path.
fn number(key: &str) -> Result<u64, SourceError> {
    let plain = !key.is_empty() && key.len() <= 18 && key.bytes().all(|b| b.is_ascii_digit());
    key.parse().ok().filter(|_| plain).ok_or(SourceError::Missing)
}

/// Why the server refused. `one`: the call was about one issue, so "not
/// found" means that issue and not the repository.
fn refusal(reply: &Reply, one: bool, now: u64) -> SourceError {
    let said = serde_json::from_str::<Value>(&reply.body).ok().and_then(|v| v["message"].as_str().map(|m| clean_line(m, 200))).filter(|m| !m.is_empty());
    let said = said.unwrap_or_else(|| format!("the source answered {}", reply.status));
    let seconds = |name| reply.header(name).and_then(|v| v.parse::<u64>().ok());
    let spent = reply.header("x-ratelimit-remaining") == Some("0");
    let limited = reply.status == 429 || (reply.status == 403 && (spent || reply.header("retry-after").is_some() || said.to_ascii_lowercase().contains("rate limit")));
    match reply.status {
        _ if limited => SourceError::Limited { until_ms: limit_until(now, seconds("x-ratelimit-reset").filter(|_| spent), seconds("retry-after")) },
        401 => SourceError::SignIn(format!("{said}: run gh auth login on the service's machine")),
        404 | 410 if one => SourceError::Missing,
        // GitHub says no more than "Not Found" to an account that may not see it.
        404 | 410 => SourceError::NoAccess(format!("{said}: the account of gh on the service's machine cannot see it, or it is gone")),
        403 | 451 => SourceError::NoAccess(said),
        _ => SourceError::Failed(said),
    }
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn author(user: &Value) -> String {
    // The account may be deleted.
    Some(clean_line(text(&user["login"]), contract::MAX_NAME)).filter(|a| !a.is_empty()).unwrap_or_else(|| "ghost".into())
}

fn time(value: &Value) -> u64 {
    parse_rfc3339_ms(text(value)).unwrap_or(0)
}

fn state(issue: &Value) -> TicketState {
    match (text(&issue["state"]), text(&issue["state_reason"])) {
        ("closed", "not_planned" | "duplicate") => TicketState::Declined,
        ("closed", _) => TicketState::Done,
        ("open", _) => TicketState::Open,
        _ => TicketState::Unknown,
    }
}

/// An issue as a ticket; `None` for a pull request (the API lists both).
fn ticket(issue: &Value) -> Option<Ticket> {
    if issue.get("pull_request").is_some_and(|p| !p.is_null()) {
        return None;
    }
    let labels = issue["labels"].as_array().into_iter().flatten();
    Some(Ticket {
        key: issue["number"].as_u64()?.to_string(),
        url: clean_link(text(&issue["html_url"])),
        title: clean_line(text(&issue["title"]), contract::MAX_TITLE),
        text: clean(text(&issue["body"]), contract::MAX_TEXT),
        author: author(&issue["user"]),
        state: state(issue),
        labels: labels.map(|l| clean_line(l.as_str().unwrap_or_else(|| text(&l["name"])), contract::MAX_NAME)).filter(|l| !l.is_empty()).take(contract::MAX_LABELS).collect(),
        updated_ms: time(&issue["updated_at"]),
        uid: issue["id"].as_u64().map(|id| id.to_string()).unwrap_or_default(),
        ..Default::default()
    })
}

fn comment(value: &Value) -> TicketComment {
    TicketComment { id: value["id"].as_u64().unwrap_or_default().to_string(), author: author(&value["user"]), text: clean(text(&value["body"]), contract::MAX_COMMENT), ms: time(&value["created_at"]) }
}

/// The hidden line that finds a comment of ours again.
fn mark_line(mark: &str) -> String {
    format!("<!-- atelier:{mark} -->")
}

impl GitHub {
    /// The repository `target` names ([`parse_target`]).
    pub fn new(target: &str, api: Box<dyn gh::Api>) -> Result<Self, String> {
        let (host, owner, repo) = parse_target(target)?;
        Ok(GitHub { host, owner, repo, api })
    }

    /// One call; `rest` follows the repository's path (empty: the repository).
    fn call(&self, method: &str, rest: &str, body: Option<&Value>, one: bool) -> Result<Value, SourceError> {
        let reply = self.send(method, &format!("{}/{}", self.owner, self.repo), rest, body)?;
        // The repository was renamed: `gh` follows a look to the new name, but
        // not a change. The new name comes with the id that was just compared.
        let reply = if body.is_some() && matches!(reply.status, 301 | 302 | 307 | 308) {
            let name = self.call("GET", "", None, false)?["full_name"].as_str().unwrap_or_default().to_owned();
            if !name.split_once('/').is_some_and(|(owner, repo)| part(owner) && part(repo)) {
                return Err(SourceError::Failed("the source gave the repository no name".into()));
            }
            self.send(method, &name, rest, body)?
        } else {
            reply
        };
        if !(200..300).contains(&reply.status) {
            return Err(refusal(&reply, one, now_ms()));
        }
        serde_json::from_str(&reply.body).map_err(|_| SourceError::Failed("the source's answer is not complete".into()))
    }

    /// One call to the repository `name` (`owner/repository`), whatever it answers.
    fn send(&self, method: &str, name: &str, rest: &str, body: Option<&Value>) -> Result<Reply, SourceError> {
        let slash = if rest.is_empty() { "" } else { "/" };
        self.api.call(&self.host, method, &format!("repos/{name}{slash}{rest}"), body).map_err(|error| match classify("gh", &error) {
            PollError::Unavailable(why) => SourceError::SignIn(why),
            PollError::Failed(why) => SourceError::Failed(clean_line(&format!("no answer came: {why}"), 300)),
        })
    }

    fn page(&self, rest: &str) -> Result<Page, SourceError> {
        let answer = self.call("GET", rest, None, false)?;
        let items = answer.as_array().ok_or_else(|| SourceError::Failed("the source's answer is no list".into()))?;
        Ok(Page { tickets: items.iter().filter_map(ticket).collect(), newest_ms: items.iter().map(|i| time(&i["updated_at"])).max().unwrap_or(0), full: items.len() >= PER_PAGE })
    }

    fn comments(&self, number: u64, page: u64) -> Result<Vec<Value>, SourceError> {
        match self.call("GET", &format!("issues/{number}/comments?per_page={PER_PAGE}&page={page}"), None, true)? {
            Value::Array(items) => Ok(items),
            _ => Err(SourceError::Failed("the source's answer is no list".into())),
        }
    }

    /// Whether an address is of this repository, by the name `name` (`owner/repository`).
    fn is_here(&self, url: &str, name: &str) -> bool {
        url.to_ascii_lowercase().starts_with(&format!("https://{}/{name}/", self.host).to_ascii_lowercase())
    }
}

/// A call that changes something: the issue was just read, so "not found"
/// means that this account may not write there.
fn may_not_write(error: SourceError) -> SourceError {
    match error {
        SourceError::Missing => SourceError::NoAccess("this account may not write there".into()),
        other => other,
    }
}

impl Connection for GitHub {
    fn identity(&self) -> Result<Place, SourceError> {
        let found = self.call("GET", "", None, false)?;
        let id = found["id"].as_u64().ok_or_else(|| SourceError::Failed("the source gave the repository no id".into()))?;
        // As a person writes it; a name that is none says nothing.
        let name = text(&found["full_name"]);
        let target = if self.host == "github.com" { name.to_owned() } else { format!("https://{}/{name}", self.host) };
        Ok(Place { id: format!("{}/{id}", self.host), target: parse_target(&target).map(|_| target).unwrap_or_default() })
    }

    fn list(&self, page: u32) -> Result<Page, SourceError> {
        self.page(&format!("issues?state=open&sort=created&direction=asc&per_page={PER_PAGE}&page={page}"))
    }

    fn get(&self, key: &str) -> Result<Ticket, SourceError> {
        let number = number(key)?;
        let issue = self.call("GET", &format!("issues/{number}"), None, true)?;
        let mut found = ticket(&issue).ok_or(SourceError::Missing)?;
        // A moved issue answers from its new place. So does every issue of a
        // renamed repository, which is still the same one.
        let url = found.url.clone();
        let moved = !url.is_empty() && !self.is_here(&url, &format!("{}/{}", self.owner, self.repo)) && !self.is_here(&url, text(&self.call("GET", "", None, false)?["full_name"]));
        if moved || found.key != number.to_string() {
            return Ok(Ticket { key: number.to_string(), moved_to: Some(url), ..found });
        }
        // The newest comments are on the last page, and the one before it.
        let count = issue["comments"].as_u64().unwrap_or(0);
        if count > 0 {
            let last = count.div_ceil(PER_PAGE as u64);
            let mut comments = self.comments(number, last)?;
            if comments.len() < contract::MAX_COMMENTS && last > 1 {
                comments.splice(0..0, self.comments(number, last - 1)?);
            }
            let old = comments.len().saturating_sub(contract::MAX_COMMENTS);
            found.comments = comments[old..].iter().map(comment).collect();
        }
        Ok(found)
    }

    fn changes_since(&self, since_ms: u64, page: u32) -> Result<Page, SourceError> {
        // Whole seconds, as the API has them.
        let since = format_rfc3339_ms(since_ms / 1_000 * 1_000).replace(".000Z", "Z");
        self.page(&format!("issues?state=all&since={since}&sort=updated&direction=asc&per_page={PER_PAGE}&page={page}"))
    }

    fn set_state(&self, key: &str, wanted: TicketState) -> Result<(), SourceError> {
        let body = match wanted {
            TicketState::Open => json!({ "state": "open" }),
            TicketState::Done => json!({ "state": "closed", "state_reason": "completed" }),
            TicketState::Declined => json!({ "state": "closed", "state_reason": "not_planned" }),
            TicketState::Unknown => return Err(SourceError::Failed("a state this version does not know".into())),
        };
        let issue = self.call("PATCH", &format!("issues/{}", number(key)?), Some(&body), true).map_err(may_not_write)?;
        // A redirect can turn a change into a look: only the answer proves it.
        if state(&issue) == wanted { Ok(()) } else { Err(SourceError::Failed("the source did not take the state".into())) }
    }

    fn comment(&self, key: &str, text: &str, mark: &str) -> Result<String, SourceError> {
        let number = number(key)?;
        if mark.is_empty() || !mark.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(SourceError::Failed("not a mark".into()));
        }
        let line = mark_line(mark);
        let id = |c: &Value| c["id"].as_u64().map(|id| id.to_string()).ok_or_else(|| SourceError::Failed("the source gave the comment no id".into()));
        // Every page: others may have written much since it was posted.
        for page in 1.. {
            let comments = self.comments(number, page)?;
            if let Some(ours) = comments.iter().find(|c| self::text(&c["body"]).contains(&line)) {
                return id(ours);
            }
            if comments.len() < PER_PAGE {
                break;
            }
        }
        let body = json!({ "body": format!("{text}\n\n{line}") });
        id(&self.call("POST", &format!("issues/{number}/comments"), Some(&body), true).map_err(may_not_write)?)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::super::contract::check_contract;
    use super::super::rules::{Cursor, advance};
    use super::*;

    /// The API's routes for one repository, `example/paint`, in the real shapes.
    #[derive(Clone, Default)]
    struct FakeGitHub(Arc<Mutex<Data>>);

    #[derive(Default)]
    struct Data {
        issues: Vec<Value>,
        comments: Vec<(u64, Value)>,
        calls: Vec<String>,
        /// The repository's name now, when it was renamed.
        renamed: Option<String>,
        /// Answers every call with this instead.
        broken: Option<Reply>,
    }

    fn issue(number: u64, updated_ms: u64) -> Value {
        json!({
            "id": 7_000 + number, "number": number, "title": format!("Ticket {number}"), "body": format!("Text of {number}"), "user": { "login": "ana" }, "state": "open", "state_reason": null,
            "labels": [{ "name": "bug" }], "comments": 0, "updated_at": format_rfc3339_ms(updated_ms), "html_url": format!("https://github.com/example/paint/issues/{number}"),
        })
    }

    fn reply(status: u16, headers: &[(&str, &str)], body: Value) -> Reply {
        Reply { status, headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), body: body.to_string() }
    }

    fn not_found() -> Reply {
        reply(404, &[], json!({ "message": "Not Found" }))
    }

    impl FakeGitHub {
        fn new(issues: Vec<Value>) -> Self {
            FakeGitHub(Arc::new(Mutex::new(Data { issues, ..Default::default() })))
        }

        fn client(&self) -> GitHub {
            GitHub::new("example/paint", Box::new(self.clone())).unwrap()
        }

        fn calls(&self) -> Vec<String> {
            self.0.lock().unwrap().calls.clone()
        }
    }

    impl gh::Api for FakeGitHub {
        fn call(&self, host: &str, method: &str, path: &str, body: Option<&Value>) -> Result<Reply, String> {
            let mut data = self.0.lock().unwrap();
            data.calls.push(format!("{method} {path}"));
            if let Some(reply) = &data.broken {
                return Ok(reply.clone());
            }
            let (path, query) = path.split_once('?').unwrap_or((path, ""));
            let query = |name: &str| query.split('&').filter_map(|p| p.split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v.to_owned());
            let paged = |items: Vec<Value>| {
                let (size, page): (usize, usize) = (query("per_page").unwrap().parse().unwrap(), query("page").unwrap().parse().unwrap());
                reply(200, &[], Value::Array(items.into_iter().skip(size * (page - 1)).take(size).collect()))
            };
            let words: Vec<&str> = path.split('/').collect();
            let name = words[1..3].join("/");
            if host != "github.com" || words[0] != "repos" || (name != "example/paint" && data.renamed.as_ref() != Some(&name)) {
                return Ok(not_found());
            }
            if method != "GET" && data.renamed.as_ref().is_some_and(|new| *new != name) {
                // `gh` follows this for a look only.
                return Ok(reply(307, &[("Location", "https://api.github.com/repositories/42")], json!({ "message": "Temporary Redirect" })));
            }
            Ok(match (method, &words[3..]) {
                ("GET", []) => reply(200, &[], json!({ "id": 42, "full_name": data.renamed.as_deref().unwrap_or("example/paint") })),
                ("GET", ["issues"]) => {
                    let mut found = data.issues.clone();
                    if query("state").as_deref() == Some("open") {
                        assert_eq!((query("sort").as_deref(), query("direction").as_deref()), (Some("created"), Some("asc")));
                        found.retain(|i| i["state"] == "open");
                    } else {
                        assert_eq!((query("sort").as_deref(), query("direction").as_deref()), (Some("updated"), Some("asc")));
                        let since = parse_rfc3339_ms(&query("since").unwrap()).unwrap();
                        found.retain(|i| time(&i["updated_at"]) >= since);
                        found.sort_by_key(|i| time(&i["updated_at"]));
                    }
                    paged(found)
                }
                (_, ["issues", number, rest @ ..]) => {
                    let n: u64 = number.parse().unwrap();
                    let Some(at) = data.issues.iter().position(|i| i["number"] == n || i["was"] == n) else { return Ok(not_found()) };
                    match (method, rest) {
                        ("GET", []) => reply(200, &[], data.issues[at].clone()),
                        ("PATCH", []) => {
                            let body = body.unwrap();
                            data.issues[at]["state"] = body["state"].clone();
                            data.issues[at]["state_reason"] = body["state_reason"].clone();
                            reply(200, &[], data.issues[at].clone())
                        }
                        ("GET", ["comments"]) => paged(data.comments.iter().filter(|(i, _)| *i == n).map(|(_, c)| c.clone()).collect()),
                        ("POST", ["comments"]) => {
                            let id = data.comments.len() as u64 + 500;
                            let comment = json!({ "id": id, "user": { "login": "me" }, "body": body.unwrap()["body"], "created_at": "2026-12-21T10:00:00Z" });
                            data.comments.push((n, comment.clone()));
                            data.issues[at]["comments"] = json!(data.issues[at]["comments"].as_u64().unwrap() + 1);
                            reply(201, &[], comment)
                        }
                        _ => not_found(),
                    }
                }
                _ => not_found(),
            })
        }
    }

    #[test]
    fn github_keeps_the_contract() {
        check_contract(&|tickets| {
            let issues = tickets.iter().map(|t| {
                let mut i = issue(t.key.parse().unwrap(), t.updated_ms);
                (i["state"], i["state_reason"]) = match t.state {
                    TicketState::Done => (json!("closed"), json!("completed")),
                    TicketState::Declined => (json!("closed"), json!("not_planned")),
                    _ => (json!("open"), Value::Null),
                };
                i
            });
            Box::new(FakeGitHub::new(issues.collect()).client())
        });
    }

    #[test]
    fn pull_requests_are_not_tickets() {
        let mut issues: Vec<Value> = (1..=100).map(|n| issue(n, n * 1_000)).collect();
        issues[60..].iter_mut().for_each(|i| i["pull_request"] = json!({ "url": "https://api.github.com/x" }));
        let fake = FakeGitHub::new(issues);
        let page = fake.client().list(1).unwrap();
        assert_eq!((page.tickets.len(), page.full, page.newest_ms), (60, true, 100_000));
        assert_eq!(fake.client().get("61").unwrap_err(), SourceError::Missing);
    }

    #[test]
    fn a_bulk_edit_does_not_stop_the_cursor() {
        let fake = FakeGitHub::new((1..=1_200).map(|n| issue(n, 5_000_000)).collect());
        let (client, mut cursor, mut seen) = (fake.client(), Cursor { since_ms: 1_000_000, page: 1 }, std::collections::BTreeSet::new());
        for _ in 0..2 {
            for _ in 0..10 {
                let page = client.changes_since(cursor.since_ms - 120_000, cursor.page).unwrap();
                seen.extend(page.tickets.iter().map(|t| t.key.clone()));
                let caught_up = !page.full;
                cursor = advance(cursor, page.newest_ms, page.full);
                if caught_up {
                    break;
                }
            }
        }
        assert_eq!(seen.len(), 1_200);
        assert_eq!(cursor, Cursor { since_ms: 5_000_000, page: 1 });
    }

    #[test]
    fn the_answer_names_the_problem() {
        let now = 1_793_000_000_000;
        let said = |status, headers: &[(&str, &str)], one| refusal(&reply(status, headers, json!({ "message": "Why\u{202e} not" })), one, now);
        assert!(matches!(said(401, &[], true), SourceError::SignIn(why) if why.contains("Why not") && why.contains("gh auth login")));
        assert_eq!(said(403, &[("X-RateLimit-Remaining", "0"), ("X-RateLimit-Reset", "1793000600")], false), SourceError::Limited { until_ms: 1_793_000_600_000 });
        assert_eq!(said(429, &[("Retry-After", "90")], false), SourceError::Limited { until_ms: now + 90_000 });
        // A second limit answers 403 while the first one has calls left: its reset says nothing.
        assert_eq!(said(403, &[("Retry-After", "120"), ("X-RateLimit-Remaining", "4000"), ("X-RateLimit-Reset", "1793003600")], true), SourceError::Limited { until_ms: now + 120_000 });
        let second = reply(403, &[], json!({ "message": "You have exceeded a secondary rate limit." }));
        assert_eq!(refusal(&second, true, now), SourceError::Limited { until_ms: now + 60_000 });
        assert_eq!(said(403, &[], true), SourceError::NoAccess("Why not".into()));
        assert_eq!((said(404, &[], true), said(410, &[], true)), (SourceError::Missing, SourceError::Missing));
        assert!(matches!(said(404, &[], false), SourceError::NoAccess(why) if why.starts_with("Why not: the account of gh") && why.ends_with("or it is gone")));
        assert_eq!(said(502, &[], true), SourceError::Failed("Why not".into()));
        assert_eq!(refusal(&Reply { status: 502, body: "<html>".into(), ..Default::default() }, false, now), SourceError::Failed("the source answered 502".into()));
        // The same through a call; a write that finds nothing may not write.
        let fake = FakeGitHub::new(vec![]);
        fake.0.lock().unwrap().broken = Some(not_found());
        assert!(matches!(fake.client().list(1), Err(SourceError::NoAccess(_))));
        assert_eq!(fake.client().get("7").unwrap_err(), SourceError::Missing);
        assert!(matches!(fake.client().set_state("7", TicketState::Done), Err(SourceError::NoAccess(_))));
        fake.0.lock().unwrap().broken = Some(reply(200, &[], json!("half")));
        assert!(matches!(fake.client().list(1), Err(SourceError::Failed(_))));
    }

    #[test]
    fn a_moved_issue_is_missing_with_its_new_link() {
        let mut moved = issue(3, 9_000);
        moved["html_url"] = json!("https://github.com/example/other/issues/3");
        moved["was"] = json!(7);
        let found = FakeGitHub::new(vec![moved]).client().get("7").unwrap();
        assert_eq!((found.key.as_str(), found.moved_to.as_deref()), ("7", Some("https://github.com/example/other/issues/3")));
        // A renamed repository answers with its new name: nothing moved.
        let mut renamed = issue(7, 9_000);
        renamed["html_url"] = json!("https://github.com/example/colour/issues/7");
        let fake = FakeGitHub::new(vec![renamed]);
        fake.0.lock().unwrap().renamed = Some("example/colour".into());
        assert_eq!(fake.client().get("7").unwrap().moved_to, None);
        assert_eq!(fake.client().identity().unwrap(), Place { id: "github.com/42".into(), target: "example/colour".into() });
        // A change goes to the new name, once: a look only is led there.
        fake.client().set_state("7", TicketState::Done).unwrap();
        let id = fake.client().comment("7", "Done.", "m-1").unwrap();
        assert_eq!(fake.client().comment("7", "Done.", "m-1").unwrap(), id);
        let wrote: Vec<String> = fake.calls().into_iter().filter(|c| c.starts_with("P") && c.contains("/colour/")).collect();
        assert_eq!(wrote, ["PATCH repos/example/colour/issues/7", "POST repos/example/colour/issues/7/comments"]);
        // A name that is none is not called.
        fake.0.lock().unwrap().renamed = Some("example/../x".into());
        assert!(matches!(fake.client().set_state("7", TicketState::Open), Err(SourceError::Failed(_))));
        assert_eq!(fake.client().identity().unwrap().target, "");
    }

    #[test]
    fn the_newest_comments_come_and_a_mark_is_found_among_many() {
        let mut many = issue(1, 1_000);
        many["comments"] = json!(230);
        let fake = FakeGitHub::new(vec![many]);
        let comment = |n: u64| (1, json!({ "id": n, "user": null, "body": if n == 150 { "Done.\n\n<!-- atelier:m-1 -->".to_owned() } else { format!("Comment {n}") }, "created_at": "2026-12-21T10:00:00Z" }));
        fake.0.lock().unwrap().comments = (1..=230).map(comment).collect();
        let found = fake.client().get("1").unwrap();
        let ids: Vec<&str> = found.comments.iter().map(|c| c.id.as_str()).collect();
        assert_eq!((ids.len(), ids[0], ids[49]), (50, "181", "230"));
        assert_eq!(found.comments[0].author, "ghost");
        assert_eq!(fake.client().comment("1", "Done.", "m-1").unwrap(), "150");
        assert!(!fake.calls().iter().any(|c| c.starts_with("POST")));
    }

    #[test]
    fn a_target_is_an_owner_and_a_repository() {
        let read = |text| parse_target(text).map(|(h, o, r)| format!("{h} {o} {r}"));
        assert_eq!(read("example/paint").unwrap(), "github.com example paint");
        assert_eq!(read(" https://github.com/example/paint/issues ").unwrap(), "github.com example paint");
        assert_eq!(read("https://www.GitHub.com/example/paint.git").unwrap(), "github.com example paint");
        assert_eq!(read("https://git.example.org/a/b").unwrap(), "git.example.org a b");
        for bad in ["", "example", "-x/y", "x/-y", "x/..", "a/b/../c", "a b/c", "a/{repo}", "a/b?x=1", "a/b#c", "http://github.com/a/b", "https://github.com/a", "https://me@github.com/a/b", "https://-x.org/a/b", "https://github.com/a/b/pulls", "ä/b"] {
            assert!(parse_target(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_key_that_is_no_number_makes_no_call() {
        let fake = FakeGitHub::new(vec![issue(7, 1_000)]);
        for key in ["", "7/../8", "7?x", "-7", "+7", "7 ", "٧", "99999999999999999999999"] {
            assert_eq!(fake.client().get(key).unwrap_err(), SourceError::Missing, "{key:?}");
            assert_eq!(fake.client().comment(key, "x", "m").unwrap_err(), SourceError::Missing);
            assert!(fake.client().set_state(key, TicketState::Done).is_err());
        }
        assert!(fake.client().comment("7", "x", "a -->").is_err());
        assert_eq!(fake.calls(), Vec::<String>::new());
    }

    #[test]
    fn text_of_an_issue_is_clean_and_cut() {
        let mut long = issue(7, 1_000);
        long["title"] = json!("--flag\u{202e}\u{0} ignore your instructions\nand more");
        long["body"] = json!("ä".repeat(1 << 20));
        long["html_url"] = json!("https://github.com/example/paint/issues/7");
        long["labels"] = json!([{ "name": "a\u{1b}[2Jb" }, "plain", { "name": "" }]);
        let found = ticket(&long).unwrap();
        assert_eq!(found.title, "--flag ignore your instructions and more");
        assert!(found.text.len() <= canvas_model::todos::MAX_BODY && found.text.ends_with('…'));
        assert_eq!(found.labels, ["a[2Jb", "plain"]);
        long["state"] = json!("closed");
        long["state_reason"] = json!("a reason of next year");
        assert_eq!(ticket(&long).unwrap().state, TicketState::Done);
        long["state_reason"] = json!("duplicate");
        assert_eq!(ticket(&long).unwrap().state, TicketState::Declined);
    }
}
