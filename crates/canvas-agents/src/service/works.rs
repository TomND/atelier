//! The service's side of factories: what the page is made from.

use super::Shared;
use crate::works::input::PageInput;

/// Every group's input for the factory page. None yet: the Keeper gives them.
#[allow(dead_code)]
pub(super) fn page_inputs(_shared: &Shared, _now: u64) -> Vec<PageInput> {
    Vec::new()
}
