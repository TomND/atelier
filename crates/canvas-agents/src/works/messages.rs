//! What a factory tells its owner outside Atelier: a question waits, a request
//! is done, an alert, the brief. One approved program sends it; the file says
//! what goes where, and without that nothing goes out.
//!
//! Each event goes out at most once. What was begun when the service fell may
//! have arrived: it is shown, and never sent again.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use canvas_model::works::keeper::spec::{About, MessageSpec};
use serde::{Deserialize, Serialize};

use super::{small, world::Store};

/// So long the events for one message are gathered.
const GATHER_MS: u64 = 2 * 60_000;
/// The waits after a try that certainly sent nothing. Then it is given up.
const AGAIN_MS: [u64; 2] = [60_000, 10 * 60_000];
/// An event that is not there any more is known so long.
const KNOWN_MS: u64 = 30 * 86_400_000;
/// A question that comes so soon in the place of another one is not news.
const OPEN_MS: u64 = 15 * 60_000;
/// Lines of one message; the others are a number.
const LINES: usize = 20;
/// Characters of a line, and of a brief.
const LINE: usize = 300;
const BRIEF: usize = 16_000;

/// The exit code of a program that certainly sent nothing (`EX_TEMPFAIL`):
/// only then it is tried again. After every other error nobody knows if the
/// message arrived.
const NOT_SENT: i32 = 75;

/// Something to tell, with the same `id` each time that it is seen.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Event {
    pub id: String,
    pub about: About,
    pub text: String,
    /// When it was seen first.
    pub at_ms: u64,
    /// For this one alone, in place of all that want `about`.
    pub to: Vec<String>,
    /// The step that it asks about, and whether it takes the place of a
    /// question that nobody answered: then the message that went out stays
    /// right, and a window shows what is new.
    pub step: String,
    pub instead: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Queue {
    waiting: Vec<Event>,
    out: Option<Out>,
    /// What did not arrive, or may not have.
    failed: Option<String>,
}

/// The message that is on its way.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Out {
    id: String,
    events: Vec<Event>,
    tries: usize,
    /// `None`: its program works.
    next_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    /// What was there at the first look is not news.
    begun: bool,
    /// Event → when it was seen last.
    known: BTreeMap<String, u64>,
    /// Step → when a question about it was open last.
    open: BTreeMap<String, u64>,
    queues: BTreeMap<String, Queue>,
    next: u64,
}

/// What the program of a message said.
#[derive(Clone, Debug)]
enum Said {
    Sent,
    /// It certainly did not send it.
    Not(String),
    /// It failed or was stopped: nobody knows.
    Perhaps(String),
}

pub struct Messages {
    store: Store<Kept>,
    /// Programs of this process: `None` while they work.
    working: Arc<Mutex<BTreeMap<String, Option<Said>>>>,
    /// What does not work, for Health.
    trouble: Mutex<Vec<String>>,
}

/// What a tick needs from the outside.
pub struct Around<'a> {
    pub specs: &'a [MessageSpec],
    pub factory: &'a str,
    pub folder: &'a Path,
    /// The files of the factory.
    pub dir: &'a Path,
    pub now_ms: u64,
}

impl Messages {
    /// An alert has its own program as well as any grouped message. Spend
    /// its effect key on disk before the sender thread can start.
    pub(super) fn begin_alert(&self, once: &super::world::Once<'_>) -> Result<bool, String> {
        self.store.change(Some(once), |_| ()).map(|first| first.is_some())
    }

    pub fn open(dir: &Path) -> Messages {
        let (store, older) = Store::open(dir.join("messages.json"));
        let messages = Messages { store, working: Arc::default(), trouble: Mutex::default() };
        if let Some(why) = older {
            // It does not know what went out last: what is there now counts as told.
            let said = messages.store.change(None, |kept: &mut Kept| {
                *kept = Kept { next: kept.next + 1_000, ..Kept::default() };
            });
            lock(&messages.trouble).push(format!("messages of the last minutes may be lost: {why}"));
            lock(&messages.trouble).extend(said.err());
        }
        messages
    }

    pub fn trouble(&self) -> Vec<String> {
        let lost = self.store.get().map_or_else(|why| vec![why], |kept| kept.queues.iter().filter_map(|(to, queue)| Some(format!("{to}: {}", queue.failed.as_ref()?))).collect());
        lock(&self.trouble).iter().cloned().chain(lost).collect()
    }

    /// `now`: all questions and all finished requests of this moment. What is
    /// known already is not told again.
    pub fn look(&self, around: &Around, now: &[Event], clean: &dyn Fn(&str) -> String) -> Result<(), String> {
        self.take(around, now, true, clean)
    }

    /// One more event. `Err`: it is not kept, so the caller tries again.
    pub fn add(&self, around: &Around, event: Event, clean: &dyn Fn(&str) -> String) -> Result<(), String> {
        self.take(around, &[event], false, clean)
    }

    fn take(&self, around: &Around, now: &[Event], all: bool, clean: &dyn Fn(&str) -> String) -> Result<(), String> {
        let kept = self.store.get()?;
        let first = !kept.begun;
        if around.specs.is_empty() && first {
            return Ok(());
        }
        let old = |seen: &u64| around.now_ms.abs_diff(*seen) > KNOWN_MS / 30;
        let news = now.iter().any(|event| kept.known.get(&event.id).is_none_or(old));
        let late = |event: &Event| !event.step.is_empty() && kept.open.get(&event.step).is_none_or(|at| around.now_ms.abs_diff(*at) > OPEN_MS / 3);
        let news = news || now.iter().any(late);
        let gone = kept.queues.keys().any(|to| !around.specs.iter().any(|spec| spec.id == *to));
        if !(first && all) && !news && !gone {
            return Ok(());
        }
        self.store.change(None, |kept| {
            kept.begun |= all;
            kept.queues.retain(|to, _| around.specs.iter().any(|spec| spec.id == *to));
            for event in now {
                let mut told = kept.known.insert(event.id.clone(), around.now_ms).is_some() || first && all;
                if !event.step.is_empty() {
                    let open = kept.open.insert(event.step.clone(), around.now_ms);
                    told |= event.instead && open.is_some_and(|at| around.now_ms.abs_diff(at) <= OPEN_MS);
                }
                if told {
                    continue;
                }
                let max = if event.about == About::Brief { BRIEF } else { LINE };
                let text: String = clean(&event.text).trim().chars().take(max).collect();
                for spec in around.specs.iter().filter(|spec| if event.to.is_empty() { spec.about.contains(&event.about) } else { event.to.contains(&spec.id) }) {
                    kept.queues.entry(spec.id.clone()).or_default().waiting.push(Event { text: text.clone(), at_ms: around.now_ms, to: Vec::new(), ..event.clone() });
                }
            }
            kept.known.retain(|_, seen| around.now_ms.abs_diff(*seen) <= KNOWN_MS);
            kept.open.retain(|_, seen| around.now_ms.abs_diff(*seen) <= OPEN_MS);
        })?;
        Ok(())
    }

    /// Takes in what the programs said, and starts those that are due. A
    /// message is on the disk as begun before its program starts.
    pub fn send(&self, around: &Around) -> Result<(), String> {
        let kept = self.store.get()?;
        for spec in around.specs {
            let Some(queue) = kept.queues.get(&spec.id) else { continue };
            if let Some(Out { next_ms: None, .. }) = &queue.out {
                let said = match lock(&self.working).get(&spec.id) {
                    Some(None) => continue,
                    Some(Some(said)) => said.clone(),
                    None => Said::Perhaps("the service ended while it was sent".into()),
                };
                self.store.change(None, |kept| ended(kept.queues.entry(spec.id.clone()).or_default(), said, around.now_ms))?;
                lock(&self.working).remove(&spec.id);
                continue;
            }
            let due = match &queue.out {
                Some(out) => out.next_ms.is_some_and(|at| at <= around.now_ms || at - around.now_ms > AGAIN_MS[1]),
                None => queue.waiting.first().is_some_and(|event| around.now_ms.abs_diff(event.at_ms) >= GATHER_MS),
            };
            if !due || super::last::stopped(around.dir, around.folder) {
                continue;
            }
            let program = super::args::small_program(around.folder, around.dir, &spec.run.program);
            let begun = self.store.change(None, |kept| {
                kept.next += 1;
                let id = format!("m{}", kept.next);
                let queue = kept.queues.entry(spec.id.clone()).or_default();
                let mut out = queue.out.take().unwrap_or_else(|| Out { id, events: std::mem::take(&mut queue.waiting), ..Out::default() });
                (out.tries, out.next_ms) = (out.tries + 1, None);
                queue.out = Some(out.clone());
                out
            })?;
            let Some(out) = begun else { continue };
            lock(&self.working).insert(spec.id.clone(), None);
            let (working, to, folder) = (self.working.clone(), spec.id.clone(), around.folder.to_owned());
            let dir = around.dir.to_owned();
            let (input, limit) = (input(around.factory, &out), Duration::from_millis(spec.run.limit_ms.max(1_000)));
            let work = move || {
                let said = match program.map(|program| small::run_known(&dir, &program, &folder, &input, limit)) {
                    Err(why) => Said::Not(why),
                    Ok(Ok(_)) => Said::Sent,
                    Ok(Err(failed)) if !failed.began || failed.code == Some(NOT_SENT) => Said::Not(failed.why),
                    Ok(Err(failed)) => Said::Perhaps(failed.why),
                };
                lock(&working).insert(to, Some(said));
            };
            if std::thread::Builder::new().name("works-message".into()).spawn(work).is_err() {
                lock(&self.working).insert(spec.id.clone(), Some(Said::Not("no thread can start".into())));
            }
        }
        Ok(())
    }
}

fn lock<T>(of: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    of.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn ended(queue: &mut Queue, said: Said, now_ms: u64) {
    let Some(out) = &mut queue.out else { return };
    let what = format!("{} (\"{}\")", out.id, out.events.first().map(|event| event.text.lines().next().unwrap_or_default().chars().take(80).collect::<String>()).unwrap_or_default());
    let failed = match said {
        Said::Sent => None,
        Said::Not(why) => match AGAIN_MS.get(out.tries.saturating_sub(1)) {
            Some(wait) => {
                out.next_ms = Some(now_ms + wait);
                queue.failed = Some(format!("the message {what} was not sent, and is tried again: {why}"));
                return;
            }
            None => Some(format!("the message {what} was not sent after {} tries: {why}", out.tries)),
        },
        Said::Perhaps(why) => Some(format!("nobody knows if the message {what} arrived, and it is not sent again: {why}")),
    };
    queue.failed = failed;
    queue.out = None;
}

/// Words from outside for a chat: a path on this computer, which can have the
/// name of a person in it, is only `[path]`, and no word calls people
/// (`@everyone`, `<@id>`, `<!channel>`).
pub(super) fn safe(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    let mut before = ' ';
    while let Some(c) = rest.chars().next() {
        if let Some(end) = path_at(before, rest) {
            out.push_str("[path]");
            rest = &rest[end..];
            before = ']';
            continue;
        }
        out.push(c);
        if c == '@' || (c == '!' && before == '<') {
            out.push('\u{200b}');
        }
        before = c;
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// The length of the full path that `text` begins with. `before`: the
/// character in front of it.
fn path_at(before: char, text: &str) -> Option<usize> {
    if before.is_alphanumeric() {
        return None;
    }
    let slash = |c: char| matches!(c, '/' | '\\');
    let mut chars = text.chars();
    let (a, b, c) = (chars.next()?, chars.next()?, chars.next().unwrap_or(' '));
    // `/a/b` and no lone word like `/pause`.
    let unix = a == '/' && !slash(before) && b.is_alphanumeric() && text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ',')).next().is_some_and(|word| word[1..].contains('/'));
    if !(text.starts_with("file://") || a.is_ascii_alphabetic() && b == ':' && slash(c) || text.starts_with("\\\\") || a == '~' && slash(b) || unix) {
        return None;
    }
    if matches!(before, '"' | '\'' | '`') {
        // `Jane's` does not end it.
        let ends = |(at, _): &(usize, &str)| !text[at + 1..].starts_with(char::is_alphanumeric);
        if let Some((end, _)) = text.match_indices(before).find(ends) {
            return Some(end);
        }
    }
    // Without quotes nobody knows where a name with spaces ends, and it can be
    // the name of a person: better too much than a part of it. So it goes to
    // the end of the line, or to what is in no name.
    let mut open = 0;
    let end = text.char_indices().find(|&(at, c)| {
        open += i32::from(c == '(') - i32::from(c == ')');
        matches!(c, '"' | '<' | '>' | '|' | '\n' | '\r') || c == ':' && text[at + 1..].starts_with(char::is_whitespace) || open < 0 && before == '('
    });
    Some(text[..end.map_or(text.len(), |(at, _)| at)].trim_end_matches([',', ';', ':', '.', '!', '?', ' ']).len())
}

/// What the program reads: JSON on its standard input, never arguments.
fn input(factory: &str, out: &Out) -> String {
    let mut lines: Vec<String> = out.events.iter().take(LINES).map(|event| safe(&event.text)).collect();
    if out.events.len() > LINES {
        lines.push(format!("and {} more", out.events.len() - LINES));
    }
    let events: Vec<_> = out.events.iter().take(LINES).map(|event| serde_json::json!({ "about": event.about, "text": safe(&event.text) })).collect();
    serde_json::json!({ "id": out.id, "factory": safe(factory), "text": lines.join("\n"), "events": events }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::testing::Temp;
    use canvas_model::works::keeper::spec::Program;

    /// This test program as the one that sends: it writes what it reads.
    fn spec(id: &str, about: &[About], test: &str) -> MessageSpec {
        let exe = std::env::current_exe().unwrap().display().to_string();
        let program = [exe.as_str(), &format!("works::messages::tests::{test}"), "--exact", "--ignored", "--nocapture"].map(str::to_owned).to_vec();
        MessageSpec { id: id.into(), about: about.to_vec(), run: Program { program, limit_ms: 20_000 } }
    }

    #[test]
    #[ignore = "a program for the tests below"]
    fn the_sender() {
        use std::io::{Read, Write};
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text).unwrap();
        writeln!(std::fs::OpenOptions::new().create(true).append(true).open("sent.txt").unwrap(), "{text}").unwrap();
    }

    #[test]
    #[ignore = "a program for the tests below"]
    fn the_sender_without_a_network() {
        the_sender();
        eprintln!("no network");
        std::process::exit(NOT_SENT);
    }

    #[test]
    #[ignore = "a program for the tests below"]
    fn the_sender_that_falls_after_it_sent() {
        the_sender();
        std::process::exit(1);
    }

    #[test]
    fn a_program_that_fails_with_another_code_may_have_sent_it() {
        let mut b = Bench { temp: Temp::new("messages-fell"), specs: vec![spec("phone", &[About::Alert], "the_sender_that_falls_after_it_sent")], now_ms: 1_000_000_000 };
        let messages = Messages::open(&b.temp);
        b.add(&messages, &[]);
        b.add(&messages, &[event("alert:1", About::Alert)]);
        b.send(&messages, GATHER_MS);
        assert!(messages.trouble()[0].contains("nobody knows if the message"), "{:?}", messages.trouble());
        b.send(&messages, AGAIN_MS[1]);
        assert_eq!(b.sent().len(), 1);
    }

    #[test]
    fn paths_and_mentions_have_no_effect_in_any_message() {
        for (text, safe) in [
            ("see C:\\Users\\Jane\\work\\a.txt now", "see [path]"),
            ("\"C:\\Users\\Jane Doe\\a b.txt\" is new", "\"[path]\" is new"),
            ("C:\\Users\\Jane Doe\\a.txt is new", "[path]"),
            // Its last part has the space, or a sign that ends words elsewhere.
            ("C:\\Users\\Jane Doe", "[path]"),
            ("/home/jane doe is full\nthe next line", "[path]\nthe next line"),
            ("in C:\\Users\\Jane's Doe (x86)\\Doe, J: not found", "in [path]: not found"),
            ("'C:\\Users\\Jane's Doe' is new", "'[path]' is new"),
            ("d:/work/a.txt, /home/jane/a.txt: and ~/a", "[path]: and [path]"),
            ("\\\\server\\share\\x\n(file:///home/jane/a b.txt) is new", "[path]\n([path]) is new"),
            ("https://example.com/a/b and/or 3/4, say /pause", "https://example.com/a/b and/or 3/4, say /pause"),
            ("@everyone @here <@123> <@&9> <!channel> a@b.example", "@\u{200b}everyone @\u{200b}here <@\u{200b}123> <@\u{200b}&9> <!\u{200b}channel> a@\u{200b}b.example"),
        ] {
            assert_eq!(super::safe(text), safe);
        }
        let event = |about: About| Event { id: "1".into(), about, text: "@everyone C:\\Users\\Jane\\x".into(), ..Event::default() };
        for about in [About::Question, About::Done, About::Alert, About::Brief] {
            let text = input("@here /home/jane/paint", &Out { id: "m1".into(), events: vec![event(about)], ..Out::default() });
            assert!(!text.contains("@everyone") && !text.contains("@here") && !text.to_lowercase().contains("jane"), "{text}");
        }
    }

    #[test]
    fn a_question_in_the_place_of_an_open_one_sends_no_second_message() {
        let mut bench = Bench { temp: Temp::new("messages-replaced"), specs: vec![spec("phone", &[About::Question], "the_sender")], now_ms: 1_000_000_000 };
        let messages = Messages::open(&bench.temp);
        let texts = |messages: &Messages| messages.store.get().unwrap().queues.values().flat_map(|queue| queue.waiting.iter().map(|event| event.id.clone())).collect::<Vec<_>>();
        bench.add(&messages, &[]);
        let ask = |id: &str, instead: bool| Event { step: "A".into(), instead, ..event(id, About::Question) };
        for n in 1..=50 {
            bench.now_ms += 60_000;
            bench.add(&messages, &[ask(&format!("q{n}"), n > 1)]);
        }
        assert_eq!(texts(&messages), ["q1"], "each commit made a new question");
        // After an answer the next one is news, and so is one much later.
        bench.add(&messages, &[ask("r1", false)]);
        bench.add(&messages, &[]);
        bench.now_ms += OPEN_MS + 1;
        bench.add(&messages, &[ask("r2", true)]);
        assert_eq!(texts(&messages), ["q1", "r1", "r2"]);
    }

    fn event(id: &str, about: About) -> Event {
        Event { id: id.into(), about, text: format!("{id} hunter2"), ..Event::default() }
    }

    struct Bench {
        temp: Temp,
        specs: Vec<MessageSpec>,
        now_ms: u64,
    }

    impl Bench {
        fn around(&self) -> Around<'_> {
            Around { specs: &self.specs, factory: "Paint app", folder: &self.temp, dir: &self.temp, now_ms: self.now_ms }
        }

        fn add(&self, messages: &Messages, events: &[Event]) {
            messages.look(&self.around(), events, &|text| text.replace("hunter2", "***")).unwrap();
        }

        /// Sends what is due, and waits for the programs.
        fn send(&mut self, messages: &Messages, after_ms: u64) {
            self.now_ms += after_ms;
            messages.send(&self.around()).unwrap();
            for _ in 0..1_000 {
                if lock(&messages.working).values().all(Option::is_some) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            messages.send(&self.around()).unwrap();
        }

        fn sent(&self) -> Vec<serde_json::Value> {
            let text = std::fs::read_to_string(self.temp.join("sent.txt")).unwrap_or_default();
            text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
        }
    }

    #[test]
    fn a_message_waiting_for_its_program_respects_an_emergency_stop() {
        let mut b = Bench { temp: Temp::new("messages-stop"), specs: vec![spec("phone", &[About::Alert], "the_sender")], now_ms: 1_000_000_000 };
        let messages = Messages::open(&b.temp);
        b.add(&messages, &[]);
        b.add(&messages, &[event("alert:1", About::Alert)]);
        let stop = b.temp.join(crate::works::STOP);
        std::fs::write(&stop, "stop").unwrap();
        b.send(&messages, GATHER_MS);
        assert!(b.sent().is_empty(), "an emergency stop was already on disk");
        std::fs::remove_file(stop).unwrap();
        b.send(&messages, GATHER_MS + AGAIN_MS[1]);
        assert_eq!(b.sent().len(), 1, "a message that never started stays due");
    }

    #[test]
    fn many_events_are_one_message_and_each_goes_once() {
        let mut b = Bench { temp: Temp::new("messages"), specs: vec![spec("phone", &[About::Question, About::Alert], "the_sender")], now_ms: 1_000_000_000 };
        let messages = Messages::open(&b.temp);
        let old = event("ask:old", About::Question);
        b.add(&messages, std::slice::from_ref(&old));
        let all = [old, event("ask:1", About::Question), event("done:1", About::Done), event("alert:1", About::Alert)];
        b.add(&messages, &all);
        b.add(&messages, &all);
        b.send(&messages, GATHER_MS - 1);
        assert!(b.sent().is_empty(), "it gathers");
        b.send(&messages, 1);
        let sent = b.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!((sent[0]["text"].as_str(), sent[0]["factory"].as_str()), (Some("ask:1 ***\nalert:1 ***"), Some("Paint app")), "without the old one, the one that nobody wants, and the secret");
        // After a restart the same events are known.
        let messages = Messages::open(&b.temp);
        b.add(&messages, &all);
        b.send(&messages, GATHER_MS);
        assert_eq!((b.sent().len(), messages.trouble()), (1, vec![]));
    }

    #[test]
    fn a_message_that_was_begun_before_a_crash_is_not_sent_again() {
        let mut b = Bench { temp: Temp::new("messages-crash"), specs: vec![spec("phone", &[About::Alert], "the_sender")], now_ms: 1_000_000_000 };
        let messages = Messages::open(&b.temp);
        b.add(&messages, &[]);
        b.add(&messages, &[event("alert:1", About::Alert)]);
        b.now_ms += GATHER_MS;
        messages.send(&b.around()).unwrap();
        // The service falls here; its program goes on.
        for _ in 0..1_000 {
            if !b.sent().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let messages = Messages::open(&b.temp);
        b.add(&messages, &[event("alert:1", About::Alert)]);
        b.send(&messages, GATHER_MS);
        assert_eq!(b.sent().len(), 1);
        assert!(messages.trouble()[0].contains("nobody knows if the message"), "{:?}", messages.trouble());
        // The next one goes, and ends the line.
        b.add(&messages, &[event("alert:2", About::Alert)]);
        b.send(&messages, GATHER_MS);
        assert_eq!((b.sent().len(), messages.trouble()), (2, vec![]));
    }

    #[test]
    fn a_failed_message_is_tried_three_times_and_shown() {
        let mut b = Bench { temp: Temp::new("messages-fail"), specs: vec![spec("phone", &[About::Alert], "the_sender_without_a_network")], now_ms: 1_000_000_000 };
        let messages = Messages::open(&b.temp);
        b.add(&messages, &[]);
        b.add(&messages, &[event("alert:1", About::Alert)]);
        b.send(&messages, GATHER_MS);
        assert!(messages.trouble()[0].contains("tried again"), "{:?}", messages.trouble());
        for _ in 0..5 {
            b.send(&messages, AGAIN_MS[1]);
        }
        let sent = b.sent();
        assert!(sent.len() == 3 && sent.iter().all(|one| one["id"] == sent[0]["id"]), "{sent:?}");
        assert!(messages.trouble()[0].contains("after 3 tries"), "{:?}", messages.trouble());
    }

    #[test]
    fn without_a_place_nothing_is_kept_and_a_file_that_cannot_be_read_sends_nothing() {
        let mut b = Bench { temp: Temp::new("messages-none"), specs: vec![], now_ms: 1_000_000_000 };
        let messages = Messages::open(&b.temp);
        b.add(&messages, &[event("ask:1", About::Question)]);
        assert!(!b.temp.join("messages.json").exists());
        std::fs::create_dir(b.temp.join("messages.json")).unwrap();
        b.specs = vec![spec("phone", &[About::Alert], "the_sender")];
        let messages = Messages::open(&b.temp);
        assert!(messages.add(&b.around(), event("alert:1", About::Alert), &str::to_owned).is_err());
        assert_eq!(messages.trouble().len(), 1);
    }
}
