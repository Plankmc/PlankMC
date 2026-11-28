//! Jigsaw structures (`JigsawStructure`, `JigsawPlacement`): template pools, pool elements and aliases, the placer and `PoolElementStructurePiece`. Villages, pillager outposts, abandoned camps, ancient cities, trail ruins and trial chambers.

use std::sync::Arc;

use serde_json::Value;

use crate::structure::{StructureError, StructureGenerator, StructureType};

/// The generator of a structure of type `kind` configured by the structure entry
/// `config`; `None` while the type is not implemented.
#[allow(
    clippy::unnecessary_wraps,
    reason = "a stub until the family is implemented"
)]
pub(crate) fn generator(
    _kind: StructureType,
    _config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    Ok(None)
}
