//! Feedback is correspondence, never an answer to an approval question.

use std::path::Path;
use canvas_model::works::feedback::{Entry, Item, Kind, Note, Passage, Reaction, State, Thread};
use super::{dir, make_dir, world::Store};

type Threads = Vec<Thread>;

fn store(home: &Path, key: &str) -> Store<Threads> {
    Store::open(dir(home, key).join("feedback.json")).0
}

pub fn read(home: &Path, key: &str) -> Result<Vec<Thread>, String> {
    store(home, key).get()
}

pub enum Post {
    Start { item: Item, passage: Option<Passage>, note: Note },
    Reply { id: String, note: Note },
    Lead { id: String, rev: u64, acted: bool, text: String },
}

/// Called on the factory thread, after the caller's role has been checked.
pub fn write(home: &Path, key: &str, post: Post, at_ms: u64) -> Result<String, String> {
    let store = store(home, key);
    let mut all = store.get()?;
    let take = |all: &mut Threads, id: &str| {
        let index = all.iter().position(|t| t.id == id).ok_or("No such feedback thread.")?;
        Ok::<_, String>(all.remove(index))
    };
    let (mut thread, owner) = match post {
        Post::Start { item, passage, note } => {
            if item.kind == Kind::Unknown || item.id.trim().is_empty() || item.id.len() > 512 || item.title.len() > 1024 || item.context.len() > 8192 || item.loop_id.len() > 512 {
                return Err("Missing or oversized feedback context.".into());
            }
            if passage.as_ref().is_some_and(|p| item.kind != Kind::Report || p.quote.trim().is_empty() || p.quote.chars().count() > 2000) {
                return Err("Invalid report passage.".into());
            }
            let id = format!("feedback-{}", all.len() + 1);
            (Thread { id, item, passage, ..Thread::default() }, Some(note))
        }
        Post::Reply { id, note } => (take(&mut all, &id)?, Some(note)),
        Post::Lead { id, rev, acted, text } => {
            let mut thread = take(&mut all, &id)?;
            if thread.rev != rev { return Err("Feedback changed. Read the thread again.".into()); }
            if thread.state == State::Acted || text.len() > 8192 || (acted && text.trim().is_empty()) {
                return Err("Reply to an open thread and describe what you did.".into());
            }
            thread.state = if acted { State::Acted } else { State::Seen };
            if !text.trim().is_empty() {
                let note = Note { reaction: Reaction::Comment, text, ..Note::default() };
                thread.notes.push(Entry { lead: true, at_ms, note });
            }
            (thread, None)
        }
    };
    if let Some(note) = owner {
        if note.reaction == Reaction::Unknown || note.text.len() > 8192 || note.attachment.len() > 2048 ||
            (note.reaction == Reaction::Comment && note.text.trim().is_empty() && note.attachment.trim().is_empty()) {
            return Err("Choose a reaction, write a comment or attach a file within the size limits.".into());
        }
        thread.notes.push(Entry { lead: false, at_ms, note });
        thread.state = State::New;
    }
    thread.rev += 1;
    let id = thread.id.clone();
    all.insert(0, thread);
    make_dir(&dir(home, key)).map_err(|e| e.to_string())?;
    store.change(None, |kept| *kept = all)?;
    Ok(id)
}

/// Project the owner's notes at prompt time, so there is only one durable write.
pub(super) fn memory(home: &Path, key: &str, id: &str) -> Vec<super::person::Told> {
    let mut notes = Vec::new();
    for thread in read(home, key).unwrap_or_default().into_iter().rev() {
        if id.is_empty() || thread.item.loop_id != id { continue; }
        let quote = thread.passage.map(|p| format!(" on “{}”", p.quote)).unwrap_or_default();
        for entry in thread.notes.into_iter().filter(|e| !e.lead) {
            let text = format!("{}: {} ({}{})", entry.note.reaction.label(), entry.note.text, thread.item.title, quote);
            notes.push(super::person::Told { to: id.into(), at_ms: entry.at_ms, text });
        }
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::{person, testing::Temp};

    #[test]
    fn feedback_survives_restart_and_a_late_lead_cannot_close_a_follow_up() {
        let temp = Temp::new("feedback");
        let home = temp.join("home");
        let report = Item { kind: Kind::Report, id: "edition-7".into(), title: "Friday".into(), loop_id: "weekly".into(), ..Item::default() };
        let quote = Passage::select("café / café", 7..11).unwrap();
        assert_eq!((quote.start, quote.quote.as_str()), (7, "café"));
        assert!(Passage::select("abc", 1..4).is_err());
        let note = Note { reaction: Reaction::NotUseful, text: "yes".into(), attachment: "capture.png".into() };
        let post = Post::Start { item: report, passage: Some(quote), note };
        let send = |post| write(&home, "k", post, 10);
        let id = send(post).unwrap();
        let load = || read(&home, "k").unwrap().remove(0);
        let first = load();
        assert_eq!(first.state, State::New);
        assert_eq!(first.notes[0].note.attachment, "capture.png");
        assert_eq!(first.passage.unwrap().quote, "café");
        let fake_lead = |rev, acted, text: &str| send(Post::Lead { id: id.clone(), rev, acted, text: text.into() });
        fake_lead(1, false, "").unwrap();
        assert_eq!(load().state, State::Seen);
        fake_lead(2, true, "Fixed the summary.").unwrap();
        assert_eq!(load().state, State::Acted);
        send(Post::Reply { id: id.clone(), note: Note { reaction: Reaction::Comment, text: "Keep the figures".into(), ..Note::default() } }).unwrap();
        assert!(fake_lead(3, true, "Old answer").is_err());
        assert_eq!(load().state, State::New);
        assert_eq!(load().notes.len(), 3);
        let memory = person::told(&home, "k", "weekly");
        assert_eq!(memory.len(), 2);
        assert!(memory[0].contains("Not useful") && memory[0].contains("café"));
        assert!(memory[1].contains("Keep the figures"));
        assert!(person::told(&home, "k", "daily").is_empty());
        assert!(read(&home, "other").unwrap().is_empty());
    }
}
