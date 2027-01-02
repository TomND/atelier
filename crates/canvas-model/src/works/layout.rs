//! Versioned Factory presentation. No paths are opened by clients.
use std::collections::BTreeMap;
use super::FactoryPage;

pub const SECTIONS: [&str; 10] = ["stages", "loops", "needs", "runs", "waits", "requests", "outbox", "goals", "resources", "tiles"];

#[test]
fn composition_cannot_replace_safety_or_invent_a_component() {
    let base = Layout::default();
    let good = r#"{"version":1,"pages":{"overview":["round","runs"],"loops":["queue"]},"labels":{"round":"Try this"},"limits":{"runs":2},"views":[{"id":"edition","title":"Edition","sections":["round","requests"]}]}"#;
    let layout = base.compose(good).unwrap();
    assert_eq!(layout.pages["overview"], ["round", "runs"]);
    assert_eq!(layout.order("edition"), ["needs", "round", "requests"]);
    assert_eq!(layout.limit("runs"), 2);
    for bad in [good.replace("\"round\",\"runs\"", "\"round\",\"round\""), good.replace("Try this", ""), good.replace("\"round\":", "\"needs\":"), good.replace("\"loops\":", "\"permissions\":"), good.replace("\"queue\"", "\"script\""), good.replace("\"runs\":2", "\"runs\":0"), good.replace("version", "future")] {
        assert!(base.compose(&bad).is_err(), "{bad}");
    }
    assert_eq!(base, Layout::default());
}

data! {
    pub struct Layout {
        pub version: u32,
        pub working: Vec<String>,
        pub pages: BTreeMap<String, Vec<String>>,
        pub limits: BTreeMap<String, u32>,
        pub labels: BTreeMap<String, String>,
        pub panels: Vec<Panel>,
        pub views: Vec<ViewSpec>,
        pub theme: String,
        pub accent: String,
        pub error: String,
    }
    pub struct Panel {
        pub id: String,
        pub title: String,
        pub template: String,
        pub content: String,
        pub error: String,
    }
    pub struct ViewSpec {
        pub id: String,
        pub title: String,
        pub sections: Vec<String>,
    }
}

/// Presentation-only overlay. It cannot supply paths, markup or a control.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Composition {
    version: u32,
    #[serde(default)] pages: BTreeMap<String, Vec<String>>,
    #[serde(default)] labels: BTreeMap<String, String>,
    #[serde(default)] limits: BTreeMap<String, u32>,
    #[serde(default)] views: Vec<Named>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Named { id: String, title: String, sections: Vec<String> }

pub const SURFACES: &[&str] = &["overview", "working", "round", "goals", "queue", "loops", "needs", "rules", "outbox", "health", "activity", "request", "step", "run", "report", "feedback", "need"];

impl Layout {
    pub fn limit(&self, key: &str) -> usize { self.limits.get(key).copied().unwrap_or(3).clamp(1, 8) as usize }

    pub fn compose(&self, text: &str) -> Result<Self, String> {
        if text.len() > 8192 { return Err("Views must fit in 8 KiB.".into()); }
        let spec: Composition = serde_json::from_str(text).map_err(|e| format!("Invalid views: {e}"))?;
        if spec.version != 1 || spec.views.len() > 8 { return Err("Expected version 1 and at most eight views.".into()); }
        let valid = |key: &str| SECTIONS.contains(&key) || matches!(key,"round"|"ready"|"queue"|"priorities"|"outputs")
            || self.panels.iter().any(|p| p.id == key) || key.strip_prefix("tile:").is_some_and(identifier);
        let check = |keys: &[String]| {
            if keys.len() > 16 { return Err("At most sixteen sections per view.".to_owned()); }
            for (i, key) in keys.iter().enumerate() {
                if !valid(key) || keys[..i].contains(key) { return Err(format!("Unknown or repeated section: {key}")); }
            }
            Ok(())
        };
        let mut next = self.clone();
        next.version = 1;
        for (screen, keys) in spec.pages {
            if !SURFACES.contains(&screen.as_str()) { return Err(format!("Unknown page: {screen}")); }
            check(&keys)?;
            if screen == "working" { next.working.clone_from(&keys); }
            next.pages.insert(screen, keys);
        }
        for (key, title) in spec.labels {
            if !valid(&key) || key == "needs" || !label(&title) { return Err(format!("Unknown or protected label: {key}")); }
            next.labels.insert(key, title);
        }
        for (key, limit) in spec.limits {
            if !valid(&key) || key == "needs" || !(1..=8).contains(&limit) { return Err(format!("Invalid section limit: {key}")); }
            next.limits.insert(key, limit);
        }
        let mut ids = std::collections::BTreeSet::new();
        for v in spec.views {
            if !identifier(&v.id) || !ids.insert(v.id.clone()) || !label(&v.title) { return Err("Invalid or duplicate view name.".into()); }
            check(&v.sections)?;
            next.views.retain(|old| old.id != v.id);
            next.views.push(ViewSpec { id:v.id, title:v.title, sections:v.sections });
        }
        if next.views.len() > 8 { return Err("At most eight views including the factory file.".into()); }
        Ok(next)
    }
}

fn identifier(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn label(value: &str) -> bool {
    !value.trim().is_empty() && value == crate::reports::clean_line(value, 40)
}

impl Layout {
    pub fn order(&self, view: &str) -> Vec<&str> {
        if self.version != 1 { return SECTIONS.to_vec(); }
        let custom = self.views.iter().find(|v| v.id == view);
        let keys = custom.map_or(&self.working, |v| &v.sections);
        let mut result = Vec::new();
        for key in keys {
            if !result.contains(&key.as_str()) { result.push(key.as_str()); }
        }
        if custom.is_some() || self.pages.contains_key("working") {
            result.retain(|key| *key != "needs");
            result.insert(0,"needs");
        } else if !result.contains(&"needs") && !keys.is_empty() { result.insert(0, "needs"); }
        if custom.is_none() && !self.pages.contains_key("working") {
            for key in SECTIONS.into_iter().chain(self.panels.iter().map(|p| p.id.as_str())) {
                if !result.contains(&key) { result.push(key); }
            }
        }
        result
    }
}

/// Only a light foreground over the dark surfaces. No arbitrary CSS.
pub fn accent(css: &str) -> Result<&str, String> {
    let value = css.trim().strip_prefix(":root").and_then(|s| s.trim().strip_prefix('{')).and_then(|s| s.trim().strip_suffix('}'))
        .and_then(|s| s.trim().strip_prefix("--accent:")).unwrap_or_default().trim().trim_end_matches(';').trim();
    if let Some(hex) = value.strip_prefix('#').filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit())) {
        let linear = |i| {
            let n = f64::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap()) / 255.0;
            if n <= 0.04045 { n / 12.92 } else { ((n + 0.055) / 1.055).powf(2.4) }
        };
        // Luminance of the lightest standard panel (#21262d) is below .020.
        if 0.2126 * linear(0) + 0.7152 * linear(2) + 0.0722 * linear(4) >= 4.5 * 0.070 - 0.05 { return Ok(value); }
    }
    Err("Use :root { --accent: #92baff; } with a high-contrast colour.".into())
}

/// Parse literal markup before binding values. No attributes, scripts, links,
/// arbitrary properties, or second expansion of data supplied by a factory.
pub fn panel_body(source: &str, page: &FactoryPage, html: bool) -> Result<String, String> {
    let mut out = String::new();
    let mut stack = Vec::new();
    let mut rest = source;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('<') {
            let (tag, tail) = after.split_once('>').ok_or("unfinished tag")?;
            rest = tail;
            if let Some(end) = tag.strip_prefix('/') {
                if stack.pop() != Some(end) { return Err("unmatched tag".into()); }
            } else if matches!(tag, "p" | "strong" | "em" | "small" | "code" | "ul" | "li") && stack.len() < 8 {
                stack.push(tag);
            } else if tag != "br" { return Err("unsupported panel tag".into()); }
            if html { out.push('<'); out.push_str(tag); out.push('>'); }
            else if matches!(tag, "br" | "/p" | "/li") { out.push('\n'); }
        } else {
            let value = if let Some(after) = rest.strip_prefix("{{") {
                let (binding, tail) = after.split_once("}}").ok_or("unfinished binding")?;
                rest = tail;
                match binding.trim() {
                    "name" => page.name.clone(),
                    "summary" => page.summary.clone(),
                    "runs_total" => page.runs_total.to_string(),
                    "waits_total" => page.waits_total.to_string(),
                    "requests_total" if !page.todos_unknown => page.requests_total.to_string(),
                    "requests_total" => "? not known".into(),
                    _ => return Err("unsupported panel binding".into()),
                }
            } else {
                let n = rest.find(['<', '{']).unwrap_or(rest.len()).max(1);
                let (text, tail) = rest.split_at(n);
                rest = tail;
                text.to_owned()
            };
            if html { out.push_str(&value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")); }
            else { out.push_str(&value); }
        }
        if out.len() > 8192 { return Err("panel is too long".into()); }
    }
    if !stack.is_empty() { return Err("unclosed panel tag".into()); }
    Ok(out)
}

#[test]
fn panel_data_is_literal_and_the_theme_cannot_replace_controls() {
    let page = FactoryPage { name: "<button>{{summary}}</button>".into(), ..Default::default() };
    assert_eq!(panel_body("<em>{{name}}</em>", &page, true).unwrap(), "<em>&lt;button&gt;{{summary}}&lt;/button&gt;</em>");
    assert!(panel_body("<p hidden>hidden</p>", &page, false).is_err());
    assert!(accent(":root { --accent: #111111; }").is_err());
    assert!(accent(":root { --accent: #ffffff; } body{display:none}").is_err());
}
