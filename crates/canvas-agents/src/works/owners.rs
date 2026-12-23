//! Who the person is in a connected chat, as the file of a factory says it:
//! a window reads and changes that part of the file. What it writes counts
//! only after the approval of the file; what it takes away counts at once.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use canvas_model::todos::TodoBook;
use canvas_model::works::keeper::{file, owners};
use canvas_model::works::sources::{ChatOwner, ChatView};
use sha2::{Digest, Sha256};

use super::Registration;
use super::world::{FILE, approval_of};

/// The factory whose group has the board of a chat; `None`: no factory.
fn factory_of(home: &Path, canvas: &str, book: &TodoBook, board: &str) -> Result<Option<Registration>, String> {
    let all = super::connected(home).map_err(|e| format!("the list of the factories cannot be read: {e}"))?;
    let board = book.find_board(board).map_or(board, |b| b.id.as_str());
    Ok(all.into_iter().find(|reg| reg.canvas == canvas && book.group_board_ids(&reg.group).iter().any(|id| id == board)))
}

fn path_of(reg: &Registration) -> PathBuf {
    Path::new(&reg.folder).join(".canvas").join(FILE)
}

/// The text of a factory's file, whole: what is not text cannot be written back.
fn read(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
    if bytes.len() > file::MAX_BYTES {
        return Err(format!("{} is too large", path.display()));
    }
    String::from_utf8(bytes).map_err(|_| format!("{} is not UTF-8 text", path.display()))
}

/// Stands for the file as the person saw it.
fn digest(text: &str) -> String {
    Sha256::digest(text).iter().take(12).map(|b| format!("{b:02x}")).collect()
}

/// What a window shows of the chat `chat`, whose requests go to `board`.
pub(crate) fn view(home: &Path, canvas: &str, book: &TodoBook, chat: &str, board: &str) -> ChatView {
    let reg = match factory_of(home, canvas, book, board) {
        Ok(Some(reg)) => reg,
        Ok(None) => return ChatView::default(),
        Err(problem) => return ChatView { problem, ..Default::default() },
    };
    let path = path_of(&reg);
    let known = ChatView { group: reg.group.clone(), factory: reg.name.clone(), path: path.display().to_string(), ..Default::default() };
    let text = match read(&path) {
        Ok(text) => text,
        Err(problem) => return ChatView { problem, ..known },
    };
    let Some(parsed) = file::parse(&text).file else { return ChatView { problem: "The file has mistakes. The version that you approved last still counts. Correct the file first (atelier factory check).".into(), ..known } };
    let chat = chat.trim().to_lowercase();
    let counts = super::chats(home, canvas).into_iter().find(|one| one.group == reg.group);
    let problem = if counts.as_ref().is_some_and(|one| one.unread) { "The approval of the file cannot be read: no account counts.".to_owned() } else { String::new() };
    let has = |of: &BTreeMap<String, Vec<String>>, id: &String| of.get(&chat).is_some_and(|ids| ids.contains(id));
    let owner = |id: &String| ChatOwner { account: id.clone(), at_once: has(&parsed.more.at_once, id), counts: counts.as_ref().is_some_and(|one| has(&one.owners, id)), counts_at_once: counts.as_ref().is_some_and(|one| has(&one.at_once, id)) };
    let owners = parsed.more.owners.get(&chat).into_iter().flatten().map(owner).collect();
    ChatView { seen: digest(&text), owners, waits: approval_of(home, &reg).state != "approved", problem, ..known }
}

/// Writes the accounts of a chat into the file. `seen`: the file that the
/// person saw (`None`: whatever it says now).
pub(crate) fn set(home: &Path, canvas: &str, book: &TodoBook, chat: &str, board: &str, seen: Option<&str>, accounts: &[ChatOwner]) -> Result<String, String> {
    let Some(reg) = factory_of(home, canvas, book, board)? else {
        // Nothing names an account, so nothing is to be taken away.
        return if accounts.is_empty() { Ok(String::new()) } else { Err("The board of this chat belongs to no factory, and only a factory's file can name accounts. Nothing was changed.".into()) };
    };
    let path = path_of(&reg);
    let text = match read(&path) {
        Ok(text) => text,
        Err(why) => return Err(format!("{why}. Nothing was changed.")),
    };
    if seen.is_some_and(|seen| seen != digest(&text)) {
        return Err("The file of the factory changed after you looked. Close this and look again. Nothing was changed.".into());
    }
    let new = owners::set(&text, chat, accounts).map_err(|why| format!("{}: {why}. Nothing was changed.", path.display()))?;
    if new == text {
        return Ok(String::new());
    }
    write(&path, &new).map_err(|e| format!("{} cannot be written: {e}. Nothing was changed.", path.display()))?;
    Ok(if approval_of(home, &reg).state == "approved" { format!("{} is written.", path.display()) } else { format!("{} is written. A new account or mark counts after you approve the file.", path.display()) })
}

/// Whole or not at all.
fn write(path: &Path, text: &str) -> std::io::Result<()> {
    let rights = std::fs::metadata(path)?.permissions();
    if rights.readonly() {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "it is read-only"));
    }
    let temp = path.with_extension(format!("yaml.{}.tmp", std::process::id()));
    let written = std::fs::write(&temp, text).and_then(|()| std::fs::set_permissions(&temp, rights)).and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

#[cfg(test)]
mod tests {
    use canvas_model::todos::{Actor, Ctx, TodoOp};
    use canvas_model::works::keeper::trust::Approval;

    use super::super::{dir, make_dir, set_connected, testing, world};
    use super::*;

    fn owner(account: &str, at_once: bool) -> ChatOwner {
        ChatOwner { account: account.into(), at_once, ..Default::default() }
    }

    #[test]
    fn an_account_counts_after_the_approval_and_goes_at_once() {
        let temp = testing::Temp::new("chat-owners");
        let (home, folder) = (temp.join("home"), temp.join("paint-app"));
        std::fs::create_dir_all(folder.join(".canvas")).unwrap();
        let reg = Registration { key: "paint-app-1".into(), folder: folder.display().to_string(), canvas: "c1".into(), group: "g1".into(), name: "Paint app".into(), connected_ms: 1 };
        set_connected(&home, std::slice::from_ref(&reg)).unwrap();
        make_dir(&dir(&home, &reg.key)).unwrap();
        let path = folder.join(".canvas").join(FILE);
        std::fs::write(&path, "name: Paint app   # Mine.\n").unwrap();
        let mut book = TodoBook::default();
        for (name, group) in [("Paint", "g1"), ("Other", "g2")] {
            book.apply(TodoOp::AddBoard { name: name.into(), prefix: None, parent: None, groups: vec![group.into()], x: None, y: None }, &Actor::human(), &Ctx::at(1)).unwrap();
        }
        let (board, other) = (book.boards[0].id.clone(), book.boards[1].id.clone());
        let approve = || {
            let (file, hashes, _) = world::to_approve(&folder).unwrap();
            world::trust(&dir(&home, &reg.key)).0.change(None, |approval| *approval = Some(Approval::default().renew(&file, &hashes, "you", 1))).unwrap();
        };
        let look = || view(&home, "c1", &book, "Team chat", &board);
        let write = |seen: &str, accounts: &[ChatOwner]| set(&home, "c1", &book, "Team chat", &board, Some(seen), accounts);
        approve();
        let first = look();
        assert_eq!((first.factory.as_str(), first.group.as_str(), first.waits, first.owners.len(), first.problem.as_str()), ("Paint app", "g1", false, 0, ""));

        let said = write(&first.seen, &[owner("42", true), owner("7", false)]).unwrap();
        assert!(said.contains("after you approve"), "{said}");
        assert!(std::fs::read_to_string(&path).unwrap().starts_with("name: Paint app   # Mine.\n"));
        let of = |view: &ChatView| view.owners.iter().map(|o| (o.account.clone(), o.at_once, o.counts, o.counts_at_once)).collect::<Vec<_>>();
        assert_eq!((look().waits, of(&look())), (true, vec![("42".into(), true, false, false), ("7".into(), false, false, false)]), "the approval is not gone around");
        assert!(super::super::chats(&home, "c1").iter().all(|one| one.owners.is_empty() && one.at_once.is_empty()));
        assert!(write(&first.seen, &[]).unwrap_err().contains("changed after you looked"));
        approve();
        assert_eq!((look().waits, of(&look())), (false, vec![("42".into(), true, true, true), ("7".into(), false, true, false)]));

        // Less counts at once.
        write(&look().seen, &[owner("42", false)]).unwrap();
        assert_eq!(of(&look()), [("42".into(), false, true, false)]);
        assert!(!set(&home, "c1", &book, "Team chat", &board, None, &[]).unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "name: Paint app   # Mine.\n");

        // A board of no factory, and a file with a mistake.
        assert_eq!(view(&home, "c1", &book, "Team chat", &other), ChatView::default());
        assert!(set(&home, "c1", &book, "Team chat", &other, None, &[owner("1", false)]).unwrap_err().contains("no factory"));
        std::fs::write(&path, "name: [").unwrap();
        assert!(look().problem.contains("mistakes"));
        assert!(write(&digest("name: ["), &[owner("1", false)]).unwrap_err().contains("mistakes"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "name: [");
    }
}
