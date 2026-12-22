//! `atelier factory …`: the commands that need no service.

use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail};

use super::{helpers, secrets, stop};

const USAGE: &str = "usage: atelier factory stop --emergency [FACTORY] · factory helper PID · factory secret set NAME (the value on standard input)";

pub fn run(home: &Path, words: &[&str], flags: &[String]) -> Result<()> {
    let flag = |name: &str| flags.iter().any(|f| f == name);
    match words {
        ["stop", rest @ ..] if flag("emergency") && rest.len() < 2 => {
            let key = rest.first().map(|name| key(home, name)).transpose()?;
            let report = stop::emergency(home, key.as_deref());
            println!("{report}");
            anyhow::ensure!(report.all(), "not everything is stopped");
            Ok(())
        }
        ["helper", pid] => {
            let dir = std::env::var_os(super::args::ENV_RUN_DIR).context("only a worker of a factory can name a helper")?;
            helpers::add(Path::new(&dir), pid.parse().context("a helper is a process number")?).map_err(anyhow::Error::msg)
        }
        ["secret", "set", name] => {
            let mut value = String::new();
            std::io::stdin().read_to_string(&mut value).context("the value comes on standard input")?;
            secrets::set(home, name, value.trim_end_matches(['\n', '\r'])).map_err(anyhow::Error::msg)?;
            println!("The secret {name} is set.");
            Ok(())
        }
        _ => bail!(USAGE),
    }
}

/// The key of a factory by its key or name. The names come from the list of
/// factories; when it cannot be read, a key still works.
fn key(home: &Path, name: &str) -> Result<String> {
    // A key is one folder name.
    let one = Path::new(name).components().count() == 1 && Path::new(name).file_name().is_some_and(|only| only == name);
    if one && super::dir(home, name).is_dir() {
        return Ok(name.to_owned());
    }
    let all = super::connected(home).context("the list of factories cannot be read: use the key (the folder name in works), or stop all")?;
    let mut found = all.iter().filter(|f| f.name.eq_ignore_ascii_case(name) || f.group.eq_ignore_ascii_case(name));
    match (found.next(), found.next()) {
        (Some(factory), None) => Ok(factory.key.clone()),
        (None, _) => bail!("there is no factory {name:?}. Factories: {}", all.iter().map(|f| f.key.as_str()).collect::<Vec<_>>().join(", ")),
        (Some(a), Some(b)) => bail!("{name:?} is the name of more than one factory: use the key, {} or {}", a.key, b.key),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::testing::Temp;
    use crate::works::{Registration, set_connected};

    #[test]
    fn a_factory_is_found_by_its_key_or_name() {
        let temp = Temp::new("cli-key");
        let factory = |key: &str, name: &str| Registration { key: key.into(), name: name.into(), ..Registration::default() };
        set_connected(&temp, &[factory("paint-app-1", "Paint app"), factory("todo-bot-1", "Todo bot"), factory("todo-bot-2", "Todo bot")]).unwrap();
        std::fs::create_dir(crate::works::dir(&temp, "old-1")).unwrap();
        assert_eq!((key(&temp, "paint app").unwrap(), key(&temp, "old-1").unwrap()), ("paint-app-1".into(), "old-1".into()));
        for bad in ["Todo bot", "none", "..", "", "../x"] {
            assert!(key(&temp, bad).is_err(), "{bad}");
        }
    }
}
