//! Writes the accounts of one chat into the text of a factory's file. All
//! else in the file stays as it is, letter for letter: the text is read again
//! after the change, and anything that would be different refuses it. Nothing
//! counts by this: the file still needs the person's approval.

use super::file::parse;
use super::spec::EngineFile;
use crate::works::sources::ChatOwner;

/// Accounts of one chat at most.
pub const MAX_ACCOUNTS: usize = 20;

/// Whether a line begins the top-level key `owners`.
fn begins(line: &str) -> bool {
    let rest = ["owners", "\"owners\"", "'owners'"].iter().find_map(|key| line.strip_prefix(key));
    rest.is_some_and(|rest| rest.trim_start().starts_with(':'))
}

/// Whether a line belongs to the key above it.
fn inside(line: &str) -> bool {
    line.trim().is_empty() || line.starts_with([' ', '\t', '#', '}', ']'])
}

/// The comment of a line, without its `#`.
fn comment(line: &str) -> Option<&str> {
    let (mut quote, mut before) = (None, ' ');
    for (at, c) in line.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '#' && before.is_whitespace() => return Some(line[at + 1..].trim()),
            None if matches!(c, '"' | '\'') => quote = Some(c),
            None => {}
        }
        before = c;
    }
    None
}

/// A text as one YAML word, whatever is in it.
fn quoted(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

/// `file` without who the person is in any chat.
fn rest(mut file: EngineFile) -> EngineFile {
    file.more.owners.clear();
    file.more.at_once.clear();
    file
}

/// `text` with exactly these accounts for `chat` (none: the chat is not
/// named any more). `Err`: why nothing can be written.
pub fn set(text: &str, chat: &str, accounts: &[ChatOwner]) -> Result<String, String> {
    let before = parse(text).file.ok_or("the file has mistakes: correct it first (atelier factory check)")?;
    let chat = chat.trim().to_lowercase();
    if chat.is_empty() {
        return Err("the chat has no name".into());
    }
    if accounts.len() > MAX_ACCOUNTS {
        return Err(format!("a chat has at most {MAX_ACCOUNTS} accounts of yours"));
    }
    let (mut owners, mut at_once) = (before.more.owners.clone(), before.more.at_once.clone());
    let mut ids: Vec<String> = Vec::new();
    for one in accounts {
        let id = crate::todos::account_id(&one.account).ok_or_else(|| format!("{:?} is no account id: write the id that the chat gives to the account, not the name that it shows", one.account))?;
        if ids.contains(&id) {
            return Err(format!("the account {id} is there twice"));
        }
        ids.push(id);
    }
    let marked: Vec<String> = ids.iter().zip(accounts).filter(|(_, one)| one.at_once).map(|(id, _)| id.clone()).collect();
    for (all, new) in [(&mut owners, ids), (&mut at_once, marked)] {
        all.retain(|name, list| *name != chat && !list.is_empty());
        if !new.is_empty() {
            all.insert(chat.clone(), new);
        }
    }
    if (&owners, &at_once) == (&before.more.owners, &before.more.at_once) {
        return Ok(text.to_owned());
    }

    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mark = if text.starts_with('\u{feff}') { "\u{feff}" } else { "" };
    let lines: Vec<&str> = text[mark.len()..].lines().collect();
    let from = lines.iter().position(|line| begins(line)).unwrap_or(lines.len());
    let mut to = (from + 1).min(lines.len());
    while to < lines.len() && inside(lines[to]) {
        to += 1;
    }
    // What stands right above the next key belongs to that one.
    while to > from + 1 && (lines[to - 1].trim().is_empty() || lines[to - 1].starts_with('#')) {
        to -= 1;
    }
    let mut block: Vec<String> = Vec::new();
    let comments = lines[from..to].iter().filter_map(|line| comment(line));
    if owners.is_empty() {
        block.extend(comments.map(|words| format!("# {words}")));
    } else {
        block.push("owners:".into());
        block.extend(comments.map(|words| format!("  # {words}")));
        for (name, ids) in &owners {
            block.push(format!("  {}:", quoted(name)));
            let marked = at_once.get(name);
            block.extend(ids.iter().map(|id| if marked.is_some_and(|ids| ids.contains(id)) { format!("    - {{ id: {}, accept: at-once }}", quoted(id)) } else { format!("    - {}", quoted(id)) }));
        }
    }
    let kept = |lines: &[&str]| lines.iter().map(|line| (*line).to_owned()).collect::<Vec<_>>();
    let new = [kept(&lines[..from]), block, kept(&lines[to..])].concat();
    let new = format!("{mark}{}{end}", new.join(end));

    let after = parse(&new).file.ok_or("the accounts do not fit into the file as it is written: change `owners` there by hand")?;
    let same = (&after.more.owners, &after.more.at_once) == (&owners, &at_once) && rest(after) == rest(before);
    if same { Ok(new) } else { Err("the accounts cannot be written without changing something else in the file: change `owners` there by hand".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(account: &str, at_once: bool) -> ChatOwner {
        ChatOwner { account: account.into(), at_once, ..Default::default() }
    }

    const FILE: &str = "name: Paint\n\n# How it asks.\nbrief: { at: \"08:00\" }\n";

    #[test]
    fn a_first_chat_comes_at_the_end_and_goes_again() {
        let one = set(FILE, " Team Chat ", &[owner("42", true), owner("7", false)]).unwrap();
        assert_eq!(one, format!("{FILE}owners:\n  \"team chat\":\n    - {{ id: \"42\", accept: at-once }}\n    - \"7\"\n"));
        let read = parse(&one).file.unwrap().more;
        assert_eq!((&read.owners["team chat"], &read.at_once["team chat"]), (&vec!["42".to_owned(), "7".to_owned()], &vec!["42".to_owned()]));
        assert_eq!(set(&one, "team chat", &[owner("42", true), owner("7", false)]).unwrap(), one, "nothing changed");
        assert_eq!(set(&one, "Team chat", &[]).unwrap(), FILE);
        assert_eq!(set(FILE, "other", &[]).unwrap(), FILE);
    }

    #[test]
    fn only_the_block_of_the_accounts_changes() {
        for (block, more) in [
            ("owners: { chat: [\"1\"], other: [{ id: \"2\", accept: at-once }] }   # Me.\n", "  # Me.\n"),
            ("owners: {\n  chat: [\"1\"],\n  other: [{ id: \"2\", accept: at-once }]\n  }\n", ""),
            ("owners:\n  chat:   # My \"own\" one\n    - 1\n\n  other:\n    - id: \"2\"\n      accept: at-once\n", "  # My \"own\" one\n"),
        ] {
            let text = format!("name: Paint\n{block}\n# How it asks.\nbrief: {{ at: \"08:00\" }}\n");
            let new = set(&text, "Chat", &[owner("9", false)]).unwrap();
            assert_eq!(new, format!("name: Paint\nowners:\n{more}  \"chat\":\n    - \"9\"\n  \"other\":\n    - {{ id: \"2\", accept: at-once }}\n\n# How it asks.\nbrief: {{ at: \"08:00\" }}\n"));
        }
    }

    #[test]
    fn the_ends_of_the_lines_stay() {
        let text = format!("\u{feff}{}", FILE.replace('\n', "\r\n"));
        let new = set(&text, "chat", &[owner("1", false)]).unwrap();
        assert!(new.starts_with(&text) && new.ends_with("- \"1\"\r\n") && !new.replace("\r\n", "").contains('\n'), "{new:?}");
    }

    #[test]
    fn what_is_no_account_or_no_file_is_refused() {
        assert!(set("name: [", "chat", &[owner("1", false)]).unwrap_err().contains("mistakes"));
        assert!(set(FILE, "chat", &[owner("Ana Silva", false)]).unwrap_err().contains("not the name"));
        assert!(set(FILE, "chat", &[owner("1", false), owner(" 1", true)]).unwrap_err().contains("twice"));
        assert!(set(FILE, " ", &[owner("1", false)]).is_err());
        let many: Vec<ChatOwner> = (0..=MAX_ACCOUNTS).map(|n| owner(&n.to_string(), false)).collect();
        assert!(set(FILE, "chat", &many).is_err());
        // An odd name or id can hurt nothing: it is one word.
        for (chat, id) in [("a: b # c", "x\"y"), ("- \\n", "{z}"), ("\u{e9}'", "#1")] {
            let new = set(FILE, chat, &[owner(id, true)]).unwrap();
            assert_eq!(parse(&new).file.unwrap().more.at_once[chat.trim()], [id]);
        }
    }
}
