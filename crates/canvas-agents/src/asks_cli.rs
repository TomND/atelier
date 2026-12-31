//! `atelier ask`: ask or answer the revision shown on the Factory page.
//!
//! It checks what it can, posts one request for the service (the bus inbox,
//! as `atelier todo` does) and waits for its answer while the service runs:
//! `{"op": "new", "ask": NewAsk}`, `{"op": "list"}`, `{"op": "show", "id"}`,
//! `{"op": "withdraw", "id"}`. The service says who asks. A run of a factory is
//! no session of the canvas, so its request also names its `factory`. The
//! answer's data is the list of open questions (`list`) or the question (`show`).

use std::path::Path;

use anyhow::{Context, Result, bail};
use canvas_model::works::{ASK_REQUEST, Ask, AskKind, MAX_ASK_CHOICES, NewAsk};
use serde_json::json;

use crate::prs_cli::Answer;
use crate::reports::Identity;

const USAGE: &str = "usage: atelier ask TITLE --why TEXT --no-answer TEXT [--kind decide|approve|do]
                   [--choice TEXT]… [--recommend N] [--no-undo]
                   [--goal ID] [--step ID] [--round ID]
       atelier ask list [--format json] · ask show ID · ask answer ID REV CHOICE [NOTE] · ask withdraw ID";

const EXAMPLE: &str = "atelier ask \"Export format: PNG only, or also SVG?\" --why \"The export step needs the format.\" --choice \"PNG only\" --choice \"PNG and SVG\" --recommend 1 --no-answer \"The export waits; other work goes on.\"";

/// Runs `atelier ask WORDS…`.
pub fn run(home: &Path, words: &[&str], options: &[(String, String)], flags: &[String]) -> Result<()> {
    println!("{}", execute(home, words, options, flags, &Identity::from_env())?);
    Ok(())
}

/// The command's text for `who`.
pub fn execute(home: &Path, words: &[&str], options: &[(String, String)], flags: &[String], who: &Identity) -> Result<String> {
    let option = |name: &str| options.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.trim()).filter(|v| !v.is_empty());
    let post = |mut data: serde_json::Value| {
        if !who.factory.is_empty() {
            data["factory"] = who.factory.clone().into();
        }
        crate::prs_cli::ask_from(home, ASK_REQUEST, &who.session, data)
    };
    match words {
        [] => bail!("{USAGE}"),
        ["answer", id, rev, choice, note @ ..] => {
            let rev = rev.parse::<u64>().context("REV must be the revision shown by ask show")?;
            let choice = choice.parse::<u8>().ok().and_then(|n| n.checked_sub(1)).context("choices start at 1")?;
            answered(post(json!({ "op": "answer", "id": id, "rev": rev, "choice": choice, "note": note.join(" ") }))?)?;
            Ok(format!("Answered {id}."))
        }
        ["answer", ..] => bail!("{USAGE}"),
        ["list"] => {
            let data = answered(post(json!({ "op": "list" }))?)?;
            let asks: Vec<Ask> = read(data)?;
            if option("format").is_some_and(|f| f.eq_ignore_ascii_case("json")) {
                return Ok(serde_json::to_string_pretty(&asks)?);
            }
            Ok(if asks.is_empty() { "No open question.".into() } else { asks.iter().map(line).collect::<Vec<_>>().join("\n") })
        }
        ["show", id] => {
            let data = answered(post(json!({ "op": "show", "id": id }))?)?;
            Ok(shown(&read(data)?))
        }
        ["withdraw", id] => {
            answered(post(json!({ "op": "withdraw", "id": id }))?)?;
            Ok(format!("The question {id} is taken back."))
        }
        ["list" | "show" | "withdraw", ..] => bail!("{USAGE}"),
        title => {
            let ask = question(home, &title.join(" "), options, flags, who)?;
            match post(json!({ "op": "new", "ask": ask }))? {
                None => Ok("The question is queued: the Atelier service is not running, or it did not answer in time. The service takes it when it runs. Do not ask again.".into()),
                Some(answer) if answer.ok => Ok(answer.message),
                Some(answer) => bail!("Atelier refused: {}", answer.message),
            }
        }
    }
}

/// The service's answer to a question about questions, which needs one.
fn answered(answer: Option<Answer>) -> Result<Option<serde_json::Value>> {
    match answer {
        Some(answer) if answer.ok => Ok(answer.data),
        Some(answer) => bail!("Atelier refused: {}", answer.message),
        None => bail!("the Atelier service is not running, or it did not answer in time"),
    }
}

/// What the service sent. What cannot be read is never "no question".
pub(crate) fn read<T: serde::de::DeserializeOwned>(data: Option<serde_json::Value>) -> Result<T> {
    let data = data.context("the service did not send the questions: restart it after an update of Atelier")?;
    serde_json::from_value(data).context("the service sent questions that this command cannot read")
}

/// The new ask, checked; an error names the option and gives an example.
fn question(home: &Path, title: &str, options: &[(String, String)], flags: &[String], who: &Identity) -> Result<NewAsk> {
    let option = |name: &str| options.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.trim()).filter(|v| !v.is_empty());
    let need = |name: &str, what: &str| option(name).map(str::to_owned).ok_or_else(|| anyhow::anyhow!("--{name} is missing: {what}. Example:\n  {EXAMPLE}"));
    let mut choices: Vec<String> = options.iter().filter(|(k, _)| k == "choice").map(|(_, v)| v.trim().to_owned()).filter(|v| !v.is_empty()).collect();
    let kind = match option("kind").unwrap_or("decide").to_ascii_lowercase().as_str() {
        "decide" => AskKind::Decide,
        "approve" => AskKind::Approve,
        "do" => AskKind::Do,
        other => bail!("--kind {other}: use decide (which one?), approve (yes or no) or do (something only the person can do). Example:\n  {EXAMPLE}"),
    };
    let reason = need("why", "say why you need an answer")?;
    let no_answer = need("no-answer", "say what happens while nobody answers")?;
    if choices.is_empty() {
        choices = match kind {
            AskKind::Approve => vec!["Approve".into(), "Decline".into()],
            AskKind::Do => vec!["Done".into(), "Not now".into()],
            _ => Vec::new(),
        };
    }
    if !(2..=MAX_ASK_CHOICES).contains(&choices.len()) {
        bail!("--choice: a question has 2 to {MAX_ASK_CHOICES} choices, not {}. Example:\n  {EXAMPLE}", choices.len());
    }
    let recommended = match option("recommend") {
        None => None,
        Some(n) => match n.parse::<u8>() {
            Ok(n) if (1..=choices.len()).contains(&usize::from(n)) => Some(n - 1),
            _ => bail!("--recommend {n}: give the number of a choice, 1 to {}. Example:\n  {EXAMPLE}", choices.len()),
        },
    };
    let work = crate::reports::work_refs(home, who, option("goal"), None, option("round"))?;
    let ask = NewAsk {
        kind,
        title: title.split_whitespace().collect::<Vec<_>>().join(" "),
        reason,
        choices,
        recommended,
        no_answer,
        undo: !flags.iter().any(|f| f == "no-undo"),
        goal: work.goal,
        todo: option("step").unwrap_or(&who.step).to_owned(),
        round: work.round,
        ..NewAsk::default()
    };
    ask.validate().map_err(anyhow::Error::msg)?;
    Ok(ask)
}

fn line(ask: &Ask) -> String {
    let times = if ask.times > 1 { format!(" (asked {} times)", ask.times) } else { String::new() };
    format!("{}  {}{times}", ask.id, ask.new.title)
}

fn shown(ask: &Ask) -> String {
    let mut out = vec![line(ask), format!("Revision: {}", ask.rev), format!("Why: {}", ask.new.reason)];
    for (i, choice) in ask.new.choices.iter().enumerate() {
        let mark = if ask.new.recommended == Some(i as u8) { " (recommended)" } else { "" };
        out.push(format!("  {} {choice}{mark}", i + 1));
    }
    if !ask.new.no_answer.is_empty() {
        out.push(format!("With no answer: {}", ask.new.no_answer));
    }
    out.push(match &ask.answer {
        _ if ask.withdrawn => "It was taken back.".into(),
        None => "No answer yet.".into(),
        Some(answer) => {
            let choice = answer.choice.and_then(|c| ask.new.choices.get(usize::from(c)).cloned()).unwrap_or_default();
            let words = [choice, answer.text.clone()].into_iter().filter(|w| !w.is_empty()).collect::<Vec<_>>().join(": ");
            if answer.taken { format!("Taken without a person: {words}") } else { format!("Answer: {words} ({})", answer.by) }
        }
    });
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(name: &str) -> std::path::PathBuf {
        let home = std::env::temp_dir().join(format!("atelier-ask-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    fn options(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    const GOOD: [(&str, &str); 4] = [("why", "The export needs it."), ("no-answer", "It waits."), ("choice", "PNG"), ("choice", "SVG")];

    fn ask(home: &Path, given: &[(&str, &str)]) -> Result<NewAsk> {
        question(home, "Export  format?", &options(given), &[], &Identity::default())
    }

    #[test]
    fn a_question_is_checked_before_it_goes_out() {
        let home = home("check");
        let without = |name: &str| GOOD.into_iter().filter(|(k, _)| *k != name).collect::<Vec<_>>();
        let mut five = GOOD.to_vec();
        five.extend([("choice", "a"), ("choice", "b"), ("choice", "c")]);
        let mut third = GOOD.to_vec();
        third.push(("recommend", "3"));
        let mut one = without("choice");
        one.push(("choice", "PNG"));
        for (given, named) in [(without("why"), "--why"), (without("no-answer"), "--no-answer"), (one, "--choice"), (five, "--choice"), (without("choice"), "--choice"), (third, "--recommend 3")] {
            let error = ask(&home, &given).unwrap_err().to_string();
            assert!(error.starts_with(named) && error.contains("Example:\n  atelier ask"), "{error}");
        }
        assert!(!home.join("bus").exists(), "nothing went out");
        // The example of every error is itself right.
        let example = options(&[("why", "The export step needs the format."), ("choice", "PNG only"), ("choice", "PNG and SVG"), ("recommend", "1"), ("no-answer", "The export waits; other work goes on.")]);
        let good = question(&home, "Export format: PNG only, or also SVG?", &example, &[], &Identity::default()).unwrap();
        assert_eq!((good.recommended, good.choices.len(), good.undo), (Some(0), 2, true));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn defaults_by_kind() {
        let home = home("kind");
        let of = |kind: &str| ask(&home, &[("why", "x"), ("no-answer", "y"), ("kind", kind)]).unwrap().choices;
        assert_eq!(of("approve"), ["Approve", "Decline"]);
        assert_eq!(of("do"), ["Done", "Not now"]);
        let final_one = question(&home, "Go?", &options(&[("why", "x"), ("no-answer", "y"), ("kind", "approve")]), &["no-undo".into()], &Identity { step: "PA-2".into(), ..Identity::default() }).unwrap();
        assert!(!final_one.undo && final_one.todo == "PA-2");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn it_posts_one_request() {
        let home = home("post");
        let who = Identity { session: "box-1".into(), factory: "paint-app-1".into(), ..Identity::default() };
        let text = execute(&home, &["Export", "format?"], &options(&GOOD), &[], &who).unwrap();
        assert!(text.contains("service is not running"), "{text}");
        let mut found = Vec::new();
        let mut folders = vec![home.clone()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                if entry.path().is_dir() {
                    folders.push(entry.path());
                } else if let Ok(event) = serde_json::from_slice::<crate::bus::Event>(&std::fs::read(entry.path()).unwrap()) {
                    found.push(event);
                }
            }
        }
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].kind.as_str(), found[0].source.as_str(), found[0].data["op"].as_str()), (ASK_REQUEST, "box-1", Some("new")));
        assert_eq!(found[0].data["factory"].as_str(), Some("paint-app-1"), "a run is no session of the canvas");
        assert_eq!(serde_json::from_value::<NewAsk>(found[0].data["ask"].clone()).unwrap().title, "Export format?");
        assert!(execute(&home, &["list"], &[], &[], &who).is_err(), "a list needs the service");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn an_answer_needs_the_revision_that_was_read() {
        // Owner decision 2026-12-31: a session may answer the exact question shown.
        let home = home("answer");
        let error = execute(&home, &["answer", "X", "1"], &[], &[], &Identity::default()).unwrap_err().to_string();
        assert!(error.contains("REV"), "{error}");
        assert!(!home.join("bus").exists());
        let _ = std::fs::remove_dir_all(home);
    }
}
