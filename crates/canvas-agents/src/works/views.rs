//! Live presentation file. Saved separately from the approved engine configuration.
use std::path::Path;
use canvas_model::works::layout::Layout;
use canvas_common::paths::write_atomic;
use crate::service::works_page::inside;

const FILE: &str = ".canvas/factory-views.json";

#[test]
fn views_reload_and_undo_without_touching_engine_or_overwriting_a_later_edit() {
    let tmp = super::testing::Temp::new("view-overlay");
    std::fs::create_dir(tmp.join(".canvas")).unwrap();
    let base = Layout::default();
    let one = r#"{"version":1,"pages":{"overview":["runs"]}}"#;
    let two = r#"{"version":1,"pages":{"overview":["round"]}}"#;
    let apply = |text| change(&tmp, &tmp, &base, text);
    apply(Some(one)).unwrap();
    assert_eq!(load(&tmp, &base).unwrap().pages["overview"], ["runs"]);
    assert!(apply(Some("{}" )).is_err());
    apply(Some(two)).unwrap();
    apply(None).unwrap();
    assert_eq!(std::fs::read_to_string(tmp.join(FILE)).unwrap(), one);
    assert!(apply(None).is_err());
    apply(Some(two)).unwrap();
    std::fs::write(tmp.join(FILE), "{}").unwrap();
    assert!(apply(None).is_err());
    assert!(!tmp.join(".canvas/factory.yaml").exists());
}

fn read(folder: &Path) -> Result<Option<String>, String> {
    use std::io::Read;
    if folder.as_os_str().is_empty() || !folder.join(FILE).try_exists().map_err(|e| e.to_string())? { return Ok(None); }
    let file = inside(folder, FILE)?;
    if !file.is_file() { return Err("Expected a regular views file.".into()); }
    let mut text = String::new();
    std::fs::File::open(file).and_then(|f| f.take(8193).read_to_string(&mut text)).map_err(|e| e.to_string())?;
    if text.len() > 8192 { return Err("Views exceed 8 KiB.".into()); }
    Ok(Some(text))
}

pub(crate) fn load(folder: &Path, base: &Layout) -> Result<Layout, String> {
    match read(folder)? { Some(text) => base.compose(&text), None => Ok(base.clone()) }
}

pub(super) fn change(folder: &Path, store: &Path, base: &Layout, input: Option<&str>) -> Result<String, String> {
    let parent = inside(folder, ".canvas")?;
    let path = parent.join("factory-views.json");
    let undo = store.join("views-undo.json");
    let current = read(folder)?;
    let save = |path: &Path, bytes: &[u8]| write_atomic(path, bytes).map_err(|e| e.to_string());
    if let Some(text) = input {
        base.compose(text)?;
        if current.as_deref() == Some(text) { return Ok("Views already match.".into()); }
        let history = serde_json::to_vec(&(&current,text)).map_err(|e| e.to_string())?;
        save(&undo, &history)?;
        save(&path, text.as_bytes())?;
        Ok("Views updated. Use factory view-undo to restore the previous layout.".into())
    } else {
        let bytes = std::fs::read(&undo).map_err(|_| "No saved view change.")?;
        let (before, after): (Option<String>, String) = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        if current.as_deref() != Some(&after) { return Err("Views have changed since that edit. Nothing restored.".into()); }
        if let Some(text) = before { save(&path, text.as_bytes())?; }
        else { std::fs::remove_file(path).map_err(|e| e.to_string())?; }
        Ok("Previous views restored.".into())
    }
}
