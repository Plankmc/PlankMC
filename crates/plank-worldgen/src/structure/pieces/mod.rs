//! The structure types built from code-generated or template pieces (everything except
//! jigsaw structures), one module per family.

use std::sync::Arc;

use serde_json::Value;

use crate::structure::{StructureError, StructureGenerator, StructureType};

pub mod buried_treasure;
pub mod end_city;
pub mod fortress;
pub mod igloo;
pub mod mansion;
pub mod mineshaft;
pub mod monument;
pub mod nether_fossil;
pub mod ocean_ruin;
pub mod ruined_portal;
pub mod scattered;
pub mod shipwreck;
pub mod stronghold;

/// The generator of a non-jigsaw structure type, from its family module; `None` while the
/// family is not implemented (and for deferred types).
pub(crate) fn generator(
    kind: StructureType,
    config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    match kind {
        StructureType::DesertPyramid | StructureType::JungleTemple | StructureType::SwampHut => {
            scattered::generator(kind, config)
        }
        StructureType::BuriedTreasure => buried_treasure::generator(kind, config),
        StructureType::Mineshaft => mineshaft::generator(kind, config),
        StructureType::Stronghold => stronghold::generator(kind, config),
        StructureType::OceanMonument => monument::generator(kind, config),
        StructureType::WoodlandMansion => mansion::generator(kind, config),
        StructureType::Igloo => igloo::generator(kind, config),
        StructureType::Shipwreck => shipwreck::generator(kind, config),
        StructureType::OceanRuin => ocean_ruin::generator(kind, config),
        StructureType::RuinedPortal => ruined_portal::generator(kind, config),
        StructureType::EndCity => end_city::generator(kind, config),
        StructureType::Fortress => fortress::generator(kind, config),
        StructureType::NetherFossil => nether_fossil::generator(kind, config),
        StructureType::Jigsaw => Ok(None),
    }
}
