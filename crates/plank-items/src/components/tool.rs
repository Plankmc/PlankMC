//! Tool rules (`tool`) used by digging speed and drops.

use crate::codec::{Result, check_int, check_positive_float};
use crate::record;
use crate::registry::{Blocks, HolderSet};
use crate::wire::{Bool, Float, List, Opt, Same, VarInt};
use crate::wire_record;

fn check_rule(v: &ToolRule) -> Result<()> {
    match v.speed {
        Some(speed) => check_positive_float(speed).map_err(|e| e.at("speed")),
        None => Ok(()),
    }
}

record! {
    /// One rule of a [`Tool`]: blocks it applies to, with a mining speed and/or whether it
    /// is the correct tool for drops.
    pub struct ToolRule {
        /// The blocks.
        pub blocks: HolderSet<Blocks> => req "blocks",
        /// Mining speed on these blocks (positive).
        pub speed: Option<f32> => opt "speed",
        /// Whether the blocks drop their items when mined with this tool.
        pub correct_for_drops: Option<bool> => opt "correct_for_drops",
    }
    check = check_rule;
}
wire_record!(ToolRule {
    blocks: Same,
    speed: Opt<Float>,
    correct_for_drops: Opt<Bool>,
});

fn check_tool(v: &Tool) -> Result<()> {
    check_int(v.damage_per_block, 0, i32::MAX).map_err(|e| e.at("damage_per_block"))
}

record! {
    /// `tool`: mining rules. The first rule matching a block decides its speed and whether it
    /// drops; otherwise `default_mining_speed` applies and drops follow the block.
    pub struct Tool {
        /// The rules, in order.
        pub rules: Vec<ToolRule> => req "rules",
        /// Speed on blocks no rule matches.
        pub default_mining_speed: f32 => def "default_mining_speed" = 1.0,
        /// Durability lost per block mined (non-negative).
        pub damage_per_block: i32 => def "damage_per_block" = 1,
        /// Whether creative players can break blocks with it.
        pub can_destroy_blocks_in_creative: bool => def "can_destroy_blocks_in_creative" = true,
    }
    check = check_tool;
}
wire_record!(Tool {
    rules: List<Same>,
    default_mining_speed: Float,
    damage_per_block: VarInt,
    can_destroy_blocks_in_creative: Bool,
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::Codec;
    use crate::components::deep::tests::round_trip;
    use crate::ops::JsonOps;
    use serde_json::json;

    #[test]
    fn tools_round_trip() {
        let tool = round_trip::<Tool>(&json!({
            "can_destroy_blocks_in_creative": false, "damage_per_block": 2,
            "rules": [
                {"blocks": "minecraft:cobweb", "correct_for_drops": true, "speed": 15.0},
                {"blocks": "#minecraft:sword_instantly_mines", "speed": 3.402_823_5e38},
                {"blocks": ["minecraft:stone", "minecraft:dirt"], "correct_for_drops": false}
            ]
        }));
        assert_eq!(tool.rules.len(), 3);
        assert!(Tool::decode(&JsonOps, &json!({})).is_err());
        assert!(
            Tool::decode(
                &JsonOps,
                &json!({"rules": [{"blocks": "minecraft:stone", "speed": 0.0}]})
            )
            .is_err()
        );
    }
}
