//! The parity suite's checks of the Factory space on the sandbox canvas
//! (rows 66, 66b to 66j): the sandbox's group has a `factory.yaml` that nobody
//! approved, so the page shows the group's own work and offers the file. No
//! factory runs in the sandbox; a page with one is in the self-test (the
//! demo's) and in the snapshots `works-*`. Row 66b gives the window an invented
//! page with an HTML tile, as the service would send it, and rows 66d to 66j
//! one with a queue and all that a person can change.

use std::io::ErrorKind;
use std::net::TcpListener;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::{Gui, Kind, Row, Sandbox, check, check_kind};
use crate::selftest::{SIDEBAR, Ui};

fn launches(sb: &Sandbox) -> usize {
    std::fs::read_to_string(sb.instance.log_path()).unwrap_or_default().matches("launched ").count()
}

fn write_file(sb: &Sandbox) -> Result<()> {
    let dir = sb.group_folder.join(".canvas");
    std::fs::create_dir_all(&dir)?;
    // A program that would be seen in the service's log if anything started it.
    std::fs::write(dir.join("factory.yaml"), "name: Parity factory\nagents:\n  writer: { program: claude, args: [], cwd: . }\n")?;
    Ok(())
}

fn click_side(gui: &Gui, needle: &str) -> Result<()> {
    let (x, y) = gui.driver.find_in(needle, SIDEBAR.0, SIDEBAR.1).with_context(|| format!("{needle:?} in the sidebar\n{}", gui.screen()))?;
    gui.click((x as f64 + 0.5, y as f64 + 0.5), &[])
}

/// Every screen of the group's page, by click; nothing starts.
fn screens(gui: &mut Gui) -> Result<()> {
    gui.chord('4', &["ctrl"])?;
    gui.wait("the Factory space with the group", 15, |t| t.contains("FACTORIES") && t.contains("not a factory yet"))?;
    for (name, text) in [("Goals", "Goals"), ("Loops", "Loops"), ("Rules & skills", "RULES"), ("Outbox", "IN YOUR INBOX"), ("Health", "Health"), ("Needs you", "Nothing needs you."), ("Overview", "WENT WRONG")] {
        click_side(gui, name)?;
        gui.wait(&format!("the screen {name}"), 10, |t| t.contains(text))?;
    }
    gui.chord('v', &[])?;
    gui.wait("the working view", 10, |t| t.contains("[ Working view ]"))?;
    gui.chord('v', &[])?;
    gui.wait("the calm view", 10, |t| t.contains("[ Calm ]"))
}

pub(super) fn rows(sb: &Sandbox, gui: &mut Gui, rows: &mut Vec<Row>) {
    check(rows, "66", "New: the Factory space (Ctrl+4): a group's calm page and working view, every screen from the sidebar, a factory.yaml that waits for approval; looking starts nothing", "factory_page_calm_and_working", || {
        write_file(sb)?;
        let before = launches(sb);
        gui.canvas_focus()?;
        let result = screens(gui).and_then(|()| gui.wait("the file that waits", 15, |t| t.contains("approve")));
        gui.chord('1', &["ctrl"])?;
        result?;
        let base = gui.tree()?;
        gui.chord('=', &["ctrl"])?;
        let bigger = gui.wait_tree("window zoom in", 5, |t| t["text_zoom"].as_f64().is_some_and(|s| s > 1.0))?;
        anyhow::ensure!(bigger["canvas"]["scale"] == base["canvas"]["scale"], "window zoom changed canvas scale");
        gui.chord('-', &["ctrl"])?;
        gui.chord('-', &["ctrl"])?;
        gui.wait_tree("window zoom out", 5, |t| t["text_zoom"].as_f64().is_some_and(|s| s < 1.0))?;
        gui.chord('0', &["ctrl"])?;
        gui.wait_tree("window zoom reset", 5, |t| t["text_zoom"] == 1.0 && t["cell"] == base["cell"])?;
        std::thread::sleep(Duration::from_millis(500));
        anyhow::ensure!(launches(sb) == before, "the Factory space started something");
        Ok("nine screens, both views, the file offered, nothing launched".into())
    });

    let only = Kind::Only("GUI only: the TUI shows the page as text (snapshot works-tiles)");
    check_kind(rows, "66b", "New: an HTML tile of a factory in the GUI's web view: its own styles inside the tile's frame; scripts never run, nothing is fetched; a dialog hides it", "factory_html_tile", only, || {
        let result = html_tile(sb, gui);
        // Back on the canvas whatever failed, without the invented page.
        let _ = gui.canvas_focus();
        let _ = gui.chord('1', &["ctrl"]);
        let _ = gui.req(json!({ "cmd": "works", "page": {} }));
        result
    });

    for (row, feature, test, control) in CONTROLS {
        check(rows, row, feature, test, || {
            let result = control(gui);
            let _ = gui.key("Esc", &[]);
            let _ = gui.canvas_focus();
            let _ = gui.chord('1', &["ctrl"]);
            let _ = gui.req(json!({ "cmd": "works", "page": {} }));
            result
        });
    }
}

type Control = fn(&mut Gui) -> Result<String>;

/// What a person can do with a factory, on an invented page. The sandbox has
/// no factory, so the service refuses each one: that its words come back shows
/// that the order went the whole way, and nothing is changed.
const CONTROLS: [(&str, &str, &str, Control); 7] = [
    ("66d", "New: the queue of a factory: a thousand todos on hold are released with one question, in parts; a filter; one todo is moved", "factory_queue", queue),
    ("66e", "New: disconnect a factory: a stop comes first when agents work; the question says what ends and what stays", "factory_disconnect", disconnect),
    ("66f", "New: the budget mode of an agent program, with its end", "factory_budget_mode", budget),
    ("66g", "New: a shared resource for yourself, and back; who has it and since when", "factory_claim", claim),
    ("66h", "New: live mode ends before its time", "factory_end_live", end_live),
    ("66i", "New: a question and a rule for the factory: each kind says what it does, the answer stands at its question, a new rule says so", "factory_question_and_rule", question_and_rule),
    ("66j", "New: many finished results are accepted with one question, each one as it was seen; a filter says which ones show", "factory_good_for_many", good_for_many),
];

/// The invented page (`works::demo`) in the place of the one that shows.
fn invented(gui: &mut Gui) -> Result<Value> {
    gui.canvas_focus()?;
    gui.chord('4', &["ctrl"])?;
    let shown = gui.wait_tree("the group's page", 15, |t| t["spaces"]["works"]["factory"].as_str().is_some_and(|f| !f.is_empty()))?;
    let mut page = serde_json::to_value(canvas_core::works::demo::of(vec![canvas_core::works::demo::after_a_switch()]))?;
    page["factories"][0]["id"] = shown["spaces"]["works"]["factory"].clone();
    Ok(page)
}

/// Gives the page again until `needle` is on the screen: the service sends
/// its own when something changes. The page scrolls to find it.
fn until(gui: &Gui, page: &Value, needle: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut looks = 0;
    loop {
        let given = gui.req(json!({ "cmd": "works", "page": page }))?;
        anyhow::ensure!(given["ok"] == true, "the page: {given}");
        std::thread::sleep(Duration::from_millis(150));
        if gui.screen().contains(needle) {
            return Ok(());
        }
        anyhow::ensure!(Instant::now() < deadline, "{needle:?} is not on the screen\n{}", gui.screen());
        looks += 1;
        if looks % 3 == 0 && gui.tree()?["modals"].as_u64() == Some(0) {
            gui.key(if looks % 24 == 0 { "Home" } else { "PageDown" }, &[])?;
        }
    }
}

fn click_text(gui: &Gui, needle: &str) -> Result<()> {
    let (x, y) = gui.driver.find(needle).with_context(|| format!("{needle:?}\n{}", gui.screen()))?;
    gui.click((x as f64 + 0.5, y as f64 + 0.5), &[])
}

/// The words of the service: it has no such factory.
fn refused(gui: &Gui) -> Result<()> {
    let says = |t: &Value| t["notice"]["error"] == true && t["notice"]["text"].as_str().is_some_and(|n| n.contains("factory"));
    gui.wait_tree("the answer of the service", 15, says).map(drop)
}

fn queue(gui: &mut Gui) -> Result<String> {
    let page = invented(gui)?;
    until(gui, &page, "Queue")?;
    click_side(gui, "Queue")?;
    until(gui, &page, "Release all 1000")?;
    queue_window(gui, &page)?;
    until(gui, &page, "Release all 1000")?;
    gui.chord('f', &[])?;
    until(gui, &page, "Filter the queue")?;
    gui.key("Esc", &[])?;
    until(gui, &page, "Release all 1000")?;
    click_text(gui, "Release all 1000")?;
    until(gui, &page, "Release 1000 todos?")?;
    until(gui, &page, "2 parts")?;
    gui.key("Tab", &[])?;
    gui.key("Enter", &[])?;
    refused(gui)?;
    Ok("1,000 todos in 2 parts after one question; the filter opens with F; the service answered".into())
}

/// Exercise the browser itself: a service update must preserve a scrolled
/// queue and an open document. The generated rows cannot start a session.
fn queue_window(gui: &Gui, original: &Value) -> Result<()> {
    let mut page = original.clone();
    let ids: Vec<_> = (0..10_000).map(|n| format!("work-{n}")).collect();
    page["factories"][0]["held"] = json!([{"why":"Awaiting review", "ids":ids}]);
    page["factories"][0]["held_total"] = json!(10_000);
    let check = |page: &Value, expression: &str| -> Result<Value> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let given = gui.req(json!({"cmd":"works", "page":page}))?;
            anyhow::ensure!(given["ok"] == true, "queue fixture: {given}");
            std::thread::sleep(Duration::from_millis(150));
            let answer = gui.req(json!({"cmd":"webview", "eval":expression}))?;
            if answer["result"] == "yes" { return gui.req(json!({"cmd":"webview"})); }
            anyhow::ensure!(Instant::now() < deadline, "queue window: {answer}, {expression}");
        }
    };
    let geometry = check(&page, "(()=>{const b=document.querySelector('.viewport[data-mounted]');if(!b||b.querySelector('a')?.getAttribute('aria-setsize')!=='10000')return 'loading';b.scrollTop=b.scrollHeight;return 'yes'})()")?;
    let pitch = gui.req(json!({"cmd":"webview", "eval":"(()=>{const b=document.querySelector('.viewport'),a=b.querySelectorAll('a');return String(a[1].offsetTop-a[0].offsetTop===a[0].offsetHeight && Math.abs(b.scrollHeight-10000*a[0].offsetHeight)<=1)})()"}))?;
    anyhow::ensure!(pitch["result"] == "true", "virtual rows and spacers disagree: {pitch} {geometry}");
    let before = check(&page, "(()=>{const b=document.querySelector('.viewport');return b?.innerText.includes('work-9999')&&b.children.length<100?'yes':JSON.stringify([b?.scrollTop,b?.scrollHeight,b?.clientHeight,b?.children.length,b?.lastElementChild?.previousElementSibling?.textContent,document.visibilityState,typeof b?.refreshWindow])})()")?;
    page["factories"][0]["queue_total"] = json!(123);
    let after = check(&page, "(()=>{const b=document.querySelector('.viewport');return document.body.innerText.includes('123 waiting to start')&&b?.innerText.includes('work-9999')&&b.children.length<100?'yes':'waiting'})()")?;
    anyhow::ensure!(before["loads"] == after["loads"], "updating the queue reloaded the document");
    let metrics = gui.req(json!({"cmd":"webview", "eval":"JSON.stringify({ms:document.querySelector('main').dataset.patchMs,nodes:document.getElementsByTagName('*').length})"}))?;
    println!("Factory 10000-item queue DOM patch (excludes paint): {}", metrics["result"]);
    Ok(())
}

fn health(gui: &mut Gui, needle: &str) -> Result<Value> {
    let page = invented(gui)?;
    until(gui, &page, "Health")?;
    click_side(gui, "Health")?;
    until(gui, &page, needle)?;
    Ok(page)
}

fn disconnect(gui: &mut Gui) -> Result<String> {
    let mut page = health(gui, "[Disconnect this factory]")?;
    click_text(gui, "[Disconnect this factory]")?;
    until(gui, &page, "Stop the factory first?")?;
    gui.key("Esc", &[])?;
    page["factories"][0]["runs"] = json!([]);
    page["factories"][0]["runs_total"] = json!(0);
    until(gui, &page, "[Disconnect this factory]")?;
    click_text(gui, "[Disconnect this factory]")?;
    for words in ["What ends:", "What stays:", "To connect it again:"] {
        until(gui, &page, words)?;
    }
    gui.key("Tab", &[])?;
    gui.key("Enter", &[])?;
    refused(gui)?;
    Ok("the stop first, then the question; the service answered".into())
}

fn budget(gui: &mut Gui) -> Result<String> {
    let page = health(gui, "[Change the budget of claude]")?;
    click_text(gui, "[Change the budget of claude]")?;
    until(gui, &page, "Normal: an even use")?;
    gui.key("Right", &[])?;
    until(gui, &page, "Slow: less than normal")?;
    gui.key("Tab", &[])?;
    gui.key("Right", &[])?;
    until(gui, &page, "for 30 minutes")?;
    gui.key("Enter", &[])?;
    refused(gui)?;
    Ok("Slow, for 30 minutes, with the arrows; the service answered".into())
}

fn claim(gui: &mut Gui) -> Result<String> {
    let page = health(gui, "[Take it for yourself]")?;
    anyhow::ensure!(gui.screen().contains("you have it for 12m"), "since when\n{}", gui.screen());
    click_text(gui, "[Take it for yourself]")?;
    until(gui, &page, "for 1 hour")?;
    gui.key("Enter", &[])?;
    refused(gui)?;
    until(gui, &page, "[Give it back]")?;
    Ok("one resource has you and since when, the other one is taken for 1 hour; the service answered".into())
}

fn end_live(gui: &mut Gui) -> Result<String> {
    health(gui, "[I am away: end this now]")?;
    click_text(gui, "[I am away: end this now]")?;
    refused(gui)?;
    Ok("one press in Health; the service answered".into())
}

fn question_and_rule(gui: &mut Gui) -> Result<String> {
    let page = invented(gui)?;
    until(gui, &page, "ANSWERS TO YOUR QUESTIONS")?;
    until(gui, &page, "Answer: It writes the whole file.")?;
    click_side(gui, "Rules & skills")?;
    until(gui, &page, "new, 10m ago")?;
    gui.chord('/', &[])?;
    // Tab goes over the kinds, whichever one was the last.
    for words in ["An agent answers it. Nothing is changed", "It goes into the rules that all agents follow"] {
        let mut turns = 0;
        while !gui.screen().contains(words) {
            anyhow::ensure!(turns < 8, "{words:?}\n{}", gui.screen());
            gui.key("Tab", &[])?;
            std::thread::sleep(Duration::from_millis(200));
            turns += 1;
        }
    }
    gui.key("Esc", &[])?;
    Ok("the answer at its question, the new rule marked, both kinds with their meaning".into())
}

fn good_for_many(gui: &mut Gui) -> Result<String> {
    let mut page = invented(gui)?;
    let ready: Vec<Value> = (1..=12).map(|n| json!({ "id": format!("PARITY-{n}"), "rev": 1, "title": format!("Finished step {n}") })).collect();
    page["factories"][0]["ready"] = json!(ready);
    page["factories"][0]["ready_total"] = json!(ready.len());
    page["factories"][0]["needs"] = json!([]);
    page["factories"][0]["needs_total"] = json!(0);
    until(gui, &page, "Needs you")?;
    click_side(gui, "Needs you")?;
    until(gui, &page, "[All of these 12 are good]")?;
    gui.chord('f', &[])?;
    until(gui, &page, "Filter the finished work")?;
    gui.key("Esc", &[])?;
    until(gui, &page, "[All of these 12 are good]")?;
    click_text(gui, "[All of these 12 are good]")?;
    until(gui, &page, "Are these 12 results good?")?;
    until(gui, &page, "and 7 more")?;
    gui.key("Tab", &[])?;
    gui.key("Enter", &[])?;
    // The sandbox's book has none of them: the service says so, and changes nothing.
    until(gui, &page, "Nothing was changed.")?;
    gui.key("Esc", &[])?;
    // What no user sees, says the worker, is a closed line with its own button.
    let quiet: Vec<Value> = (1..=3).map(|n| json!({ "id": format!("PARITY-Q{n}"), "rev": 1, "title": format!("Tidy part {n}") })).collect();
    page["factories"][0]["quiet"] = json!(quiet);
    page["factories"][0]["quiet_total"] = json!(quiet.len());
    until(gui, &page, "[All of these 3 are good]")?;
    anyhow::ensure!(!gui.screen().contains("Tidy part 1"), "the group is closed first\n{}", gui.screen());
    click_text(gui, "Nothing visible")?;
    until(gui, &page, "Tidy part 1")?;
    click_text(gui, "[All of these 3 are good]")?;
    until(gui, &page, "Are these 3 results good?")?;
    gui.key("Esc", &[])?;
    Ok("12 results after one question; the filter opens with F; the service looked at each one and said why not; the closed line of what no user sees".into())
}

/// The web view's state once `ok`. The service sends its own page when
/// something changes, so the invented one is given again until then.
fn web_state(gui: &Gui, page: &Value, what: &str, ok: impl Fn(&Value) -> bool) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let given = gui.req(json!({ "cmd": "works", "page": page }))?;
        anyhow::ensure!(given["ok"] == true, "the page: {given}");
        std::thread::sleep(Duration::from_millis(150));
        let state = gui.req(json!({ "cmd": "webview" }))?;
        if ok(&state) {
            return Ok(state);
        }
        anyhow::ensure!(Instant::now() < deadline, "timed out waiting for {what}: {state}\n{}", gui.screen());
    }
}

fn html_tile(sb: &Sandbox, gui: &mut Gui) -> Result<String> {
    // Anything the tile tried to fetch would reach this listener.
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let file = sb.root.join("parity-tile.html");
    std::fs::write(
        &file,
        format!(
            r#"<html><head><title>Parity tile</title><style>h1{{color:#ff00ff}}</style></head><body><h1 id="t">Parity tile</h1>
<script>document.title='SCRIPT-RAN';fetch('http://127.0.0.1:{port}/fetch')</script><img src="http://127.0.0.1:{port}/img.png" onerror="document.title='ONERROR-RAN'"></body></html>"#
        ),
    )?;
    gui.canvas_focus()?;
    gui.chord('4', &["ctrl"])?;
    gui.wait("the Factory space", 15, |t| t.contains("FACTORIES"))?;
    // The one that shows stays the one that shows: the page takes its key.
    let shown = gui.wait_tree("the group's page", 15, |t| t["spaces"]["works"]["factory"].as_str().is_some_and(|f| !f.is_empty()))?;
    let tile = json!({ "id": "page", "title": "Parity tile", "kind": "html", "source": "page.html", "path": file, "rev": "1", "body": { "is": "page" } });
    let factory = json!({ "id": shown["spaces"]["works"]["factory"], "group": "g-parity", "name": "Paint app", "source": "group", "tiles": [tile] });
    let page = json!({ "sent_ms": 60_000, "factories": [factory] });
    web_state(gui, &page, "the page", |_| true)?;
    if shown["spaces"]["works"]["working"] != true {
        gui.chord('v', &[])?;
    }
    gui.wait_tree("the working view", 10, |t| t["spaces"]["works"]["working"] == true)?;
    for _ in 0..30 {
        if gui.tree()?["spaces"]["works"]["selected"] == "tile:page" {
            break;
        }
        web_state(gui, &page, "the page", |_| true)?;
        gui.key("Down", &[])?;
    }
    gui.wait_tree("the tile selected", 5, |t| t["spaces"]["works"]["selected"] == "tile:page")?;
    // All of the tile is on screen (it is the last thing on the page).
    gui.key("End", &[])?;
    let is_tile = |s: &Value| s["report"].as_str().is_some_and(|r| r.starts_with("works/") && r.ends_with("/page/1"));
    web_state(gui, &page, "the tile in the web view", |s| is_tile(s) && s["visible"] == true && s["loads"].as_u64().unwrap_or(0) >= 1)?;
    let tree = gui.tree()?;
    let side = |r: &Value, i: usize| r[i].as_f64().unwrap_or(-1.0);
    let (pane, main) = (&tree["html"]["rect"], &tree["spaces"]["main"]);
    anyhow::ensure!(side(pane, 0) > side(main, 0) && side(pane, 1) > side(main, 1) && side(pane, 0) + side(pane, 2) < side(main, 0) + side(main, 2) && side(pane, 1) + side(pane, 3) < side(main, 1) + side(main, 3), "the view {pane} is inside the page {main}");
    let seen = gui.req(json!({ "cmd": "webview", "eval": "JSON.stringify({title: document.title, scripts: document.scripts.length, h1: document.getElementById('t').textContent, color: getComputedStyle(document.getElementById('t')).color})" }))?;
    let seen: Value = serde_json::from_str(seen["result"].as_str().unwrap_or("{}"))?;
    anyhow::ensure!(seen["h1"] == "Parity tile" && seen["color"] == "rgb(255, 0, 255)", "the tile's page: {seen}");
    anyhow::ensure!(seen["scripts"] == 0 && seen["title"] != "SCRIPT-RAN" && seen["title"] != "ONERROR-RAN", "a script ran: {seen}");
    gui.chord('?', &[])?;
    gui.wait_tree("a dialog", 10, |t| t["modals"].as_u64().unwrap_or(0) > 0)?;
    web_state(gui, &page, "the view hidden under a dialog", |s| s["visible"] == false)?;
    gui.key("Esc", &[])?;
    web_state(gui, &page, "the view back", |s| is_tile(s) && s["visible"] == true)?;
    gui.chord('v', &[])?;
    web_state(gui, &page, "the calm dashboard replaces the tile", |s| s["visible"] == true && s["report"].as_str().is_some_and(|id| id.starts_with("dashboard/")) && s["views"][0]["loading"] == false)?;
    let calm = gui.req(json!({"cmd":"webview", "eval":"String(!!document.querySelector('main.brief') && document.body.innerText.includes('WENT WRONG') && !document.body.innerText.includes('Parity tile') && !document.scripts.length)"}))?;
    anyhow::ensure!(calm["result"] == "true", "the brief must not expose the working tile: {calm}");
    let mut terminal = page.clone();
    terminal["factories"][0]["chat"] = json!({"agent":"writer", "program":"claude", "terminal":true, "session":"00000000-0000-4000-8000-000000000123"});
    until(gui, &terminal, "Threads")?;
    web_state(gui, &terminal, "the factory thread links", |s| s["visible"] == true && s["views"][0]["loading"] == false)?;
    let links = gui.req(json!({"cmd":"webview", "eval":"String(['Talk about this','Threads','+ New thread'].every(t => [...document.querySelectorAll('main a')].some(a => a.innerText.includes(t))) && !document.querySelector('main.chat'))"}))?;
    anyhow::ensure!(links["result"] == "true", "Factory terminal entry points: {links}");
    let mut chat = page.clone();
    chat["factories"][0]["source"] = json!("engine");
    chat["factories"][0]["feedback_enabled"] = json!(true);
    until(gui, &chat, "Working overview")?;
    let before = launches(sb);
    gui.chord('i', &[])?;
    gui.wait("feedback composer", 10, |t| t.contains("Send feedback") && t.contains("Reaction"))?;
    gui.key("Esc", &[])?;
    anyhow::ensure!(launches(sb) == before, "opening feedback started a session");
    chat["factories"][0]["chat"] = json!({"agent":"writer", "state":"▶ Answering", "turns":[{"id":"chat:1","text":"What is ready?"}],"partial":"The draft is ready\n\n|Item|State|\n|---|---|\n|Draft|Ready|"});
    until(gui, &chat, "Factory chat")?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let dom = gui.req(json!({"cmd":"webview", "eval":"String(['Working overview','Your asks','Priorities','Now','Outputs','Waiting for your review','Recent results','Talk to lead'].every(t=>document.querySelector('.factory-overview')?.textContent.includes(t)) && !document.scripts.length)"}))?;
        if dom["result"] == "true" { break; }
        anyhow::ensure!(Instant::now() < deadline, "the Overview has not mounted: {dom}");
        web_state(gui, &chat, "the Overview", |s| s["visible"] == true)?;
    }
    gui.chord('c', &[])?;
    until(gui, &chat, "The draft is ready")?;
    web_state(gui, &chat, "the chat pane", |s| s["visible"] == true && s["views"][0]["loading"] == false)?;
    let answer = gui.req(json!({"cmd":"webview", "eval":"String(document.querySelector('main.chat')?.innerText.includes('The draft is ready'))"}))?;
    anyhow::ensure!(answer["result"] == "true", "the live reply: {answer}");
    let table = gui.req(json!({"cmd":"webview", "eval":"String(document.querySelector('main.chat table td')?.textContent === 'Draft' && document.body.innerText.includes('Stop') && !document.scripts.length)"}))?;
    anyhow::ensure!(table["result"] == "true", "the lead table and Stop: {table}");
    gui.key("Esc", &[])?;
    gui.key("Esc", &[])?;
    match listener.accept() {
        Err(e) if e.kind() == ErrorKind::WouldBlock => {}
        Ok((_, from)) => anyhow::bail!("the tile reached the network ({from})"),
        Err(e) => anyhow::bail!("listener: {e}"),
    }
    Ok("its own style inside the frame, 0 scripts, 0 connections, hidden by a dialog and on the calm view".into())
}

pub(super) fn late_rows(sb: &Sandbox, rows: &mut Vec<Row>) {
    check(rows, "66c", "New: the Factory space in remote mode: the page through the service (--remote loopback)", "remote_factory_page", || {
        write_file(sb)?;
        let before = launches(sb);
        let mut gui = sb.start(&["--remote", "loopback"], "gui-remote-works.log")?;
        gui.wait("the canvas over TCP", 25, |t| t.contains("Parity group"))?;
        screens(&mut gui)?;
        anyhow::ensure!(launches(sb) == before, "the remote Factory space started something");
        let _ = gui.req(json!({ "cmd": "quit" }));
        let _ = gui.driver.wait_exit(Duration::from_secs(10));
        Ok("over loopback TCP: nine screens and both views, nothing launched".into())
    });
}
