//! `<group folder>/.canvas/factory.yaml` as it is understood (design §5).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::LoopKind;

data! {
    /// A factory's file. Only `name` is mandatory; paths are relative to the
    /// group's folder.
    pub struct FactoryFile {
        pub name: String,
        pub labels: Labels,
        pub page: super::layout::Layout,
        /// The todo board (a prefix, name or id).
        pub board: Option<String>,
        /// Files with the rules.
        pub rules: Vec<String>,
        /// How to start a worker, by the name stages and loops use.
        pub agents: BTreeMap<String, AgentSpec>,
        /// The overview conversation's agent (first in declaration order by default).
        pub chat: String,
        pub stages: Vec<StageSpec>,
        pub guards: Guards,
        pub budget: BudgetSpec,
        pub limits: Limits,
        pub brief: BriefSpec,
        pub loops: Vec<LoopSpec>,
        /// Loops with an error: only they do not run.
        pub broken_loops: Vec<BrokenLoop>,
        pub tiles: Vec<TileSpec>,
        /// The status file of a factory that another program runs.
        pub status: Option<String>,
        pub controls: Vec<Control>,
    }

    /// The factory's own words for a round and for finished work.
    pub struct Labels {
        pub round: String,
        pub ready: String,
    }

    pub struct AgentSpec {
        pub program: String,
        pub model: String,
        pub args: Vec<String>,
        pub cwd: String,
    }

    pub struct StageSpec {
        pub id: String,
        pub name: String,
        pub agent: String,
        /// Runs at the same time.
        pub limit: u32,
        /// The stage whose work it checks.
        pub checks: Option<String>,
        /// Without progress for this long, a run is stopped (0: the default).
        pub quiet_ms: u64,
    }

    /// No new work starts below these.
    pub struct Guards {
        pub disk_free_gb: Option<f64>,
        pub memory_free_gb: Option<f64>,
    }

    pub struct LoopSpec {
        pub id: String,
        pub name: String,
        pub kind: LoopKind,
        /// Why it exists (without it the loop is broken).
        pub why: String,
        /// One of these three says when it runs.
        pub every_ms: Option<u64>,
        pub cron: Option<String>,
        pub event: Option<String>,
        /// How late is still on time (`None`: a quarter of the interval, at least 10 minutes).
        pub grace_ms: Option<u64>,
        pub run: LoopRun,
    }

    pub struct BrokenLoop {
        pub id: String,
        pub line: u32,
        pub why: String,
    }

    pub struct TileSpec {
        #[serde(rename = "type")]
        pub kind: String,
        pub title: String,
        /// The file it shows.
        pub data: String,
        pub view: String,
    }

    /// A button that creates or deletes one approved file.
    pub struct Control {
        pub id: String,
        pub name: String,
        pub file: String,
        pub does: ControlDoes,
    }

    /// Something the check of the file found.
    pub struct Finding {
        pub level: FindingLevel,
        pub line: u32,
        pub text: String,
    }
}

words! {
    pub enum ControlDoes { Create, Delete, }
    pub enum FindingLevel { Error, Warning, }
}

/// What a loop starts.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopRun {
    /// One of the file's agents with a prompt file.
    Agent { agent: String, prompt: String },
    /// A program and its arguments.
    Program(Vec<String>),
    /// Something this version does not know: such a loop never starts.
    Unknown,
}

// By hand: `#[serde(other)]` takes a word, not a newer variant with its content.
impl<'de> Deserialize<'de> for LoopRun {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum Known {
            Agent { agent: String, prompt: String },
            Program(Vec<String>),
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Any {
            Known(Known),
            Other(serde::de::IgnoredAny),
        }
        Ok(match Any::deserialize(from)? {
            Any::Known(Known::Agent { agent, prompt }) => LoopRun::Agent { agent, prompt },
            Any::Known(Known::Program(program)) => LoopRun::Program(program),
            Any::Other(_) => LoopRun::Unknown,
        })
    }
}

impl Default for LoopRun {
    fn default() -> Self {
        LoopRun::Program(Vec::new())
    }
}

/// The share of each agent program's budget that stays for the person.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BudgetSpec {
    pub reserve: f32,
    /// Use everything until this time (as written in the file).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turbo_until: Option<String>,
}

impl Default for BudgetSpec {
    fn default() -> Self {
        BudgetSpec { reserve: 0.05, turbo_until: None }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// Goals at the same time.
    pub goals: u32,
    /// Days without a change after which a step is archived.
    pub archive_days: u32,
    /// The largest share of the places that audit findings get.
    pub findings_share: f32,
    /// Tries of one step before the person is asked.
    pub tries: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { goals: 7, archive_days: 14, findings_share: 0.25, tries: 3 }
    }
}

/// The daily brief.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BriefSpec {
    /// Minutes after midnight, local time.
    pub at_minutes: u32,
    pub words: u32,
    /// Where else it goes.
    pub send: Vec<String>,
}

impl Default for BriefSpec {
    fn default() -> Self {
        BriefSpec { at_minutes: 8 * 60, words: 150, send: Vec::new() }
    }
}
