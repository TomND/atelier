//! Only fixed names and numbers leave the page. Even a key can contain a title.

use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::fmt::Write;

use sha2::{Digest, Sha256};

use super::host::View;
use super::input::{Around, Offer, PageInput};

pub fn text(input: &PageInput) -> String {
    render(std::iter::once(input))
}

pub(super) fn of_views(views: &[View]) -> String {
    // These gauges use only the Keeper's last look. No book or file is needed.
    let pages = views.iter().map(|view| PageInput::of_factory(view, &Around {
        book: None, person: &Ok(Default::default()), offer: &Offer::default(), there: &BTreeMap::new(),
        watch: &Default::default(), handled_since_ms: None, now: view.clock.wall_ms,
    }));
    render(pages)
}

fn render(inputs: impl IntoIterator<Item = impl Borrow<PageInput>>) -> String {
    let mut groups = BTreeMap::<&str, String>::new();
    for input in inputs {
        let page: &PageInput = input.borrow();
        let id: String = Sha256::digest(page.key.as_bytes()).iter().take(12).map(|b| format!("{b:02x}")).collect();
        let mut gauge = |name: &'static str, value: u64| {
            let lines = groups.entry(name).or_default();
            let _ = writeln!(lines, "atelier_factory_{name}{{factory=\"{id}\"}} {value}");
        };
        gauge("runs_active", page.runs.len() as u64);
        gauge("runs_failed_last_day", page.failed.len() as u64);
        gauge("items_waiting", page.waits.len() as u64);
        gauge("emergency", u64::from(page.emergency));
        let machine = &page.health.machine;
        for (name, reading) in [("load_percent", &machine.load_percent), ("disk_free_bytes", &machine.disk_free_bytes), ("memory_free_bytes", &machine.memory_free_bytes)] {
            if let Some(reading) = reading {
                gauge(name, reading.value);
            }
        }
    }
    let mut out = String::new();
    for (name, lines) in groups {
        let _ = writeln!(out, "# TYPE atelier_factory_{name} gauge");
        out.push_str(&lines);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use canvas_model::works::{Reading, RunView};

    #[test]
    fn metrics_have_no_titles_and_no_paths() {
        let mut page = PageInput {
            key: "private/key".into(), name: "private title".into(), folder: r"C:\private".into(),
            runs: vec![RunView { title: "private step\n# TYPE bad".into(), ..Default::default() }],
            ..Default::default()
        };
        page.health.machine.load_percent = Some(Reading { value: 35, at_ms: 100 });
        let one = text(&page);
        assert!(!one.contains(['/', '\\']) && !one.contains("private") && !one.contains("# TYPE bad"));
        assert!(one.contains("# TYPE atelier_factory_load_percent gauge\n") && one.contains("} 35\n"));
        assert!(one.lines().any(|line| line.starts_with("atelier_factory_runs_active{") && line.ends_with("} 1")));
        let many = render([page, PageInput::default()]);
        assert_eq!(many.matches("# TYPE atelier_factory_runs_active ").count(), 1);
        assert_eq!(many.matches("atelier_factory_runs_active{").count(), 2);
    }
}
