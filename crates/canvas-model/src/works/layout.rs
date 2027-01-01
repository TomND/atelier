//! Versioned Factory presentation. No paths are opened by clients.
use std::collections::BTreeMap;
use super::FactoryPage;

pub const SECTIONS: [&str; 10] = ["stages", "loops", "needs", "runs", "waits", "requests", "outbox", "goals", "resources", "tiles"];

data! {
    pub struct Layout {
        pub version: u32,
        pub working: Vec<String>,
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

impl Layout {
    pub fn order(&self, view: &str) -> Vec<&str> {
        if self.version != 1 { return SECTIONS.to_vec(); }
        let custom = self.views.iter().find(|v| v.id == view);
        let keys = custom.map_or(&self.working, |v| &v.sections);
        let mut result = Vec::new();
        for key in keys {
            if !result.contains(&key.as_str()) { result.push(key.as_str()); }
        }
        if !result.contains(&"needs") && (!keys.is_empty() || custom.is_some()) { result.insert(0, "needs"); }
        if custom.is_none() {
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
