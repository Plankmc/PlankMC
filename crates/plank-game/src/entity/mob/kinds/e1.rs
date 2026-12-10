//! The M11e kind family (SK-K seam): the hook table every E1 kind shares.
//!
//! The dispatched hook set is the same for every mob family, so E1 reuses the M11d
//! [`super::d1::Hooks`] trait: a kind file declares its data and a `Hooks` unit struct, and
//! overrides only the hooks its package fills in. The E1 kind list and its dispatch live in
//! [`super`].
pub(crate) use super::d1::Hooks;
