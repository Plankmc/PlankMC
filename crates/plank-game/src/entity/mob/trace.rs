//! The trace harness (M11a design §5 LT, test only): runs a `.fx` case through
//! `MemoryWorld::step` and prints `T` lines in the golden's format.
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    reason = "SK stub: LT fills the bodies and drops this allow"
)]

/// The `T` lines of case `idx` of the `.fx` script `fx`.
pub fn run_case(fx: &str, idx: usize) -> Vec<String> {
    Vec::new()
}
