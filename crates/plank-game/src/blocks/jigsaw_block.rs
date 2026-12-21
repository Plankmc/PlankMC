//! Jigsaw blocks: the saved fields of `JigsawBlockEntity` and the `orientation` of
//! their block state (vanilla `JigsawBlock`).
//!
//! The block entity's fields live in its NBT compound, written always (vanilla saves
//! every key): [`Fields::decode`] is `loadAdditional`, with `minecraft:empty` for a
//! missing or unparsable `name`, `target` or `pool`, the joint of the block state (the
//! aligned joint when the front is horizontal, rollable otherwise) for a missing or
//! unreadable `joint`, `minecraft:air` for `final_state` and 0 for the priorities.
//! [`Fields::encode`] is the matching `saveAdditional`. A fresh block entity takes the
//! constructor defaults ([`Fields::fresh`]: the empty identifiers, a rollable joint,
//! `minecraft:air`, zero priorities), whatever its block's orientation.

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Identifier};

use super::families::state;
use crate::world::BlockWorld;
use crate::world::Direction;

/// `JigsawBlockEntity.EMPTY_ID` (`Pools.EMPTY` is the same identifier).
pub const EMPTY_ID: &str = "minecraft:empty";

/// `JigsawBlockEntity.DEFAULT_FINAL_STATE`.
pub const DEFAULT_FINAL_STATE: &str = "minecraft:air";

/// The joint of a jigsaw (`JigsawBlockEntity.JointType`), by its serialized name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Joint {
    /// `rollable`: the attached piece may take any rotation.
    #[default]
    Rollable,
    /// `aligned`: the attached piece keeps the jigsaw's top direction.
    Aligned,
}

impl Joint {
    /// The serialized name.
    pub const fn serialized_name(self) -> &'static str {
        match self {
            Self::Rollable => "rollable",
            Self::Aligned => "aligned",
        }
    }

    /// The serialized name decoded; anything else is `None` (the load default applies).
    pub fn from_serialized(name: &str) -> Option<Self> {
        match name {
            "rollable" => Some(Self::Rollable),
            "aligned" => Some(Self::Aligned),
            _ => None,
        }
    }
}

/// Whether `state` is a jigsaw block.
pub fn is_jigsaw_block(state: u16) -> bool {
    state::name(state) == "minecraft:jigsaw"
}

/// The `orientation` (`FrontAndTop`) of `state`, split into front and top; the default
/// state is `north_up`.
fn orientation(state: u16) -> (Direction, Direction) {
    let split = state::get(state, "orientation")
        .and_then(|value| value.split_once('_'))
        .and_then(|(front, top)| Some((state::dir_from_name(front)?, state::dir_from_name(top)?)));
    split.unwrap_or((Direction::North, Direction::Up))
}

/// `JigsawBlock.getFrontFacing`.
pub fn front_facing(state: u16) -> Direction {
    orientation(state).0
}

/// `JigsawBlock.getTopFacing`.
pub fn top_facing(state: u16) -> Direction {
    orientation(state).1
}

/// `StructureTemplate.getDefaultJointType(state)`: aligned when the front is horizontal,
/// rollable when it is vertical.
pub fn default_joint(state: u16) -> Joint {
    if state::is_horizontal(front_facing(state)) {
        Joint::Aligned
    } else {
        Joint::Rollable
    }
}

/// The saved fields of a jigsaw block entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fields {
    /// `name`: this jigsaw's identifier.
    pub name: String,
    /// `target`: the identifier of the jigsaw it attaches to.
    pub target: String,
    /// `pool`: the template pool facing the target.
    pub pool: String,
    /// `final_state`: the block this jigsaw becomes when its piece is placed and
    /// jigsaws are not kept (a block state string).
    pub final_state: String,
    /// `joint`.
    pub joint: Joint,
    /// `placement_priority`.
    pub placement_priority: i32,
    /// `selection_priority`.
    pub selection_priority: i32,
}

impl Fields {
    /// `loadAdditional` over `nbt`, with its defaults for missing or unparsable keys;
    /// `state` is the block the entity sits in (for the joint default).
    pub fn decode(nbt: &Compound, state: u16) -> Self {
        Self {
            name: identifier_or_empty(nbt.string("name")),
            target: identifier_or_empty(nbt.string("target")),
            pool: identifier_or_empty(nbt.string("pool")),
            final_state: nbt
                .string("final_state")
                .unwrap_or(DEFAULT_FINAL_STATE)
                .to_owned(),
            joint: nbt
                .string("joint")
                .and_then(Joint::from_serialized)
                .unwrap_or_else(|| default_joint(state)),
            placement_priority: nbt.int("placement_priority").unwrap_or(0),
            selection_priority: nbt.int("selection_priority").unwrap_or(0),
        }
    }

    /// A fresh block entity's fields (the constructor defaults).
    pub fn fresh() -> Self {
        Self {
            name: EMPTY_ID.to_owned(),
            target: EMPTY_ID.to_owned(),
            pool: EMPTY_ID.to_owned(),
            final_state: DEFAULT_FINAL_STATE.to_owned(),
            joint: Joint::Rollable,
            placement_priority: 0,
            selection_priority: 0,
        }
    }

    /// `saveAdditional`, into `out` in place: every key is always written.
    pub fn encode(&self, out: &mut Compound) {
        out.insert("name", Tag::String(self.name.clone()));
        out.insert("target", Tag::String(self.target.clone()));
        out.insert("pool", Tag::String(self.pool.clone()));
        out.insert("final_state", Tag::String(self.final_state.clone()));
        out.insert(
            "joint",
            Tag::String(self.joint.serialized_name().to_owned()),
        );
        out.insert("placement_priority", Tag::Int(self.placement_priority));
        out.insert("selection_priority", Tag::Int(self.selection_priority));
    }

    /// The fields a fresh block entity saves.
    pub fn fresh_fields() -> Compound {
        let mut out = Compound::new();
        Self::fresh().encode(&mut out);
        out
    }
}

/// An identifier codec read: the value parsed (a bare path gains the default
/// namespace), or [`EMPTY_ID`] when it is absent or unparsable.
fn identifier_or_empty(value: Option<&str>) -> String {
    value
        .and_then(|text| Identifier::parse(text).ok())
        .map_or_else(|| EMPTY_ID.to_owned(), |id| id.to_string())
}

/// The fields of the jigsaw block entity at `pos`, when it has one.
pub fn fields(world: &dyn BlockWorld, pos: BlockPos) -> Option<Fields> {
    let entity = world.block_entity(pos)?;
    Some(Fields::decode(&entity.nbt, world.state(pos)))
}

/// Writes `fields` back into the block entity at `pos` (marking it changed, like
/// vanilla's `setChanged`).
pub fn write_fields(world: &mut dyn BlockWorld, pos: BlockPos, fields: &Fields) {
    if let Some(entity) = world.block_entity_mut(pos) {
        fields.encode(&mut entity.nbt);
    }
}

/// Changes one part of the fields at `pos` and writes them back marked.
pub fn with_fields<R>(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    change: impl FnOnce(&mut Fields) -> R,
) -> Option<R> {
    let mut fields = fields(world.as_dyn(), pos)?;
    let result = change(&mut fields);
    write_fields(world, pos, &fields);
    Some(result)
}

#[cfg(test)]
mod tests;
