//! The `tree` family of configured features (M12 layer 6). Being implemented.

use std::sync::Arc;

use serde_json::Value;

use crate::feature::config::FeatureKind;
use crate::feature::{FeatureError, Placer, Resolver};

/// Decodes the feature types of this family; `None` for other types.
#[allow(clippy::unnecessary_wraps)] // stub until the family lands
pub(super) fn decode(
    _kind: FeatureKind,
    _value: &Value,
    _resolver: &mut Resolver<'_>,
) -> Result<Option<Arc<dyn Placer>>, FeatureError> {
    Ok(None)
}
