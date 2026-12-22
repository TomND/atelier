//! `bench --client gui --perf-canvas examples`: the three example factories in
//! the bench's own service, connected and with a request done, before the
//! window opens. The worker is the stand-in (`fake_part`): no agent runs.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use canvas_agents::works_examples;
use canvas_model::works::{Msg, PageSource, WorksPage, key};
use serde_json::{Value, json};

use crate::client::conn::{self, ClientSession, Conn, ConnOptions, ConnTarget};
use crate::client::doc::Doc;
use crate::paths::Instance;
use crate::protocol::{CAP_WORKS, ClientMsg, ServiceMsg};

/// What the page says of each factory, in few lines.
fn short(page: &WorksPage) -> String {
    let open = page.unconnected.iter().map(|one| format!("not connected: {} {:?} {:?}", one.group, one.fingerprint, one.findings));
    let factories = page.factories.iter().filter(|one| one.source == PageSource::Engine).map(|one| {
        let waits: Vec<_> = one.waits.iter().map(|wait| (&wait.title, &wait.why)).collect();
        format!("{}: {:?} {:?}, ready {}, runs {}, needs {}, waits {waits:?}, wrong {:?}, gaps {:?}", one.name, one.state, one.summary, one.ready.len(), one.runs.len(), one.needs.len(), one.wrong, one.gaps)
    });
    open.chain(factories).collect::<Vec<_>>().join("\n")
}

/// Reads messages until `done` finds what it looks for.
fn until<T>(conn: &Conn, page: &mut WorksPage, what: &str, done: impl Fn(&WorksPage, Option<&Msg>) -> Option<T>) -> Result<T> {
    // The Planner looks at a request again 2 minutes after its last plan
    // (`min_gap`), and only then the result is ready.
    let end = Instant::now() + Duration::from_secs(240);
    let mut message = None;
    loop {
        if let Some(found) = done(page, message.as_ref()) {
            return Ok(found);
        }
        ensure!(Instant::now() < end, "timed out: {what}\n{}", short(page));
        message = match conn.rx.recv_timeout(Duration::from_millis(100)) {
            Ok(ServiceMsg::Works { json }) => Some(serde_json::from_str::<Msg>(&json)?),
            _ => None,
        };
        if let Some(Msg::Page(new)) = &message {
            *page = new.clone();
        }
    }
}

/// One operation of the Factory page, and its answer.
fn op(conn: &Conn, page: &mut WorksPage, op: Value) -> Result<()> {
    let id = uuid::Uuid::new_v4().to_string();
    conn.tx.send(ClientMsg::Bus { json: json!({ "action": "works", "request": id, "op": op }).to_string() })?;
    let (ok, text) = until(conn, page, "an answer", |_, message| match message {
        Some(Msg::Answer { request, ok, message }) if *request == id => Some((*ok, message.clone())),
        _ => None,
    })?;
    ensure!(ok, "{op}: {text}");
    Ok(())
}

/// Copies an example into the folder of each group that has one, as named by
/// the folder, and connects it. The service runs afterwards.
pub fn connect(instance: &Instance, root: &Path, doc: &Doc) -> Result<()> {
    let canvas = doc.canvas_id.clone().context("a canvas with an id")?;
    let (log, bin) = (root.join("log"), root.join("bin"));
    std::fs::create_dir_all(&log)?;
    std::fs::create_dir_all(&bin)?;
    let exe = std::env::current_exe()?;
    let claude = bin.join(canvas_sys::host::exe_name("claude"));
    std::fs::copy(&exe, &claude)?;
    let mut groups = Vec::new();
    for group in &doc.groups {
        if let Some(folder) = &group.folder {
            let name = Path::new(folder).file_name().and_then(|n| n.to_str()).context("a folder")?.to_owned();
            works_examples::copy(Path::new(folder), &name).map_err(anyhow::Error::msg)?;
            groups.push((group.id.clone(), name));
        }
    }
    let (claude, play) = (claude.to_string_lossy().into_owned(), json!({ "play": log }).to_string());
    conn::spawn_service_exe(&exe, instance, &[("ATELIER_CLAUDE", &claude), (crate::fake_copilot::ENV, "1"), ("ATELIER_SELFTEST", "1"), (crate::fake_worker::ENV, &play)])?;
    let options = ConnOptions { caps: CAP_WORKS, name: "bench".into(), ..Default::default() };
    let end = Instant::now() + Duration::from_secs(30);
    let conn = loop {
        match conn::open(&ConnTarget::Local(instance.clone()), &options, &ClientSession::new()) {
            Ok(conn) => break conn,
            Err(error) => ensure!(Instant::now() < end, "no service: {error:#}"),
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let routes: Vec<Value> = doc.groups.iter().map(|g| json!({ "id": g.id, "name": g.name, "folder": g.folder })).collect();
    conn.tx.send(ClientMsg::Routing { json: json!({ "canvas": canvas, "groups": routes, "members": {}, "names": {}, "no_messages": [], "passive": [] }).to_string() })?;
    let mut page = WorksPage::default();
    for (group, _) in &groups {
        let print = until(&conn, &mut page, "the file of an example", |page, _| page.unconnected.iter().find(|one| one.group == *group && !one.fingerprint.is_empty()).map(|one| one.fingerprint.clone()))?;
        op(&conn, &mut page, json!({ "op": "connect", "group": group, "fingerprint": print }))?;
    }
    until(&conn, &mut page, "three factories", |page, _| (page.factories.iter().filter(|one| one.source == PageSource::Engine).count() == groups.len()).then_some(()))?;
    let (bot, _) = groups.iter().find(|(_, name)| name == "todo-bot").context("the todo bot")?;
    // One request: the next plan comes minutes after the first one.
    op(&conn, &mut page, json!({ "op": "tell", "factory": key(&canvas, bot), "kind": "task", "text": "Sort the tools" }))?;
    // Its result waits on the page; nothing runs when the window is measured.
    until(&conn, &mut page, "the results", |page, _| (page.factories.iter().any(|one| one.group == *bot && !one.ready.is_empty()) && page.factories.iter().all(|one| one.runs.is_empty())).then_some(()))
}
