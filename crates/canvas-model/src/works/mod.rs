//! Factories: what the service, the windows, the commands and the canvas say
//! to each other about one (docs/superpowers/specs/2026-12-21-factory-design.md).
//!
//! Types here, behaviour in the service (`canvas-agents`): this module is pure
//! data, checks and texts, so every client and the phone core can use it.
//!
//! - [`file`]: `factory.yaml` as it is understood.
//! - [`ask`], [`round`], [`loops`]: asks, rounds and loops.
//! - [`page`]: the page a window gets ([`page::WorksPage`], in [`Msg`]).
//! - [`ops`]: what a window sends back ([`ops::Op`]).
//! - [`sources`]: connected ticket sources.
//! - [`calm`], [`tiles`]: the calm view and tiles as text.
//!
//! **Compatibility.** Every field may be missing and is not written while it
//! has its default. Enums that travel or are stored end in `Unknown`: a word
//! of a newer version loads as that, and everything beside it stays. Numbers
//! that are not finite never make a page or a record unreadable (`finite`).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Structs of this module: any field may be missing, a default is not written.
macro_rules! data {
    ($($(#[$meta:meta])* pub struct $name:ident { $($(#[$field_meta:meta])* pub $field:ident: $type:ty,)* })*) => {$(
        $(#[$meta])*
        #[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(default)]
        pub struct $name {
            $($(#[$field_meta])* #[serde(skip_serializing_if = "crate::works::is_default")] pub $field: $type,)*
        }
    )*};
}

/// Enums of plain words (`snake_case`), with `Unknown` (the default) for a
/// word of a newer version.
macro_rules! words {
    ($($(#[$meta:meta])* pub enum $name:ident { $($(#[$variant_meta:meta])* $variant:ident,)* })*) => {$(
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            $($(#[$variant_meta])* $variant,)*
            #[default]
            #[serde(other)]
            Unknown,
        }
    )*};
}

pub mod ask;
pub mod calm;
pub mod feedback;
pub mod file;
pub mod keeper;
mod finite;
pub mod examples;
pub mod loops;
pub mod layout;
pub mod ops;
pub mod origin;
pub mod page;
pub mod round;
pub mod sources;
#[cfg(test)]
mod tests;
pub mod tiles;

pub use crate::todos::{DoneLine, DoneState, Lane, Origin, Proof, Suggestion, TicketState, Verdict, VerdictKind, WorkRefs};
pub use ask::*;
pub use file::*;
pub use loops::*;
pub use ops::*;
pub use page::*;
pub use round::*;
pub use sources::*;

/// What a worker of the Keeper finds in its environment: the factory's
/// [`key`], and the todo, loop and round it works on.
pub const ENV_WORKS: &str = "ATELIER_WORKS";
pub const ENV_STEP: &str = "ATELIER_STEP";
pub const ENV_LOOP: &str = "ATELIER_LOOP";
pub const ENV_ROUND: &str = "ATELIER_ROUND";
/// What a run that acts outside is approved for: the names of its pull
/// requests, and the commit at the head of each, in the same order with a
/// space between them.
pub const ENV_TARGET: &str = "ATELIER_TARGET";
pub const ENV_TARGET_HEAD: &str = "ATELIER_TARGET_HEAD";

/// Stands wherever a person reads what a run changed: "no changes" is no proof.
pub const UNSEEN_CHANGES: &str = "Not seen: files that git ignores, and changes outside the repository of the group's folder.";

pub(crate) fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// What `ServiceMsg::Works` carries (as JSON).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Msg {
    /// The factories of the open canvas, whenever they changed.
    Page(WorksPage),
    /// The answer to one request, to the window that asked.
    Answer {
        request: String,
        #[serde(default)]
        ok: bool,
        #[serde(default)]
        message: String,
    },
    #[default]
    #[serde(other)]
    Unknown,
}

/// The key of a group's factory: the name of its folder in the service's
/// store, and [`FactoryPage::id`]. Stable, safe as a folder name everywhere
/// (`[a-z0-9-]`, at most 53 characters, never a reserved name), and different
/// for equal group ids of two canvases. Every group has one, with or without
/// a `factory.yaml`.
pub fn key(canvas: &str, group: &str) -> String {
    let mut readable = String::new();
    for c in group.chars() {
        if readable.len() == 40 {
            break;
        }
        if c.is_ascii_alphanumeric() {
            readable.push(c.to_ascii_lowercase());
        } else if !readable.is_empty() && !readable.ends_with('-') {
            readable.push('-');
        }
    }
    let readable = Some(readable.trim_end_matches('-')).filter(|r| !r.is_empty()).unwrap_or("group");
    let hash = Sha256::new().chain_update(canvas).chain_update([0]).chain_update(group).finalize();
    let hash: String = hash.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("{readable}-{hash}")
}
