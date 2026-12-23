//! Which reports of a factory reach the person's inbox. Four things do: the
//! brief, a report the person asked for, a question (which is not a report:
//! the page has it) and an alert. Every other report is stored, filed with
//! its goal, round or loop, and read when somebody looks there.
//!
//! These rules are only for reports of a connected factory. All other
//! reports go to the inbox as they always did ([`Why::Outside`]).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::reports::Report;

/// An inbox report of a factory that nobody read goes to the archive then.
pub const ARCHIVE_MS: u64 = 7 * DAY;
/// The same alert calls again after this time at the earliest.
pub const ALERT_AGAIN_MS: u64 = DAY;
/// ... and after this one when the person wants less of it.
pub const ALERT_LESS_MS: u64 = 7 * DAY;
const DAY: u64 = 24 * 3_600_000;

/// What the person wants of a source of reports.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Wish {
    Less,
    Always,
    /// A word of a newer version: no wish that this one can follow.
    #[default]
    #[serde(other)]
    Unknown,
}

/// The person's wishes, by [`wish_key`].
pub type Wishes = BTreeMap<String, Wish>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Inbox(Why),
    /// Stored as read, with its goal, round or loop.
    Filed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Brief,
    Asked,
    Alert,
    /// The person said "always show this".
    Always,
    /// Not from a factory.
    Outside,
}

/// The thread of a factory's briefs.
pub fn brief_thread(factory: &str) -> String {
    format!("brief:{factory}")
}

/// Only the service makes a report of a factory that has no session, and it
/// gives the thread of the briefs to no other report.
fn is_brief(report: &Report) -> bool {
    report.source.is_empty() && report.thread == brief_thread(&report.factory)
}

pub fn is_alert(report: &Report) -> bool {
    report.kind == "alert"
}

/// Where a report goes. `asked_by_a_person`: its request is known, and a
/// person made it.
pub fn place(report: &Report, asked_by_a_person: bool, wish: Option<Wish>) -> Place {
    if report.factory.is_empty() {
        return Place::Inbox(Why::Outside);
    }
    if is_alert(report) {
        // Never hidden: "less" makes it call less often.
        return Place::Inbox(Why::Alert);
    }
    match wish {
        Some(Wish::Less) => return Place::Filed,
        Some(Wish::Always) => return Place::Inbox(Why::Always),
        Some(Wish::Unknown) | None => {}
    }
    if is_brief(report) {
        Place::Inbox(Why::Brief)
    } else if asked_by_a_person {
        Place::Inbox(Why::Asked)
    } else {
        Place::Filed
    }
}

/// What a wish is about: the report's loop, else its goal, else its round,
/// else who published it.
pub fn wish_key(report: &Report) -> String {
    let work = &report.work;
    let (kind, id) = if is_brief(report) {
        ("brief", &report.factory)
    } else if !work.loop_id.is_empty() {
        ("loop", &work.loop_id)
    } else if !work.goal.is_empty() {
        ("goal", &work.goal)
    } else if !work.round.is_empty() {
        ("round", &work.round)
    } else if !report.source.is_empty() {
        ("source", &report.source)
    } else {
        ("source", &report.source_name)
    };
    // Two factories may have a loop with the same name.
    format!("{}/{kind}:{id}", report.factory)
}

/// What makes a number before it a measure.
const UNITS: [&str; 18] = ["%", "s", "ms", "sec", "seconds", "min", "minutes", "h", "hours", "days", "kb", "mb", "gb", "tb", "kib", "mib", "gib", "fps"];

/// The thread of equal alerts: the same factory and title, where a measure
/// is as good as another ("Disk 97 % full", "Disk 99 % full"). Any other
/// number says which thing it is about ("Server 1 down", "Server 2 down")
/// and stays: an alert in a thread of its own is always seen.
pub fn alert_thread(report: &Report) -> String {
    let mut text = format!("{}\n{}\n", report.factory, report.kind);
    let words: Vec<String> = report.title.split_whitespace().map(str::to_lowercase).collect();
    for (i, word) in words.iter().enumerate() {
        let after = word.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ','));
        let number = word.starts_with(|c: char| c.is_ascii_digit());
        let unit = |w: &str| UNITS.contains(&w.trim_end_matches(['.', ',', ':', ';', ')']));
        let measure = number && if after.is_empty() { words.get(i + 1).is_some_and(|w| unit(w)) } else { unit(after) };
        text.push(' ');
        text.push_str(if measure { "#" } else { word });
        if measure {
            text.push_str(after);
        }
    }
    format!("alert:{:08x}", fnv(text.as_bytes()))
}

/// FNV-1a: small, and the same in every version.
fn fnv(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5, |hash, b| (hash ^ u32::from(*b)).wrapping_mul(0x0100_0193))
}

/// Whether an equal alert calls again: the last one that called was at
/// `called_ms` (0: never).
pub fn calls_again(called_ms: u64, now: u64, wish: Option<Wish>) -> bool {
    let wait = if wish == Some(Wish::Less) { ALERT_LESS_MS } else { ALERT_AGAIN_MS };
    called_ms == 0 || now.saturating_sub(called_ms) >= wait
}

/// An unread inbox report of a factory that is old enough for the archive.
pub fn to_archive(report: &Report, now: u64) -> bool {
    !report.factory.is_empty() && !report.filed && report.archived_ms == 0 && report.unread() && now.saturating_sub(report.stored_ms) >= ARCHIVE_MS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::todos::WorkRefs;

    fn report(kind: &str) -> Report {
        Report { id: "r".into(), title: "Disk 97 % full".into(), kind: kind.into(), factory: "paint".into(), source: "s1".into(), stored_ms: 1_000, ..Default::default() }
    }

    #[test]
    fn only_four_things_reach_the_inbox() {
        use Place::*;
        let brief = Report { source: String::new(), thread: brief_thread("paint"), ..report("info") };
        let (alert, plain) = (report("alert"), report("info"));
        let outside = Report { factory: String::new(), ..report("info") };
        let table = [
            (&brief, false, [Inbox(Why::Brief), Filed, Inbox(Why::Always)]),
            (&plain, true, [Inbox(Why::Asked), Filed, Inbox(Why::Always)]),
            (&alert, false, [Inbox(Why::Alert); 3]),
            (&plain, false, [Filed, Filed, Inbox(Why::Always)]),
            (&outside, false, [Inbox(Why::Outside); 3]),
        ];
        for (report, asked, places) in table {
            for (wish, expected) in [None, Some(Wish::Less), Some(Wish::Always)].into_iter().zip(places) {
                assert_eq!(place(report, asked, wish), expected, "{report:?} {asked} {wish:?}");
            }
        }
        // A session cannot publish a brief, and "failed" is no alert.
        assert_eq!(place(&Report { source: "s1".into(), ..brief.clone() }, false, None), Filed);
        assert_eq!(place(&report("failed"), false, None), Filed);
    }

    #[test]
    fn equal_alerts_have_one_thread() {
        let of = |title: &str| alert_thread(&Report { title: title.into(), ..report("alert") });
        assert_eq!(of("Disk 97 % full"), of("disk 100 % full"));
        assert_eq!(of("Took 1.5 s"), of("Took 12 s"));
        assert_eq!(of("Disk 97% full"), of("Disk 9% full"));
        // A number that says which one is no measure.
        assert_ne!(of("Server 1 down"), of("Server 2 down"));
        assert_ne!(of("Run 17 failed after 3 min"), of("Run 18 failed after 3 min"));
        assert_ne!(of("api-1 is down"), of("api-2 is down"));
        assert_ne!(of("Disk 97 % full"), of("Memory 97 % full"));
        assert_ne!(of("Disk 97 % full"), alert_thread(&Report { factory: "todo".into(), ..report("alert") }));
        assert!(of("x").starts_with("alert:") && of("x").len() == 14);
        assert!(calls_again(0, 5, None) && !calls_again(1, DAY, None) && calls_again(1, DAY + 1, None));
        assert!(!calls_again(1, DAY + 1, Some(Wish::Less)) && calls_again(1, 7 * DAY + 1, Some(Wish::Less)));
    }

    #[test]
    fn a_wish_is_about_the_nearest_thing() {
        let work = |loop_id: &str, goal: &str| Report { work: WorkRefs { loop_id: loop_id.into(), goal: goal.into(), ..Default::default() }, ..report("info") };
        assert_eq!(wish_key(&work("nightly", "PA-1")), "paint/loop:nightly");
        assert_eq!(wish_key(&work("", "PA-1")), "paint/goal:PA-1");
        assert_eq!(wish_key(&work("", "")), "paint/source:s1");
    }

    #[test]
    fn seven_days_unread_goes_to_the_archive() {
        let r = report("alert");
        assert!(!to_archive(&r, 1_000 + ARCHIVE_MS - 1) && to_archive(&r, 1_000 + ARCHIVE_MS));
        let late = 1_000 + 2 * ARCHIVE_MS;
        assert!(!to_archive(&Report { factory: String::new(), ..r.clone() }, late), "reports from outside a factory stay unread");
        assert!(!to_archive(&Report { read_ms: 5, ..r.clone() }, late) && !to_archive(&Report { archived_ms: 5, ..r }, late));
    }
}
