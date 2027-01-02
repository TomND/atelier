//! In-place updates for the app's own document only.

use std::sync::Arc;
use std::time::{Duration, Instant};
use canvas_core::view::{HtmlOrigin, HtmlPane, HtmlSource};
use crossbeam_channel::Receiver;
use serde_json::{Value, json};
use crate::os::webview::ReportWeb;

fn splice<'a, T: PartialEq>(old: &[T], new: &'a [T]) -> (usize, usize, &'a [T]) {
    let start = old.iter().zip(new).take_while(|(a,b)| a == b).count();
    let tail = old[start..].iter().rev().zip(new[start..].iter().rev()).take_while(|(a,b)| a == b).count();
    (start, old.len() - start - tail, &new[start..new.len() - tail])
}

#[derive(Clone)]
struct Document {
    token: String,
    source: Arc<String>,
}

impl Document {
    fn mount(&self) -> String {
        let script = self.patch(json!({"base":self.token,"next":self.token,"at":0,"remove":0,"insert":[]}));
        let ui = include_str!("factory_ui.js");
        let css = json!(include_str!("factory_ui.css"));
        format!("({ui})(document.querySelector('body > main'), {css});{script}")
    }

    fn patch(&self, data: Value) -> String {
        if self.source.contains("id='reading'") {
            let patch = include_str!("dashboard.js");
            let css = json!(include_str!("factory_detail.css"));
            let mount = include_str!("factory_detail.js");
            return format!("(() => {{ const result = ({patch})({data}); if (result === 'applied') ({mount})(document.querySelector('body > main'), {css}); return result; }})()");
        }
        let mount = if self.source.contains("ask-lead") {
            format!("({})(document.querySelector('body > main'), {});", include_str!("factory_lead.js"), json!(include_str!("factory_lead.css")))
        } else { String::new() };
        format!("{mount}({})({data}, {})", include_str!("dashboard.js"), include_str!("factory_overview.js"))
    }

    fn parts(&self) -> Vec<String> {
        let marker = format!("href='https://factory.canvas.invalid/{}/", self.token);
        let frame = format!("data-frame='{}'", self.token);
        self.source.trim_end_matches("</main></body></html>").split("<!--part-->")
            .map(|s| s.replace(&marker, "href='https://factory.canvas.invalid/@/").replace(&frame, "data-frame='@'"))
            .collect()
    }

    fn update(&self, next: &Self) -> Option<String> {
        let (old, new) = (self.parts(), next.parts());
        // A different screen, theme or factory heading gets a new document.
        if old.first() != new.first() { return None; }
        let (at, remove, insert) = splice(&old[1..], &new[1..]);
        let data = json!({"base":self.token,"next":next.token,"at":at,"remove":remove,"insert":insert});
        Some(next.patch(data))
    }
}

struct Pending {
    next: Document,
    reply: Receiver<Value>,
    since: Instant,
}

/// At most one outstanding patch. While it is in flight the core retains
/// only the latest desired state. A negative acknowledgement resnapshots.
#[derive(Default)]
pub struct Surface {
    loaded: String,
    shown: Option<Document>,
    pending: Option<Pending>,
    mount: Option<Instant>,
    refresh: Option<Instant>,
    refreshing: Option<Receiver<Value>>,
}

impl Surface {
    pub fn poll(&mut self, web: &mut ReportWeb) -> bool {
        if self.mount.is_some() { return true; }
        // Some script-disabled hosts suppress DOM listeners. Refresh the
        // visible window there too, without redrawing the grid or navigating.
        if self.pending.is_none() && self.refresh.is_some_and(|at| at.elapsed() >= Duration::from_millis(100))
            && self.refreshing.as_ref().is_none_or(|rx| !matches!(rx.try_recv(), Err(crossbeam_channel::TryRecvError::Empty)))
            && let Some(shown) = &self.shown
        {
            let (send, reply) = crossbeam_channel::bounded(1);
            let script = format!("document.querySelector('main[data-frame=\"{}\"] :is(.viewport,#reading,.factory-overview)')?.refreshWindow?.()", shown.token);
            web.eval(&script, send);
            self.refreshing = Some(reply);
            self.refresh = Some(Instant::now());
        }
        let Some(pending) = &self.pending else { return false };
        let result = match pending.reply.try_recv() {
            Ok(result) => result["result"] == "applied",
            Err(crossbeam_channel::TryRecvError::Empty) if pending.since.elapsed() < Duration::from_secs(2) => return false,
            _ => false,
        };
        self.shown = self.pending.take().filter(|_| result).map(|p| p.next);
        self.refresh = self.shown.as_ref().filter(|d| d.source.contains("<section data-window=") || d.source.contains("id='reading'") || d.source.contains("<template data-overview>")).map(|_| Instant::now());
        true
    }

    pub fn sync(&mut self, web: &mut ReportWeb, pane: Option<&HtmlPane>) -> Option<HtmlPane> {
        let Some(pane) = pane.filter(|p| p.origin == HtmlOrigin::Dashboard) else {
            *self = Self::default();
            return None;
        };
        let HtmlSource::Document(source) = &pane.source else { return None };
        let next = Document { token: pane.id.strip_prefix("dashboard/")?.to_owned(), source: source.clone() };
        if let Some(shown) = &self.shown {
            if let Some(start) = self.mount {
                let state = web.json();
                if state["report"] == self.loaded && state["visible"] == true && state["view"] == "plain" && state["views"][0]["loading"] == false {
                    self.mount = None;
                    let (send, reply) = crossbeam_channel::bounded(1);
                    let script = shown.mount();
                    web.eval(&script, send);
                    self.pending = Some(Pending { next: shown.clone(), reply, since: Instant::now() });
                } else if start.elapsed() > Duration::from_secs(10) {
                    self.mount = None;
                }
                return Some(HtmlPane { id: self.loaded.clone(), ..pane.clone() });
            }
            if self.pending.is_some() || shown.token == next.token {
                return Some(HtmlPane { id: self.loaded.clone(), ..pane.clone() });
            }
            let state = web.json();
            if state["report"] == self.loaded && state["visible"] == true && state["view"] == "plain" && state["views"][0]["loading"] == false
                && let Some(script) = shown.update(&next)
            {
                let (send, reply) = crossbeam_channel::bounded(1);
                web.eval(&script, send);
                self.pending = Some(Pending { next, reply, since: Instant::now() });
                return Some(HtmlPane { id: self.loaded.clone(), ..pane.clone() });
            }
        }
        self.loaded.clone_from(&pane.id);
        self.mount = Some(Instant::now());
        self.shown = Some(next);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_row_sends_only_the_new_fragment_and_reconstructs_the_view() {
        let before = ["heading", "waiting", "unchanged", "foot"];
        for after in [vec!["heading", "running", "unchanged", "foot"], vec!["heading", "unchanged", "foot"], vec!["heading", "waiting", "new", "unchanged", "foot"]] {
            let (at, remove, insert) = splice(&before, &after);
            assert!(!insert.contains(&"unchanged"));
            let mut copy = before.to_vec();
            copy.splice(at..at + remove, insert.iter().copied());
            assert_eq!(copy, after);
        }
    }
}
