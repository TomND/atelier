//! `atelier factory …`: what works with no service, and requests to it.

use std::io::{Read, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use canvas_model::works::{ASK_REQUEST, Ask, need_text};
use serde_json::{Value, json};

use super::{commands, helpers, secrets, stop};
use crate::prs_cli;

const USAGE: &str = "usage: atelier factory status (--format json) · factory metrics · factory request TEXT · factory pause | resume | stop | end-emergency · factory hold TODO WHY (each with --factory NAME when there is more than one) · factory stop --emergency [FACTORY] · factory inspect GROUP · factory connect GROUP FINGERPRINT · factory approve FINGERPRINT · factory export FILE · factory take-over FILE · factory pin|unpin TILE · factory loop-up|loop-down|loop-keep ID · factory decide JSON · factory replay FILE [PAIR_SECONDS] (--format json) · factory helper PID · factory secret set NAME (standard input)";

/// `chat`: the name of a chat and the id of an account there.
pub fn run(home: &Path, words: &[&str], flags: &[String], factory: Option<String>, chat: (Option<String>, Option<String>), json: bool) -> Result<()> {
    let flag = |name: &str| flags.iter().any(|f| f == name);
    match words {
        ["feedback", "show", id] => {
            let key = key(home, &of(factory))?;
            let thread = super::feedback::show(home, &key, id).map_err(anyhow::Error::msg)?;
            println!("{}", serde_json::to_string_pretty(&thread)?);
            Ok(())
        }
        ["feedback", "list"] => {
            let key = key(home, &of(factory))?;
            let threads = super::feedback::read(home, &key).map_err(anyhow::Error::msg)?;
            println!("{}", serde_json::to_string_pretty(&threads)?);
            Ok(())
        }
        ["transcript", run] => {
            let key = key(home, &of(factory))?;
            println!("{}", transcript(home, &key, run)?);
            Ok(())
        }
        ["needs"] | ["answer", _, _] => {
            anyhow::ensure!(chat == (None, None), "a chat account cannot answer factory questions");
            let factory = of(factory);
            let query = json!({"op":"list", "factory":factory, "connected":true});
            let reply = prs_cli::ask(home, ASK_REQUEST, query)?.context("the service gave no answer")?;
            anyhow::ensure!(reply.ok, "{}", reply.message);
            let asks: Vec<Ask> = crate::asks_cli::read(reply.data)?;
            if let ["answer", id, choice] = words {
                let ask = asks.iter().find(|a| a.id == *id).context("no such open need: run atelier factory needs")?;
                let mut data = answer_data(&reply.message, ask, choice)?;
                data["connected"] = true.into();
                if matches!(ask.new.about.as_str(), "IDEA" | "REVIEW") && ask.id == ask.new.todo { data["board_need"] = true.into(); }
                return say(prs_cli::ask(home, ASK_REQUEST, data)?);
            }
            let rows: Vec<_> = asks.iter().map(|a| json!({
                "id":a.id, "rev":a.rev, "kind":a.new.kind, "title":need_text(&a.new.title).replace('\n', " "),
                "reason":need_text(&a.new.reason), "no_answer":need_text(&a.new.no_answer), "goal":a.new.goal, "todo":a.new.todo,
                "choices":choice_words(a), "stakes":a.new.stakes,
            })).collect();
            if json { println!("{}", serde_json::to_string_pretty(&rows)?); }
            else if rows.is_empty() { println!("No open questions."); }
            else {
                for row in rows {
                    let value = |key: &str| row[key].as_str().unwrap_or_default();
                    println!("{} rev {}: {}\nWhy you: {}\nIf you do nothing: {}", value("id"), row["rev"], value("title"), value("reason"), value("no_answer"));
                    for (i, choice) in row["choices"].as_array().into_iter().flatten().enumerate() {
                        println!("  {}. {}", i + 1, choice.as_str().unwrap_or_default());
                    }
                }
            }
            Ok(())
        }
        ["stop", rest @ ..] if flag("emergency") && rest.len() < 2 => {
            let named = match (rest.first(), &factory) {
                (Some(a), Some(b)) if a != b => bail!("two factories are named, {a:?} and {b:?}: name one, or none to stop all"),
                (a, b) => a.map(|name| (*name).to_owned()).or_else(|| b.clone()),
            };
            let key = named.map(|name| key(home, &name)).transpose()?;
            let report = stop::emergency(home, key.as_deref());
            println!("{report}");
            anyhow::ensure!(report.all(), "not everything is stopped");
            Ok(())
        }
        ["helper", pid] => {
            let dir = std::env::var_os(super::args::ENV_RUN_DIR).context("only a worker of a factory can name a helper")?;
            helpers::add(Path::new(&dir), pid.parse().context("a helper is a process number")?).map_err(anyhow::Error::msg)
        }
        // What the runner starts for a stage with `commands`.
        ["commands"] => {
            let dir = std::env::var_os(super::args::ENV_RUN_DIR).context("only a run of a factory has commands")?;
            commands::run(Path::new(&dir)).map_err(anyhow::Error::msg)
        }
        ["secret", "set", name] => {
            let mut value = String::new();
            std::io::stdin().read_to_string(&mut value).context("the value comes on standard input")?;
            secrets::set(home, name, value.trim_end_matches(['\n', '\r'])).map_err(anyhow::Error::msg)?;
            println!("The secret {name} is set.");
            Ok(())
        }
        // It must be there before the factory is given away; nothing is written over.
        ["export", file] => {
            anyhow::ensure!(chat == (None, None), "a chat cannot hand a factory over");
            // A request that waits would give it away later, and nobody would get the answer.
            anyhow::ensure!(crate::reports::service_alive(home), "the service does not run: start it first");
            let mut out = std::fs::File::options().write(true).create_new(true).open(file).with_context(|| format!("{file} cannot be made"))?;
            let answer = prs_cli::ask(home, "works.export", json!({ "factory": of(factory) }));
            let Ok(Some(answer)) = &answer else {
                drop(out);
                let _ = std::fs::remove_file(file);
                answer?;
                bail!("the service gave no answer: the factory may be given away or not. Look with `atelier factory status`, and export again");
            };
            let Some(given) = answer.data.as_ref().filter(|_| answer.ok) else {
                drop(out);
                let _ = std::fs::remove_file(file);
                bail!("{}", answer.message);
            };
            let text = serde_json::to_string_pretty(given)?;
            if let Err(e) = out.write_all(text.as_bytes()).and_then(|()| out.sync_all()) {
                println!("{text}");
                bail!("{file} cannot be written ({e}): the handover is above");
            }
            println!("{}\nThe handover is in {file}.", answer.message);
            Ok(())
        }
        // Only reads: the past is decided again, and nothing starts.
        ["replay", file, near @ ..] if near.len() < 2 => {
            let near_ms = match near.first() {
                Some(seconds) => seconds.parse::<u32>().ok().map(|seconds| u64::from(seconds) * 1_000).context("the time for a pair is a number of seconds")?,
                None => super::record::NEAR_MS,
            };
            let open = std::fs::File::open(file).with_context(|| format!("{file} cannot be read"))?;
            let done = super::record::replay(std::io::BufReader::new(open), near_ms).map_err(anyhow::Error::msg)?;
            println!("{}", if json { done.json_lines() } else { done.to_string() });
            Ok(())
        }
        ["import" | "take-over", file] => {
            anyhow::ensure!(chat == (None, None), "a chat cannot take a factory over");
            let text = std::fs::read_to_string(file).with_context(|| format!("{file} cannot be read"))?;
            let given: Value = serde_json::from_str(&text).with_context(|| format!("{file} is not a handover"))?;
            say(prs_cli::ask(home, "works.import", json!({ "factory": of(factory), "handover": given }))?)
        }
        _ => {
            let (kind, mut data) = request(words, factory).context(USAGE)?;
            for (name, value) in [("source", chat.0), ("account", chat.1)] {
                if let Some(value) = value {
                    data[name] = value.into();
                }
            }
            let answer = prs_cli::ask(home, &kind, data)?;
            if kind == "works.metrics" {
                let answer = answer.context("the service gave no answer")?;
                anyhow::ensure!(answer.ok, "{}", answer.message);
                print!("{}", answer.message);
                return Ok(());
            }
            if let Some(data) = answer.as_ref().filter(|answer| answer.ok && json).and_then(|answer| answer.data.as_ref()) {
                println!("{}", serde_json::to_string_pretty(data)?);
                return Ok(());
            }
            // Half an answer must not look like JSON to a program.
            anyhow::ensure!(!json || answer.is_some(), "the service gave no answer");
            say(answer)
        }
    }
}

fn transcript(home: &Path, factory: &str, id: &str) -> Result<String> {
    anyhow::ensure!(!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')), "invalid run id");
    let base = super::dir(home, factory).join("runs").canonicalize()?;
    let run = base.join(id).canonicalize()?;
    anyhow::ensure!(run.parent() == Some(base.as_path()), "not a run of this factory");
    let spec = super::spawn::spec_of(&run)?;
    anyhow::ensure!(spec.id == id && spec.chat.is_empty(), "read lead turns in the owner's Factory space");
    let log = run.join(super::spawn::LOG).canonicalize()?;
    anyhow::ensure!(log.parent() == Some(run.as_path()) && log.is_file(), "invalid transcript");
    let output = super::chat::read(&log, 128 << 10, true);
    Ok(secrets::redactor(home).map_err(anyhow::Error::msg)?.text(&output))
}

fn choice_words(ask: &Ask) -> Vec<String> {
    if ask.new.kind == canvas_model::works::AskKind::Do && ask.new.choices.is_empty() { return vec!["Done".into(), "Not now".into()]; }
    ask.new.choices.iter().map(|c| need_text(c)).collect()
}

fn answer_data(factory: &str, ask: &Ask, choice: &str) -> Result<Value> {
    anyhow::ensure!(ask.answer.is_none() && !ask.withdrawn, "this need is closed");
    let choices = choice_words(ask);
    let index = match choice.parse::<usize>() {
        Ok(n) => n.checked_sub(1).filter(|i| *i < choices.len()),
        Err(_) => choices.iter().position(|c| c == choice).filter(|i| !choices[i + 1..].iter().any(|c| c == choice)),
    }.context("use a choice number starting at 1 or the exact choice text")?;
    Ok(json!({"op":"answer", "factory":factory, "id":ask.id, "rev":ask.rev, "choice":index}))
}

fn say(answer: Option<prs_cli::Answer>) -> Result<()> {
    match answer {
        Some(answer) if answer.ok => println!("{}", answer.message),
        Some(answer) => bail!("{}", answer.message),
        None => println!("The service gave no answer. It does this when it runs again; `atelier service status` says how it is."),
    }
    Ok(())
}

/// A worker means its own factory.
fn of(factory: Option<String>) -> String {
    factory.or_else(|| std::env::var(canvas_model::works::ENV_WORKS).ok()).unwrap_or_default()
}

/// The request to the service: its kind and its data.
pub(super) fn request(words: &[&str], factory: Option<String>) -> Option<(String, Value)> {
    // Keep the service's normal named-session check and one request id for the whole decision.
    let decision = match words {
        ["close-alert", run] if !run.trim().is_empty() => Some(json!({"op":"control","act":{"do":"close_alert","run":run}})),
        ["claim", ids @ ..] if !ids.is_empty() => Some(json!({"op":"control","act":{"do":"claim_now","resources":ids}})),
        ["release", id] => Some(json!({"op":"control","act":{"do":"release","resource":id}})),
        [act @ ("first" | "last" | "unhold"), id] => Some(json!({"op":"queue","todo":id,"act":{"do":if *act == "unhold" { "release" } else { *act }}})),
        ["aside", id, why @ ..] if !why.is_empty() => Some(json!({"op":"queue","todo":id,"act":{"do":"aside","why":why.join(" ")}})),
        ["loop", act @ ("pause" | "resume" | "run"), id] => Some(json!({"op":"loop","act":act,"id":id})),
        _ => None,
    };
    if let Some(decision) = decision { return Some(("works.decide".into(), json!({"factory":of(factory),"decision":decision}))); }
    let mut data = match words {
        ["view-set", text] => json!({"views":text}),
        ["view-undo"] => json!({}),
        ["asks" | "outputs" | "overview" | "priorities" | "now"] => json!({}),
        ["asks", id] => json!({"id":id}),
        ["feedback", mode @ ("seen" | "reply" | "acted"), id, rev, words @ ..] => {
            let text = words.join(" ");
            if (*mode == "seen") != text.trim().is_empty() { return None; }
            json!({"decision": {"op": "feedback_answer", "id": id, "rev": rev.parse::<u64>().ok()?, "acted": *mode == "acted", "text": text}})
        }
        ["list" | "status" | "metrics" | "pause" | "resume" | "stop" | "end-emergency"] => json!({}),
        ["approve", fingerprint] => json!({ "fingerprint": fingerprint }),
        ["inspect", group] => json!({ "group": group }),
        ["connect", group, fingerprint] => json!({ "group": group, "fingerprint": fingerprint }),
        ["pin" | "unpin", tile] => json!({ "tile": tile }),
        ["loop-up" | "loop-down" | "loop-keep", id] => json!({ "id": id }),
        ["decide", op] => json!({ "decision": serde_json::from_str::<Value>(op).ok()? }),
        ["feedback"] => json!({}),
        ["feedback", post] => json!({ "post": serde_json::from_str::<Value>(post).ok()? }),
        ["request", text @ ..] if !text.is_empty() => json!({ "text": text.join(" ") }),
        ["hold", todo, why @ ..] if !why.is_empty() => json!({ "todo": todo, "why": why.join(" ") }),
        _ => return None,
    };
    data["factory"] = of(factory).into();
    let verb = match words[0] { "list" => "status", "feedback" if data.get("decision").is_some() => "decide", verb => verb };
    Some((format!("works.{verb}"), data))
}

/// The key of a factory by its key or name. The names come from the list of
/// factories; when it cannot be read, a key still works.
fn key(home: &Path, name: &str) -> Result<String> {
    // A key is one folder name.
    let one = Path::new(name).components().count() == 1 && Path::new(name).file_name().is_some_and(|only| only == name);
    if one && super::dir(home, name).is_dir() {
        return Ok(name.to_owned());
    }
    let all = super::connected(home).context("the list of factories cannot be read: use the key (the folder name in works), or stop all")?;
    let mut found = all.iter().filter(|f| !name.trim().is_empty() && (f.key == name || f.name.eq_ignore_ascii_case(name) || f.group.eq_ignore_ascii_case(name) || super::named_file(home, f).is_ok_and(|file| file.base.name.eq_ignore_ascii_case(name))));
    match (found.next(), found.next()) {
        (Some(factory), None) => Ok(factory.key.clone()),
        (None, _) => bail!("there is no factory {name:?}. Factories: {}", all.iter().map(|f| f.key.as_str()).collect::<Vec<_>>().join(", ")),
        (Some(a), Some(b)) => bail!("{name:?} is the name of more than one factory: use the key, {} or {}", a.key, b.key),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::testing::Temp;
    use crate::works::{Registration, set_connected};

    #[test]
    fn feedback_answers_require_an_exact_revision_and_words_for_an_action() {
        let answer = |rev, text| request(&["feedback", "acted", "feedback-3", rev, text], Some("paint".into()));
        assert!(answer("bad", "Done").is_none());
        assert!(answer("1", "").is_none());
        let (kind, body) = answer("4", "Updated the chart").unwrap();
        assert_eq!(kind, "works.decide");
        assert_eq!(body["decision"]["rev"], 4);
        assert_eq!(body["decision"]["acted"], true);
        assert_eq!(body["factory"], "paint");
    }

    #[test]
    fn a_transcript_never_follows_an_arbitrary_path_or_reads_a_lead_turn() {
        let home = Temp::new("lead-transcript");
        let runs = super::super::dir(&home, "digest").join("runs");
        let run = runs.join("r1");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("out.log"), "private").unwrap();
        std::fs::write(run.join("run.json"), r#"{"id":"r1","chat":"writer"}"#).unwrap();
        assert!(transcript(&home, "digest", "../r1").is_err());
        assert!(transcript(&home, "digest", "r1").is_err());
        std::fs::write(run.join("run.json"), r#"{"id":"r1"}"#).unwrap();
        assert_eq!(transcript(&home, "digest", "r1").unwrap(), "private");
    }

    #[test]
    fn a_do_question_has_the_same_choices_as_the_dashboard() {
        let mut ask = Ask::default();
        ask.new.kind = canvas_model::works::AskKind::Do;
        assert_eq!(choice_words(&ask), ["Done", "Not now"]);
        assert_eq!(answer_data("paint", &ask, "Not now").unwrap()["choice"], 1);
    }

    #[test]
    fn a_factory_answer_names_the_revision_and_one_exact_choice() {
        let mut ask = canvas_model::works::Ask { id: "q7".into(), rev: 42, ..Default::default() };
        ask.new.choices = vec!["Stop".into(), "Start it".into()];
        let expected = json!({"op":"answer", "factory":"paint", "id":"q7", "rev":42, "choice":1});
        for choice in ["2", "Start it"] {
            assert_eq!(answer_data("paint", &ask, choice).unwrap(), expected);
        }
        for choice in ["0", "3", "Start"] { assert!(answer_data("paint", &ask, choice).is_err()); }
        ask.withdrawn = true;
        assert!(answer_data("paint", &ask, "1").is_err());
    }

    #[test]
    fn a_command_becomes_a_request() {
        assert_eq!(request(&["close-alert", "r7"], Some("guide".into())), Some(("works.decide".into(), json!({"factory":"guide","decision":{"op":"control","act":{"do":"close_alert","run":"r7"}}}))));
        assert_eq!(request(&["asks", "A-1"], Some("guide".into())), Some(("works.asks".into(), json!({"factory":"guide", "id":"A-1"}))));
        let (kind, data) = request(&["request", "Make", "it red"], Some("Paint app".into())).unwrap();
        assert_eq!((kind.as_str(), data["text"].as_str(), data["factory"].as_str()), ("works.request", Some("Make it red"), Some("Paint app")));
        assert_eq!((request(&["pause"], None).unwrap().0, request(&["list"], None).unwrap().0), ("works.pause".into(), "works.status".into()));
        assert_eq!(request(&["metrics"], Some("work".into())), Some(("works.metrics".into(), json!({ "factory": "work" }))));
        for bad in [&["request"][..], &["hold", "PNT-1"], &["start"], &[]] {
            assert!(request(bad, None).is_none());
        }
    }

    #[test]
    fn an_emergency_stop_of_one_factory_stops_no_other() {
        let temp = Temp::new("cli-stop-one");
        for key in ["paint-app-1", "todo-bot-1"] {
            std::fs::create_dir_all(crate::works::dir(&temp, key)).unwrap();
        }
        let emergency = |words: &[&str], factory: Option<&str>| run(&temp, words, &["emergency".into()], factory.map(str::to_owned), (None, None), false);
        assert!(emergency(&["stop"], Some("none")).is_err() && emergency(&["stop", "paint-app-1"], Some("todo-bot-1")).is_err());
        assert!(!stop::file(&temp, None).exists());
        emergency(&["stop"], Some("paint-app-1")).unwrap();
        assert!(stop::file(&temp, Some("paint-app-1")).is_file());
        assert!(!stop::file(&temp, None).exists() && !stop::file(&temp, Some("todo-bot-1")).exists());
        emergency(&["stop"], None).unwrap();
        assert!(stop::file(&temp, None).is_file());
    }

    #[test]
    fn replay_writes_no_file() {
        let temp = Temp::new("cli-replay");
        let file = temp.join("record.jsonl");
        std::fs::write(&file, "{\"record\":1}\n{\"clock\":{\"wall_ms\":1000,\"mono_ms\":1000}}\n").unwrap();
        run(&temp, &["replay", &file.to_string_lossy()], &[], None, (None, None), false).unwrap();
        assert!(run(&temp, &["replay", &temp.join("none").to_string_lossy()], &[], None, (None, None), false).is_err());
        run(&temp, &["replay", &file.to_string_lossy(), "300"], &[], None, (None, None), true).unwrap();
        assert!(run(&temp, &["replay", &file.to_string_lossy(), "soon"], &[], None, (None, None), false).is_err());
        let there: Vec<_> = std::fs::read_dir(&*temp).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(there, ["record.jsonl"]);
    }

    #[test]
    fn emergency_stop_accepts_the_name_printed_by_status() {
        let temp = Temp::new("cli-key-file");
        let group = temp.join("project");
        std::fs::create_dir_all(group.join(".canvas")).unwrap();
        std::fs::write(group.join(".canvas/factory.yaml"), "name: Paint app\n").unwrap();
        let reg = Registration { key: "paint-1".into(), folder: group.display().to_string(), group: "g".into(), canvas: "c".into(), name: "Art".into(), ..Default::default() };
        set_connected(&temp, &[reg]).unwrap();
        assert_eq!(key(&temp, "paint app").unwrap(), "paint-1");
        assert_eq!(key(&temp, "Art").unwrap(), "paint-1");
        assert_eq!(super::super::stages(&temp, "c")[0].name, "Paint app");
    }

    #[test]
    fn a_factory_is_found_by_its_key_or_name() {
        let temp = Temp::new("cli-key");
        let factory = |key: &str, name: &str| Registration { key: key.into(), name: name.into(), ..Registration::default() };
        set_connected(&temp, &[factory("paint-app-1", "Paint app"), factory("todo-bot-1", "Todo bot"), factory("todo-bot-2", "Todo bot")]).unwrap();
        std::fs::create_dir(crate::works::dir(&temp, "old-1")).unwrap();
        assert_eq!((key(&temp, "paint app").unwrap(), key(&temp, "old-1").unwrap()), ("paint-app-1".into(), "old-1".into()));
        for bad in ["Todo bot", "none", "..", "", "../x"] {
            assert!(key(&temp, bad).is_err(), "{bad}");
        }
    }
}
