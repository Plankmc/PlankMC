//! Jigsaw blocks of templates (`StructureTemplate.JigsawBlockInfo`) and the block state strings
//! their `final_state` holds (`BlockStateParser.parseForBlock`).

use plank_game::world::Direction;
use plank_nbt::Compound;
use plank_types::BlockPos;

use super::BlockInfo;
use crate::feature::provider::property;

/// `JigsawBlockEntity.JointType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JointType {
    /// `rollable`: the attached piece may take any rotation.
    Rollable,
    /// `aligned`: the attached piece keeps the jigsaw's top direction.
    Aligned,
}

/// A jigsaw block of a template, moved into the world (`JigsawBlockInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JigsawBlockInfo {
    /// The position (absolute once moved by `getJigsaws`).
    pub(crate) pos: BlockPos,
    /// The jigsaw state (rotated once moved).
    pub(crate) state: u16,
    pub(crate) joint: JointType,
    /// `name` (`minecraft:empty` when absent).
    pub(crate) name: String,
    /// `pool` (`minecraft:empty` when absent).
    pub(crate) pool: String,
    /// `target` (`minecraft:empty` when absent).
    pub(crate) target: String,
    pub(crate) placement_priority: i32,
    pub(crate) selection_priority: i32,
    /// `final_state` (`minecraft:air` when absent).
    pub(crate) final_state: String,
}

/// `JigsawBlockEntity.EMPTY_ID` and `Pools.EMPTY`.
const EMPTY: &str = "minecraft:empty";

impl JigsawBlockInfo {
    /// `JigsawBlockInfo.parse(info)`; `None` when the block has no NBT.
    pub(crate) fn parse(info: &BlockInfo) -> Option<Self> {
        let nbt = info.nbt.as_ref()?;
        let id = |key: &str| -> String {
            nbt.string(key)
                .map_or_else(|| EMPTY.to_owned(), normalize_id)
        };
        Some(Self {
            pos: info.pos,
            state: info.state,
            joint: joint_type(nbt, info.state),
            name: id("name"),
            pool: id("pool"),
            target: id("target"),
            placement_priority: nbt.int("placement_priority").unwrap_or(0),
            selection_priority: nbt.int("selection_priority").unwrap_or(0),
            final_state: nbt
                .string("final_state")
                .unwrap_or("minecraft:air")
                .to_owned(),
        })
    }

    /// `JigsawBlock.getFrontFacing(state)`.
    pub(crate) fn front(&self) -> Direction {
        front_facing(self.state)
    }

    /// `JigsawBlock.getTopFacing(state)`.
    pub(crate) fn top(&self) -> Direction {
        top_facing(self.state)
    }
}

/// `StructureTemplate.getJointType(nbt, state)`.
fn joint_type(nbt: &Compound, state: u16) -> JointType {
    match nbt.string("joint") {
        Some("rollable") => JointType::Rollable,
        Some("aligned") => JointType::Aligned,
        _ => {
            if matches!(front_facing(state), Direction::Up | Direction::Down) {
                JointType::Rollable
            } else {
                JointType::Aligned
            }
        }
    }
}

/// The direction named `name`.
fn direction(name: &str) -> Option<Direction> {
    crate::feature::predicate::direction(name)
}

/// The `orientation` (`FrontAndTop`) of a jigsaw state, split into front and top.
fn orientation(state: u16) -> (Direction, Direction) {
    property(state, "orientation")
        .and_then(|value| value.split_once('_'))
        .and_then(|(front, top)| Some((direction(front)?, direction(top)?)))
        .unwrap_or((Direction::North, Direction::Up))
}

/// `JigsawBlock.getFrontFacing(state)`.
pub(crate) fn front_facing(state: u16) -> Direction {
    orientation(state).0
}

/// `JigsawBlock.getTopFacing(state)`.
pub(crate) fn top_facing(state: u16) -> Direction {
    orientation(state).1
}

/// An identifier with the default `minecraft:` namespace when it has none.
fn normalize_id(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

/// `BlockStateParser.parseForBlock(lookup, text, true).blockState()`: a block id with optional
/// `[name=value,...]` properties (the others keep their default) and an optional NBT suffix,
/// ignored. `None` when the block, a property or a value is unknown (vanilla throws).
pub(crate) fn parse_state(text: &str) -> Option<u16> {
    let text = text.trim();
    let end = text.find(['[', '{']).unwrap_or(text.len());
    let (name, rest) = text.split_at(end);
    let block = plank_data::blocks::block(&normalize_id(name.trim()))?;
    let mut overrides: Vec<(&str, &str)> = Vec::new();
    if let Some(rest) = rest.strip_prefix('[') {
        let close = rest.find(']')?;
        let tail = rest[close + 1..].trim();
        if !tail.is_empty() && !tail.starts_with('{') {
            return None;
        }
        for pair in rest[..close].split(',') {
            let pair = pair.trim();
            if pair.is_empty() {
                continue;
            }
            let (key, value) = pair.split_once('=')?;
            overrides.push((key.trim(), value.trim()));
        }
    } else if !rest.is_empty() && !rest.starts_with('{') {
        return None;
    }
    block.state_with(&overrides)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_final_states() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let stairs = parse_state(
            "minecraft:cobblestone_stairs[facing=east,half=bottom,shape=straight,waterlogged=false]",
        )
        .unwrap();
        assert_eq!(property(stairs, "facing"), Some("east"));
        let partial = parse_state("minecraft:spruce_stairs[facing=south]").unwrap();
        assert_eq!(property(partial, "facing"), Some("south"));
        assert_eq!(property(partial, "half"), Some("bottom"));
        assert_eq!(
            parse_state("minecraft:air"),
            plank_data::blocks::default_state("minecraft:air")
        );
        assert_eq!(parse_state("minecraft:oak_stairs[nope=1]"), None);
        assert_eq!(parse_state("minecraft:no_such_block"), None);
    }

    #[test]
    fn joint_defaults_follow_the_front_axis() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let up = parse_state("minecraft:jigsaw[orientation=up_north]").unwrap();
        let info = BlockInfo {
            pos: BlockPos::new(0, 0, 0),
            state: up,
            nbt: Some(Compound::new().with("pool", "village/plains/houses")),
        };
        let jigsaw = JigsawBlockInfo::parse(&info).unwrap();
        assert_eq!(jigsaw.joint, JointType::Rollable);
        assert_eq!(jigsaw.pool, "minecraft:village/plains/houses");
        assert_eq!(jigsaw.name, "minecraft:empty");
        assert_eq!(jigsaw.front(), Direction::Up);
        assert_eq!(jigsaw.top(), Direction::North);
    }
}
