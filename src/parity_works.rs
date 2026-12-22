//! The parity suite's checks of the Factory space on the sandbox canvas
//! (rows 65, 65c): the sandbox's group has a `factory.yaml` that nobody
//! approved, so the page shows the group's own work and offers the file. No
//! factory runs in the sandbox; a page with one is in the self-test (the
//! demo's) and in the snapshots `works-*`.

use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::json;

use super::{Gui, Row, Sandbox, check};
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
    check(rows, "65", "New: the Factory space (Ctrl+4): a group's calm page and working view, every screen from the sidebar, a factory.yaml that waits for approval; looking starts nothing", "factory_page_calm_and_working", || {
        write_file(sb)?;
        let before = launches(sb);
        gui.canvas_focus()?;
        let result = screens(gui).and_then(|()| gui.wait("the file that waits", 15, |t| t.contains("approve")));
        gui.chord('1', &["ctrl"])?;
        result?;
        std::thread::sleep(Duration::from_millis(500));
        anyhow::ensure!(launches(sb) == before, "the Factory space started something");
        Ok("eight screens, both views, the file offered, nothing launched".into())
    });
}

pub(super) fn late_rows(sb: &Sandbox, rows: &mut Vec<Row>) {
    check(rows, "65c", "New: the Factory space in remote mode: the page through the service (--remote loopback)", "remote_factory_page", || {
        write_file(sb)?;
        let before = launches(sb);
        let mut gui = sb.start(&["--remote", "loopback"], "gui-remote-works.log")?;
        gui.wait("the canvas over TCP", 25, |t| t.contains("Parity group"))?;
        screens(&mut gui)?;
        anyhow::ensure!(launches(sb) == before, "the remote Factory space started something");
        let _ = gui.req(json!({ "cmd": "quit" }));
        let _ = gui.driver.wait_exit(Duration::from_secs(10));
        Ok("over loopback TCP: eight screens and both views, nothing launched".into())
    });
}
