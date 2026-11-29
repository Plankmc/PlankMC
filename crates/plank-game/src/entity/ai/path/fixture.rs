//! The `.fx` fixture parser (M11a design §5 PF, test only): the scripts of
//! `entity/ai/testdata/`, shared later by the traces.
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
    reason = "SK stub: PF fills the bodies and drops this allow"
)]

/// The cases of the `.fx` script `text`, each its raw lines.
pub(crate) fn parse(text: &str) -> Vec<Vec<String>> {
    Vec::new()
}
