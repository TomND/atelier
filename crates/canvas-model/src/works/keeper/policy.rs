//! A rule answers only a Keeper start, never an agent's question or a retry.
use super::queue::{ItemRec, WorkItem};
use super::standing::StandingAction;
use super::state::Facts;

fn work_branch(branch: &str) -> bool {
    let branch = branch.strip_prefix("refs/heads/").unwrap_or(branch);
    !branch.is_empty() && !matches!(branch.to_ascii_lowercase().as_str(), "main" | "master" | "head" | "release" | "production" | "trunk")
        && !branch.starts_with(['-', '/']) && !branch.contains("..") && branch.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
}

pub(super) fn rule(facts: &Facts, item: &WorkItem, rec: &ItemRec) -> Option<String> {
    let h = &rec.hint;
    if !facts.approved || rec.ran.is_some() || rec.used.is_some() || rec.logged.is_some() || rec.yes.is_some() || !rec.changed.is_empty()
        || h.money || h.rules || h.rights || h.deletes || rec.seen.changed_rules || rec.seen.unknown || rec.seen.outside_folder || rec.seen.deleted_files > 0
    { return None; }
    let rights = &facts.file.more.rights;
    let may = |name: &str| rights.iter().any(|r| r == name);
    let requested = item.owner_request.as_ref().map(|id| format!("owner request {id}"));
    let kind = if h.kind.is_empty() { item.kind.as_str() } else { h.kind.as_str() };
    let text = format!("{} {}", item.title, crate::works::need_text(&item.text)).to_lowercase();
    let has = |word: &str| text.split(|c: char| !c.is_alphanumeric()).any(|s| s == word);
    // A fault mentioning the release screen, permissions or the push button
    // describes the bug. A declared action still has to match its own rule.
    if item.discovery && !h.publishes && matches!(h.action, None | Some(StandingAction::Unknown)) && !matches!(kind, "merge" | "publish" | "release") {
        return Some("factory finding".into());
    }
    let external = ["release", "deploy", "email", "mail", "post", "publish", "delete", "pay", "purchase", "permissions", "rights", "rules"].iter().any(|w| has(w));
    match &h.action {
        Some(StandingAction::Push { remote, branch }) if remote == "origin" && work_branch(branch) => {
            if may("push-branches") { return Some("may: push-branches".into()); }
            // A worker's report of an unexpected push is not a plan for another push.
            return requested.or_else(|| (item.discovery || rec.maker_run.is_none() && item.goal.as_ref().is_some_and(|id| facts.items.iter().any(|g| g.id == *id && g.level == crate::todos::Level::Goal))).then(|| "work branch".into()));
        }
        Some(StandingAction::MergeAfter { check, .. }) => {
            return (may("merge-prs") && facts.passed.iter().any(|(id, name)| *id == item.id && name == check)).then(|| "may: merge-prs".into());
        }
        Some(StandingAction::Publish { place }) if place == "devlog" && may("post-devlog") => return Some("may: post-devlog".into()),
        Some(StandingAction::Publish { place }) if matches!(place.as_str(), "open-pr" | "open-prs") => return Some("open-prs".into()),
        Some(StandingAction::Unknown) | None => {}
        _ => return None,
    }
    if may(kind) && (kind.starts_with("run-") || kind == "post-devlog" || kind == "open-prs") { return Some(format!("may: {kind}")); }
    if external || has("main") || has("master") { return None; }
    if matches!(kind, "open-pr" | "open-prs" | "pull-request") || text.contains("open a pull request") { return Some("open-prs".into()); }
    if has("merge") || kind == "merge" { return may("merge-prs").then(|| "may: merge-prs".into()); }
    if h.publishes || has("push") {
        if !(has("branch") && has("origin") && has("push") || has("playtest") && requested.is_some()) { return None; }
        return Some("work branch".into());
    }
    requested.or_else(|| item.discovery.then(|| "factory finding".into()))
}
