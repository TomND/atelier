//! The factories of the canvas in a window: the page the service sent last
//! (`ServiceMsg::Works`), kept whether or not a page shows it.

use std::time::Instant;

use canvas_model::works::{FactoryPage, Msg, WorksPage};

/// What this window knows of the canvas's factories.
#[derive(Clone, Debug, Default)]
pub struct State {
    /// The last page (`None`: none yet, or a service without factories).
    pub page: Option<WorksPage>,
    /// When it arrived.
    pub arrived: Option<Instant>,
    /// The id of this window's canvas (empty: none yet).
    pub canvas: String,
}

impl State {
    /// A message of the service, arrived `now`; one it cannot read, or the
    /// page of another canvas, changes nothing.
    pub fn on_message(&mut self, json: &str, now: Instant) {
        // Answers are for the requests of the factory page, which sends none yet.
        if let Ok(Msg::Page(page)) = serde_json::from_str(json)
            && page.canvas == self.canvas
        {
            self.page = Some(page);
            self.arrived = Some(now);
        }
    }

    /// The service's clock now (Unix ms), as far as this window can tell:
    /// ages on the page are counted from it, never from the client's clock.
    /// 0 without a page.
    pub fn service_now(&self) -> u64 {
        self.service_at(Instant::now())
    }

    fn service_at(&self, now: Instant) -> u64 {
        match (&self.page, self.arrived) {
            (Some(page), Some(arrived)) => page.sent_ms.saturating_add(now.saturating_duration_since(arrived).as_millis() as u64),
            (Some(page), None) => page.sent_ms,
            _ => 0,
        }
    }

    /// A factory by its key.
    pub fn factory(&self, key: &str) -> Option<&FactoryPage> {
        self.page.as_ref()?.factories.iter().find(|f| f.id == key)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use canvas_model::works::PageTarget;

    use super::*;
    use crate::app::App;
    use crate::conn::Conn;
    use crate::dialogs::Action;
    use crate::protocol::{ClientMsg, ServiceMsg};
    use crate::sync::Opened;

    #[test]
    fn the_last_page_stays_and_its_clock_goes_on() {
        let mut state = State::default();
        assert_eq!(state.service_now(), 0);
        let start = Instant::now();
        let page = WorksPage { sent_ms: 1_000, factories: vec![FactoryPage { id: "k".into(), group: "g1".into(), ..Default::default() }], ..Default::default() };
        state.on_message(&serde_json::to_string(&Msg::Page(page.clone())).unwrap(), start);
        assert_eq!(state.service_at(start + Duration::from_millis(250)), 1_250);
        assert_eq!(state.factory("k").map(|f| f.group.as_str()), Some("g1"));
        assert!(state.factory("other").is_none());
        // Answers, newer kinds and garbage leave the page alone.
        for json in [r#"{"kind":"answer","request":"q"}"#, r#"{"kind":"later"}"#, "{"] {
            state.on_message(json, start + Duration::from_secs(9));
        }
        assert_eq!((state.page.as_ref(), state.arrived), (Some(&page), Some(start)));
    }

    #[test]
    fn the_page_of_another_canvas_is_ignored() {
        let (tx, _sent) = crossbeam_channel::unbounded();
        let (_service, service_rx) = crossbeam_channel::bounded(1);
        let (app_tx, _app_rx) = crossbeam_channel::unbounded();
        let doc = crate::doc::Doc { canvas_id: Some("c1".into()), ..Default::default() };
        let mut app = App::new(Conn::detached(tx, service_rx), Arc::new(crate::rpc::Offline), Opened::detached(doc), false, ".".into(), app_tx, None);
        let page = |canvas: &str, sent_ms| ServiceMsg::Works { json: serde_json::to_string(&Msg::Page(WorksPage { canvas: canvas.into(), sent_ms, ..Default::default() })).unwrap() };
        app.on_service(page("c2", 1));
        assert!(app.works.page.is_none());
        app.on_service(page("c1", 2));
        app.on_service(page("c2", 3));
        app.on_service(page("", 4));
        assert_eq!(app.works.page.as_ref().map(|p| p.sent_ms), Some(2));
    }

    #[test]
    fn opening_a_factory_selects_its_group_and_starts_nothing() {
        let (tx, sent) = crossbeam_channel::bounded(256);
        let (service, service_rx) = crossbeam_channel::bounded(1);
        let (app_tx, _app_rx) = crossbeam_channel::unbounded();
        let group: crate::doc::Group = serde_json::from_value(serde_json::json!({ "id": "g1", "name": "Digest", "x": 0, "y": 0, "w": 40, "h": 12 })).unwrap();
        let doc = crate::doc::Doc { groups: vec![group], ..Default::default() };
        let mut app = App::new(Conn::detached(tx, service_rx), Arc::new(crate::rpc::Offline), Opened::detached(doc), false, ".".into(), app_tx, None);
        let page = WorksPage { factories: vec![FactoryPage { id: "k".into(), group: "g1".into(), ..Default::default() }], ..Default::default() };
        app.on_service(ServiceMsg::Works { json: serde_json::to_string(&Msg::Page(page)).unwrap() });
        while sent.try_recv().is_ok() {}
        app.run(Action::OpenWorks { factory: "k".into(), target: PageTarget::Goal { id: "DIG-001".into() } });
        assert_eq!(app.selected_group.as_deref(), Some("g1"));
        assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Launch { .. })));
        // A factory that went away: said, not guessed.
        app.selected_group = None;
        app.run(Action::OpenWorks { factory: "gone".into(), target: PageTarget::None });
        assert!(app.selected_group.is_none() && app.notice.is_some());
        drop(service);
    }
}
