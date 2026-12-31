//! `atelier selftest update`: an update as a person does it, with real
//! programs of two versions and made-up data. It runs only on a GitHub
//! machine: it writes in the schedule of the user and in the home folder.
//!
//! - `--part files --old PROGRAM`: the files of an older version in this one,
//!   the files of this one in the older, and the way back with the copy.
//! - `--part names --old PROGRAM`: the folder, the command and the variables
//!   from before the rename still work.
//! - `--part package --app PROGRAM --install SCRIPT`: `SCRIPT` puts another
//!   build in the place of the installed `PROGRAM` while a worker runs; then
//!   the service is killed and its entry in the scheduler starts it again;
//!   and on systemd a unit is stopped while a worker runs.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use canvas_agents::scheduler;
use canvas_agents::works::{self, store, watch, world};
use canvas_agents::{reports, todos_cli};
use canvas_common::legacy;
use canvas_common::paths::Instance;
use canvas_common::protocol::ClientMsg;
use canvas_core::conn::{self, Conn};
use canvas_model::sync::{Op, Opened};
use canvas_model::works::keeper::state::{KeeperState, Outcome, Phase};
use canvas_sys::process;
use serde_json::{Value, json};

const MINUTE: Duration = Duration::from_secs(60);

pub fn run(part: &str, old: Option<PathBuf>, app: Option<PathBuf>, install: Option<PathBuf>) -> Result<()> {
    ensure!(std::env::var("GITHUB_ACTIONS").is_ok_and(|v| v == "true"), "this self-test writes in the schedule and in the home folder of the user: it runs only on a GitHub machine");
    let root = std::env::temp_dir().join(format!("atelier-update-{}", std::process::id()));
    let old = || old.clone().context("--old PROGRAM");
    let result = match part {
        "files" => files(&root, &old()?),
        "names" => names(&old()?),
        "package" => package(&root, &app.context("--app PROGRAM")?, &install.context("--install SCRIPT")?),
        other => bail!("--part is files, names or package, not {other:?}"),
    };
    if result.is_ok() {
        let _ = std::fs::remove_dir_all(&root);
        println!("PASS");
    }
    result
}

/// The installation, as a script of the system's own shell.
fn installs(script: &Path) -> Command {
    let mut command = Command::new(if cfg!(windows) { "powershell" } else { "bash" });
    if cfg!(windows) {
        command.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]);
    }
    command.arg(script);
    command
}

/// What a command said and whether it was successful.
struct Said {
    ok: bool,
    text: String,
}

/// Runs a command to its end, in 90 seconds at most.
fn said(command: &mut Command) -> Result<Said> {
    let file = std::env::temp_dir().join(format!("atelier-update-said-{}", uuid::Uuid::new_v4()));
    let out = std::fs::File::create(&file)?;
    let mut child = command.stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out).spawn().with_context(|| format!("cannot start {command:?}"))?;
    let end = Instant::now() + 3 * MINUTE / 2;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > end {
            let _ = child.kill();
            bail!("{command:?} did not end: {}", std::fs::read_to_string(&file).unwrap_or_default());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let text = String::from_utf8_lossy(&std::fs::read(&file)?).into_owned();
    let _ = std::fs::remove_file(&file);
    println!("    $ {} → {}\n      {}", command.get_args().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" "), status, text.trim().replace('\n', "\n      "));
    Ok(Said { ok: status.success(), text })
}

fn until<T>(what: &str, limit: Duration, mut found: impl FnMut() -> Option<T>) -> Result<T> {
    let end = Instant::now() + limit;
    loop {
        if let Some(found) = found() {
            return Ok(found);
        }
        ensure!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Everything of `old` is in `new`. A list can be longer now.
fn kept(new: &Value, old: &Value, at: &str) -> Result<()> {
    match (new, old) {
        (_, Value::Null) => Ok(()),
        (Value::Object(new), Value::Object(old)) => old.iter().try_for_each(|(key, value)| kept(new.get(key).unwrap_or(&Value::Null), value, &format!("{at}.{key}"))),
        (Value::Array(new), Value::Array(old)) => old.iter().enumerate().try_for_each(|(n, value)| kept(new.get(n).unwrap_or(&Value::Null), value, &format!("{at}[{n}]"))),
        (new, old) if new == old => Ok(()),
        // Counters of the todo book: each change of it counts.
        (Value::Number(new), Value::Number(old)) if (at.ends_with(".rev") || at.contains(".seq.")) && new.as_u64() > old.as_u64() => Ok(()),
        // A version may leave out what is empty.
        (Value::Null, old) if [json!(""), json!(false), json!(0), json!([]), json!({})].contains(old) => Ok(()),
        _ => bail!("{at} was {old} and is {new}"),
    }
}

fn read(path: &Path) -> Result<Value> {
    serde_json::from_slice(&std::fs::read(path).with_context(|| path.display().to_string())?).with_context(|| path.display().to_string())
}

/// A data home, and the programs that open it one after the other.
struct Home {
    root: PathBuf,
    instance: Instance,
    canvas: String,
}

impl Home {
    fn new(root: &Path, home: PathBuf, name: &str) -> Result<Home> {
        let folder = root.join("Paint app");
        std::fs::create_dir_all(folder.join(".canvas"))?;
        std::fs::create_dir_all(root.join("sessions"))?;
        Ok(Home { root: root.to_owned(), instance: Instance { name: name.into(), home, sessions_dir: root.join("sessions") }, canvas: String::new() })
    }

    fn folder(&self) -> PathBuf {
        self.root.join("Paint app")
    }

    fn cli(&self, program: &Path, words: &[&str]) -> Result<Said> {
        let mut command = Command::new(program);
        command.args(words).arg("--home").arg(&self.instance.home).arg("--instance").arg(&self.instance.name).arg("--sessions-dir").arg(&self.instance.sessions_dir);
        said(&mut command)
    }

    fn conn(&self) -> Result<Conn> {
        until("a service that answers", MINUTE, || conn::try_connect(&self.instance).ok())
    }

    fn start(&self, program: &Path) -> Result<Conn> {
        let started = self.cli(program, &["service", "start"])?;
        ensure!(started.ok, "the service does not start; its log:\n{}", std::fs::read_to_string(self.instance.log_path()).unwrap_or_default());
        self.conn()
    }

    fn stop(&self, conn: Conn) -> Result<()> {
        let (stats, _) = crate::service_install::stats_and_terminals(&conn)?;
        let identity = process::identity(stats.pid);
        conn.tx.send(ClientMsg::Shutdown)?;
        until("the end of the service", MINUTE, || identity.as_ref().is_none_or(|identity| !process::is(stats.pid, identity)).then_some(()))
    }

    /// Opens the canvas as a window does, and answers its document.
    fn open(&mut self, conn: &Conn) -> Result<(Opened, Value)> {
        let (opened, _) = conn::open_doc(conn, None, false, &self.folder().display().to_string(), MINUTE)?;
        self.canvas = opened.doc.canvas_id.clone().context("a canvas has an id")?;
        let routing = json!({ "canvas": self.canvas, "groups": [{ "id": "g1", "name": "Paint", "folder": self.folder().display().to_string() }], "members": {}, "names": {}, "no_messages": [], "passive": [] });
        conn.tx.send(ClientMsg::Routing { json: routing.to_string() })?;
        let doc = serde_json::to_value(&opened.doc)?;
        Ok((opened, doc))
    }

    fn edit(&self, conn: &Conn, opened: &Opened, ops: &[Op]) -> Result<()> {
        Ok(conn.tx.send(ClientMsg::DocEdit { key: opened.key.clone(), base: opened.version, ops_json: serde_json::to_string(ops)? })?)
    }

    fn book_path(&self) -> PathBuf {
        todos_cli::book_path(&self.instance.home, &self.canvas)
    }

    fn book(&self) -> Option<Value> {
        read(&self.book_path()).ok()
    }

    fn todo(&self, title: &str) -> Option<Value> {
        self.book()?["todos"].as_array()?.iter().find(|todo| todo["title"] == title).cloned()
    }
}

fn send(conn: &Conn, value: Value) -> Result<()> {
    Ok(conn.tx.send(ClientMsg::Bus { json: value.to_string() })?)
}

fn op(conn: &Conn, op: Value) -> Result<()> {
    send(conn, json!({ "action": "todos", "op": op }))
}

fn session(id: &str, name: &str, x: i32, folder: &Path) -> Result<Op> {
    Ok(Op::PutNode(Box::new(serde_json::from_value(json!({ "id": id, "kind": "session", "name": name, "x": x, "y": 4, "cwd": folder.display().to_string(), "agent": "claude", "agent_session": format!("made-up-{id}") }))?)))
}

/// Everything a person has, made by the older program. Answers the files and
/// what is in them.
fn fill(home: &mut Home, old: &Path) -> Result<Vec<(PathBuf, Vec<u8>)>> {
    let conn = home.start(old)?;
    let (opened, _) = home.open(&conn)?;
    let group = Op::PutGroup(Box::new(serde_json::from_value(json!({ "id": "g1", "name": "Paint", "x": 0, "y": 0, "w": 90, "h": 20, "color": 2, "folder": home.folder().display().to_string() }))?));
    home.edit(&conn, &opened, &[group, session("s1", "Paint the fence", 2, &home.folder())?, session("s2", "Look at the fence", 40, &home.folder())?])?;
    op(&conn, json!({ "op": "add_board", "name": "Paint", "prefix": "PNT", "groups": ["g1"] }))?;
    until("the board", MINUTE, || home.book().filter(|book| book["boards"][0]["prefix"] == "PNT"))?;
    for title in ["Buy blue paint", "Paint the fence blue", "Clean the brushes"] {
        op(&conn, json!({ "op": "add", "board": "PNT", "title": title, "type": "feature", "status": "todo", "body": "As they asked.", "labels": ["fence"], "checklist": ["First", "Second"] }))?;
        until(title, MINUTE, || home.todo(title))?;
    }
    let first = home.todo("Buy blue paint").and_then(|todo| todo["id"].as_str().map(str::to_owned)).context("the id of a todo")?;
    let second = home.todo("Paint the fence blue").and_then(|todo| todo["id"].as_str().map(str::to_owned)).context("the id of a todo")?;
    for words in [vec!["todo", "note", first.as_str(), "It costs 12 euros."], vec!["todo", "check", second.as_str(), "1"], vec!["todo", "relate", second.as_str(), "--blocked-by", first.as_str()], vec!["todo", "done", first.as_str()]] {
        ensure!(home.cli(old, &words)?.ok);
    }
    let note = home.root.join("note.md");
    std::fs::write(&note, "Two coats are enough.\n")?;
    ensure!(home.cli(old, &["config", "client", "auto"])?.ok);
    ensure!(home.cli(old, &["note", "new", "--title", "The colour", "--md", &note.display().to_string()])?.ok);
    for title in ["The first coat is dry", "The second coat is dry"] {
        ensure!(home.cli(old, &["report", "publish", "--source", "A script", "--message", "Look at it.", "--title", title])?.ok);
    }
    let one = reports::read_snapshot(&home.instance.home).reports.first().map(|report| report.id.clone()).context("a report")?;
    send(&conn, json!({ "action": "reports", "op": "read", "ids": [one] }))?;
    until("a report that was read", MINUTE, || reports::read_snapshot(&home.instance.home).reports.iter().any(|report| report.read_ms != 0).then_some(()))?;
    // As a window writes it.
    let prefs = home.instance.home.join("prefs");
    std::fs::create_dir_all(&prefs)?;
    std::fs::write(prefs.join(format!("{}-{}.json", home.instance.name, opened.key)), r#"{"view":{"x":-7,"y":3,"zoom":1},"ui":{"sidebar_width":44,"sidebar_visible":true,"terminal_percent":61,"tiled":false,"collapsed":["g1"]},"tiles":[],"selected":"s2"}"#)?;
    until("the canvas on the disk", MINUTE, || read(&home.instance.home.join("canvas.json")).ok().filter(|doc| doc["nodes"].as_array().is_some_and(|nodes| nodes.len() == 2)))?;
    home.stop(conn)?;
    Ok(all_files(home))
}

/// The person's data in the home: all JSON files and notes that are no
/// program, log or message of a running service.
fn all_files(home: &Home) -> Vec<(PathBuf, Vec<u8>)> {
    let (mut found, mut folders) = (Vec::new(), vec![home.instance.home.clone()]);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
            if path.is_dir() {
                if folder != home.instance.home || !["bin", "cli", "plugin", "run", "backups", "bus", "group-skills"].contains(&name.as_str()) {
                    folders.push(path);
                }
            } else if (name.ends_with(".json") || name.ends_with(".md")) && !name.starts_with("service") && !name.starts_with("book.v") {
                found.extend(std::fs::read(&path).ok().map(|bytes| (path, bytes)));
            }
        }
    }
    found.sort();
    found
}

/// All of `files` is still in the home, in the words of a newer version.
fn nothing_lost(files: &[(PathBuf, Vec<u8>)]) -> Result<()> {
    ensure!(files.len() >= 7, "too few files to say anything: {:?}", files.iter().map(|(path, _)| path).collect::<Vec<_>>());
    for (path, bytes) in files {
        let now = std::fs::read(path).with_context(|| format!("{} is gone", path.display()))?;
        if &now == bytes {
            continue;
        }
        let (now, mut before): (Value, Value) = (serde_json::from_slice(&now)?, serde_json::from_slice(bytes)?);
        if path.ends_with("book.json") {
            before["version"] = now["version"].clone();
        }
        kept(&now, &before, &path.display().to_string())?;
        println!("    changed, nothing lost: {}", path.display());
    }
    Ok(())
}

fn copies(home: &Path, kind: &str) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(home.join("backups")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(kind))).collect();
    all.sort();
    all
}

/// Copies the content of a copy over the home, as the manual says.
fn put_back(copy: &Path, home: &Path) -> Result<()> {
    for entry in std::fs::read_dir(copy)? {
        let entry = entry?;
        let to = home.join(entry.file_name());
        if entry.path().is_dir() {
            std::fs::create_dir_all(&to)?;
            put_back(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

fn files(root: &Path, old: &Path) -> Result<()> {
    let new = std::env::current_exe()?;
    let mut home = Home::new(root, root.join("home"), "updprobe")?;
    println!("  · an older version makes the data ({})", said(Command::new(old).arg("--version"))?.text.trim());
    let before = fill(&mut home, old)?;
    let old_book = home.book().context("the book")?;
    ensure!(old_book["version"] == 1, "the older book: {}", old_book["version"]);

    println!("  · this version opens it, and nothing is lost");
    let conn = home.start(&new)?;
    let (opened, doc) = home.open(&conn)?;
    until("the book of this version", MINUTE, || home.book().filter(|book| book["version"] == canvas_model::todos::VERSION))?;
    ensure!(doc["nodes"].as_array().is_some_and(|nodes| nodes.len() == 2) && doc["groups"][0]["name"] == "Paint", "{doc}");
    let copy = copies(&home.instance.home, "update-");
    ensure!(copy.len() == 1, "one copy before the first write: {copy:?}");
    for (path, bytes) in before.iter().filter(|(path, _)| !path.components().any(|part| ["items", "notebook"].iter().any(|name| part.as_os_str() == *name))) {
        let copied = copy[0].join(path.strip_prefix(&home.instance.home)?);
        ensure!(std::fs::read(&copied).is_ok_and(|copied| &copied == bytes), "{} is as the older version wrote it", copied.display());
    }
    ensure!(home.cli(&new, &["config"])?.text.contains("client  auto"));
    ensure!(home.cli(&new, &["report", "list"])?.text.contains("The first coat is dry"));
    ensure!(home.cli(&new, &["note", "list"])?.text.contains("The colour"));
    ensure!(home.cli(&new, &["todo", "list"])?.text.contains("Paint the fence blue"));
    nothing_lost(&before)?;

    println!("  · this version adds what the older one does not know");
    home.edit(&conn, &opened, &[session("s3", "Paint the door", 2, &home.folder())?])?;
    op(&conn, json!({ "op": "add", "board": "PNT", "title": "The house is blue", "status": "todo", "level": "goal", "done_when": ["The fence is blue"], "lane": "do" }))?;
    let goal = until("the goal", MINUTE, || home.todo("The house is blue"))?;
    send(&conn, json!({ "action": "reports", "op": "wish", "key": "paint-app|alert", "wish": "less" }))?;
    ensure!(home.cli(&new, &["report", "publish", "--source", "A script", "--message", "Both coats.", "--title", "All is dry", "--goal", goal["id"].as_str().unwrap_or_default()])?.ok);
    until("the canvas on the disk", MINUTE, || read(&home.instance.home.join("canvas.json")).ok().filter(|doc| doc["nodes"].as_array().is_some_and(|nodes| nodes.len() == 3)))?;
    home.stop(conn)?;
    let after = all_files(&home);
    let book = std::fs::read(home.book_path())?;

    println!("  · the older version opens the canvas, the reports and the settings, and refuses to change the todos");
    let conn = home.start(old)?;
    let (_, doc) = home.open(&conn)?;
    ensure!(doc["nodes"].as_array().is_some_and(|nodes| nodes.len() == 3), "{doc}");
    ensure!(home.cli(old, &["config"])?.text.contains("client  auto"));
    ensure!(home.cli(old, &["report", "list"])?.text.contains("All is dry"));
    ensure!(home.cli(old, &["note", "list"])?.text.contains("The colour"));
    ensure!(home.cli(old, &["todo", "list"])?.text.contains("The house is blue"), "the older version shows the todos");
    let refused = home.cli(old, &["todo", "add", "By the older version", "--type", "feature", "--board", "Paint"])?;
    ensure!(!refused.ok && refused.text.contains("written by a newer"), "a clear message");
    let entry = home.cli(old, &["works-watch"])?;
    ensure!(!entry.ok, "the watch entry of this version does nothing in the older one");
    home.stop(conn)?;
    ensure!(std::fs::read(home.book_path())? == book, "the older version did not touch the todo book");
    // It keeps its own words of a file and drops the others: the state of the
    // inbox and of a window. All other files keep everything.
    let (own, all): (Vec<_>, Vec<_>) = after.into_iter().partition(|(path, _)| path.ends_with("reports/state.json"));
    nothing_lost(&all)?;
    for (path, bytes) in own {
        if let Err(lost) = kept(&read(&path)?, &serde_json::from_slice(&bytes)?, "reports/state.json") {
            println!("    known: the older version drops {lost:#}");
        }
    }

    println!("  · the way back: the copy over the home, and the older version works as before");
    put_back(&copy[0], &home.instance.home)?;
    ensure!(home.book().as_ref() == Some(&old_book));
    let conn = home.start(old)?;
    let (_, doc) = home.open(&conn)?;
    ensure!(doc["nodes"].as_array().is_some_and(|nodes| nodes.len() == 2), "{doc}");
    ensure!(home.cli(old, &["todo", "add", "By the older version", "--type", "feature", "--board", "Paint"])?.ok);
    until("the older version's todo", MINUTE, || home.todo("By the older version"))?;
    home.stop(conn)?;
    nothing_lost(&before)?;
    let back = all_files(&home);

    println!("  · and this version again");
    let conn = home.start(&new)?;
    home.open(&conn)?;
    until("the book of this version", MINUTE, || home.book().filter(|book| book["version"] == canvas_model::todos::VERSION))?;
    nothing_lost(&back)?;
    home.stop(conn)
}

fn names(old: &Path) -> Result<()> {
    let new = std::env::current_exe()?;
    let user = dirs::home_dir().context("the home folder")?;
    let (before, after) = (user.join(legacy::HOME_DIR), user.join(canvas_common::paths::HOME_DIR));
    ensure!(!before.exists() && !after.exists(), "a home folder without data of Atelier");
    let root = std::env::temp_dir().join(format!("atelier-names-{}", std::process::id()));
    let mut home = Home::new(&root, before.clone(), "default")?;
    let bare = |program: &Path, words: &[&str], env: &[(String, &Path)]| -> Result<Said> { said(Command::new(program).args(words).envs(env.iter().map(|(key, value)| (key, value)))) };

    println!("  · an older version makes the data in {}", before.display());
    fill(&mut home, old)?;
    let conn = home.start(old)?;
    println!("  · while its service runs, nothing moves");
    let started = bare(&new, &["service", "start"], &[])?;
    ensure!(started.ok && started.text.contains("already running") && !after.exists(), "{}", started.text);
    drop(conn);
    println!("  · then the folder moves, with a copy of its files as they were");
    ensure!(bare(&new, &["migrate", "--yes"], &[])?.ok);
    ensure!(after.join("canvas.json").is_file() && !before.exists());
    let copy = copies(&after, "rename-");
    ensure!(copy.len() == 1 && std::fs::read_to_string(copy[0].join("canvas.json"))?.contains("Paint the fence"));
    ensure!(bare(&new, &["service", "start"], &[])?.ok);
    home.instance.home = after.clone();
    let conn = home.conn()?;
    let (_, doc) = home.open(&conn)?;
    ensure!(doc["nodes"].as_array().is_some_and(|nodes| nodes.len() == 2), "{doc}");

    println!("  · the older command name, folder and variables");
    let command = canvas_sys::host::exe_name(legacy::CLI);
    let version = bare(&new, &["--version"], &[])?.text;
    for (n, program) in [after.join("cli").join(&command), before.join("cli").join(&command)].iter().enumerate() {
        let ran = bare(program, &["--version"], &[])?;
        ensure!(ran.ok && ran.text.contains(version.trim()) && ran.text.contains("deprecated"), "{}: {}", program.display(), ran.text);
        for (m, env) in [vec![], vec![(format!("{}HOME", legacy::ENV_PREFIX), before.as_path())]].iter().enumerate() {
            let title = format!("From an older script {n}{m}");
            ensure!(bare(program, &["report", "publish", "--source", "A script", "--message", "Hello.", "--title", &title], env)?.ok);
            ensure!(reports::read_snapshot(&after).reports.iter().any(|report| report.title == title), "{title:?} is in {}", after.display());
        }
        ensure!(bare(program, &["todo", "list", "--home", &before.display().to_string()], &[])?.text.contains("Paint the fence blue"));
    }
    ensure!(!before.join("reports").exists(), "no second home");
    home.stop(conn)?;
    let _ = std::fs::remove_dir_all(&root);
    std::fs::remove_dir_all(&before)?;
    Ok(std::fs::remove_dir_all(&after)?)
}

/// The installed package, a factory in it, and its workers.
struct Package {
    home: Home,
    app: PathBuf,
}

impl Package {
    fn key(&self) -> String {
        canvas_model::works::key(&self.home.canvas, "g1")
    }

    fn state(&self) -> Option<KeeperState> {
        match store::load(&works::dir(&self.home.instance.home, &self.key()).join("state.json"), 1) {
            store::Loaded::Good(state) => Some(state),
            _ => None,
        }
    }

    /// The pids that the workers wrote when they started, in their order.
    fn workers(&self) -> Vec<u32> {
        std::fs::read_to_string(self.home.root.join("workers")).unwrap_or_default().lines().filter_map(|line| line.trim().parse().ok()).collect()
    }

    /// A step, and the worker that starts for it: the number `n`.
    fn step(&self, conn: &Conn, title: &str, n: usize) -> Result<(u32, String)> {
        op(conn, json!({ "op": "add", "board": "PNT", "title": title, "status": "todo", "level": "step" }))?;
        let pid = until("a worker", 2 * MINUTE, || self.workers().get(n - 1).copied())?;
        Ok((pid, process::identity(pid).context("the worker runs")?))
    }

    /// `n` runs ended well, with one worker for each.
    fn ended(&self, n: usize) -> Result<()> {
        until("the result of the worker", 4 * MINUTE, || self.state().filter(|state| state.runs.values().filter(|run| run.phase == Phase::Ended(Outcome::Good)).count() == n))?;
        // Time to start one that must not be.
        std::thread::sleep(Duration::from_secs(5));
        let runs = self.state().context("the state")?.runs.len();
        ensure!(self.workers().len() == n && runs == n, "{} workers and {runs} runs for {n} steps", self.workers().len());
        Ok(())
    }

    fn service(&self) -> Option<(u32, String)> {
        let conn = conn::try_connect(&self.home.instance).ok()?;
        crate::service_install::stats_and_terminals(&conn).ok().map(|(stats, _)| (stats.pid, conn.service_build.clone()))
    }

    fn route(&mut self) -> Result<Conn> {
        let conn = self.home.conn()?;
        self.home.open(&conn)?;
        Ok(conn)
    }
}

fn package(root: &Path, app: &Path, install: &Path) -> Result<()> {
    // For the services and the workers that this process starts.
    let worker = json!({ "append": root.join("workers").display().to_string(), "sleep_ms": 45_000, "report": { "result": "done", "verdict": true, "line": "It is blue.", "proof": [{ "kind": "test", "target": "looked" }], "hint": { "undo": true } } });
    // SAFETY: no other thread runs yet.
    unsafe {
        std::env::set_var("ATELIER_FAKE_COPILOT", "1");
        std::env::set_var("ATELIER_FAKE_WORKER", worker.to_string());
    }
    let mut p = Package { home: Home::new(root, root.join("home"), "updprobe")?, app: app.to_owned() };
    let agent = root.join("bin").join(canvas_sys::host::exe_name("claude"));
    std::fs::create_dir_all(root.join("bin"))?;
    std::fs::copy(std::env::current_exe()?, &agent)?;
    let agent = json!({ "program": agent.display().to_string(), "args": ["-p", "work"] });
    std::fs::write(p.home.folder().join(".canvas").join("factory.yaml"), format!("name: Paint app\nagents:\n  builder: {agent}\nstages:\n  - {{ id: build, name: Build, agent: builder, limit: 1 }}\n"))?;

    let result = update(&mut p, install).and_then(|()| comes_back(&mut p)).and_then(|()| unit(&mut p));
    if let Err(error) = &result {
        eprintln!("failed: {error:#}\nworkers: {:?}\nstate: {:?}\nlast check: {:?}\nlog:\n{}", p.workers(), p.state().map(|state| state.runs), watch::last(&p.home.instance.home), std::fs::read_to_string(p.home.instance.log_path()).unwrap_or_default());
    }
    // Whatever happened: nothing of it stays. The service first, which writes the entry.
    if let Ok(conn) = conn::try_connect(&p.home.instance) {
        let _ = p.home.stop(conn);
    }
    let removed = watch::remove(&p.home.instance, scheduler::get());
    if !cfg!(windows) {
        let _ = p.home.cli(&p.app, &["service", "uninstall"]);
    }
    works::stop::emergency(&p.home.instance.home, None);
    result.and(removed)
}

fn update(p: &mut Package, install: &Path) -> Result<()> {
    println!("  · a worker runs in the installed package");
    let conn = p.home.start(&p.app)?;
    p.home.open(&conn)?;
    op(&conn, json!({ "op": "add_board", "name": "Paint", "prefix": "PNT", "groups": ["g1"] }))?;
    let fingerprint = world::to_approve(&p.home.folder()).map_err(|e| anyhow::anyhow!("{e:?}"))?.2;
    until("the board", MINUTE, || p.home.book().filter(|book| book["boards"][0]["prefix"] == "PNT"))?;
    send(&conn, json!({ "action": "works", "request": "connect", "op": { "op": "connect", "group": "g1", "fingerprint": fingerprint } }))?;
    let (pid, identity) = p.step(&conn, "Paint the fence blue", 1)?;
    let (service, build) = p.service().context("the service")?;
    drop(conn);

    println!("  · the package is replaced, and the service starts again from the new one");
    ensure!(said(&mut installs(install))?.ok, "the installation");
    let restarted = p.home.cli(&p.app, &["service", "restart", "--yes"])?;
    ensure!(restarted.ok, "{}", restarted.text);
    let conn = p.route()?;
    let (next, next_build) = p.service().context("the new service")?;
    ensure!(next != service && next_build != build, "another build runs: {build}, then {next_build}");
    ensure!(process::is(pid, &identity), "the worker lived through the update");
    let variables = std::fs::read_dir(p.home.instance.home.join("run")).into_iter().flatten().flatten().filter(|file| file.file_name().to_string_lossy().ends_with(".env")).count();
    ensure!(variables == 0, "the variables of the client stay in no file");
    p.ended(1)?;
    ensure!(!process::is(pid, &identity), "the worker ended by itself");
    println!("    {build} → {next_build}, one worker, its result arrived");
    drop(conn);
    Ok(())
}

fn comes_back(p: &mut Package) -> Result<()> {
    let scheduler = scheduler::get();
    println!("  · the service is killed while a worker runs, and {} starts it again", scheduler.name());
    watch::sync(&p.home.instance, scheduler)?;
    let conn = p.route()?;
    let (pid, identity) = p.step(&conn, "Paint the gate blue", 2)?;
    drop(conn);
    let (service, build) = p.service().context("the service")?;
    // The entry can run at once after it was installed: that is not the test.
    std::thread::sleep(Duration::from_secs(20));
    ensure!(p.service().is_some_and(|now| now.0 == service), "the service still runs");
    let killed = process::identity(service).is_some_and(|identity| process::kill_if(service, &identity));
    ensure!(killed, "the probe's own service is killed");
    let since = Instant::now();
    ensure!(process::is(pid, &identity), "the worker lives without the service");
    let (again, again_build) = until("the service from the entry", 6 * MINUTE, || p.service().filter(|now| now.0 != service))?;
    println!("    back after {} s as process {again}", since.elapsed().as_secs());
    ensure!(since.elapsed() <= 5 * MINUTE + Duration::from_secs(30), "within 5 minutes");
    ensure!(again_build == build, "the same build: {build}, then {again_build}");
    let _conn = p.route()?;
    p.ended(2)
}

/// The service in a unit of systemd, as `service install` makes it.
fn unit(p: &mut Package) -> Result<()> {
    if scheduler::get().name() != "systemd" {
        return Ok(());
    }
    println!("  · a unit of systemd is stopped while a worker runs");
    let conn = p.home.conn()?;
    p.home.stop(conn)?;
    watch::remove(&p.home.instance, scheduler::get())?;
    ensure!(p.home.cli(&p.app, &["service", "install"])?.ok);
    let name = scheduler::systemd::service_unit::file_name(&p.home.instance.name);
    let systemctl = |words: &[&str]| said(Command::new("systemctl").arg("--user").args(words));
    ensure!(systemctl(&["import-environment", "ATELIER_FAKE_COPILOT", "ATELIER_FAKE_WORKER"])?.ok);
    ensure!(systemctl(&["start", &name])?.ok);
    let conn = p.route()?;
    let (pid, identity) = p.step(&conn, "Paint the shed blue", 3)?;
    drop(conn);
    ensure!(systemctl(&["stop", &name])?.ok);
    ensure!(!conn::service_answers(&p.home.instance), "the service ended");
    let lives = process::is(pid, &identity);
    println!("    the worker {} the stop of the unit; a stop on purpose is recorded: {}", if lives { "lived through" } else { "ended with" }, canvas_common::stopped::read(&p.home.instance).is_some());
    ensure!(lives, "the worker lives through the stop of the unit");
    ensure!(systemctl(&["start", &name])?.ok);
    let _conn = p.route()?;
    let ended = p.ended(3);
    let _ = systemctl(&["unset-environment", "ATELIER_FAKE_COPILOT", "ATELIER_FAKE_WORKER"]);
    let _ = systemctl(&["stop", &name]);
    ended
}
