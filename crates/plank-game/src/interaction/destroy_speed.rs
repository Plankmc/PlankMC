//! Destroy progress per tick from hardness, tools and attributes (D12, BI §2.5).
//!
//! `BlockBehaviour.getDestroyProgress`: `speed / hardness / (correct ? 30 : 100)`, 0 for
//! unbreakable blocks (hardness −1). The player's speed (`Player.getDestroySpeed`) starts
//! from the held item's `tool` component (the first rule with a speed whose blocks contain the
//! state, else the default mining speed; 1 without the component); above 1 it gains the
//! `mining_efficiency` attribute; the haste/conduit factor multiplies it, then the mining
//! fatigue one ([`crate::living::effects::behaviour::DigSpeedFactors`]); then
//! `block_break_speed` multiplies it, `submerged_mining_speed` too when the eyes are in
//! water, and it is divided by 5 off the ground.

use crate::living::effects::behaviour::DigSpeedFactors;
use plank_data::tags::registry_tag;
use plank_items::components::tool::Tool;
use plank_items::registry::{Blocks, HolderSet};
use plank_items::{ComponentType, ComponentValue, ItemStack};

/// The attributes digging reads, with vanilla's defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MiningAttributes {
    /// `minecraft:mining_efficiency` (0; Efficiency adds `level² + 1`).
    pub mining_efficiency: f32,
    /// `minecraft:block_break_speed` (1).
    pub block_break_speed: f32,
    /// `minecraft:submerged_mining_speed` (0.2).
    pub submerged_mining_speed: f32,
}

impl Default for MiningAttributes {
    fn default() -> Self {
        Self {
            mining_efficiency: 0.0,
            block_break_speed: 1.0,
            submerged_mining_speed: 0.2,
        }
    }
}

impl MiningAttributes {
    /// The defaults plus what the held stack's Efficiency enchantment adds (its attribute
    /// effect: `level² + 1` to `mining_efficiency`). Other attribute sources (item
    /// `attribute_modifiers`, commands) come with the attribute model.
    pub fn with_tool_enchantments(tool: &ItemStack) -> Self {
        let level = plank_items::registry::id_of("minecraft:enchantment", "minecraft:efficiency")
            .map_or(0, |id| crate::loot::eval::enchantment_level(tool, id));
        let mut attributes = Self::default();
        if level > 0 {
            // Levels are at most 255.
            #[allow(clippy::cast_precision_loss)]
            let bonus = (level * level + 1) as f32;
            attributes.mining_efficiency += bonus;
        }
        attributes
    }
}

/// Where the digging player is, for the speed modifiers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DigConditions {
    /// The player's attributes.
    pub attributes: MiningAttributes,
    /// `isEyeInFluid(WATER)`.
    pub eyes_in_water: bool,
    /// `onGround()`.
    pub on_ground: bool,
    /// The effect factors of the player's active effects
    /// ([`crate::living::effects::behaviour::dig_speed_factors`]; both 1 without any).
    pub effect_factors: DigSpeedFactors,
}

impl Default for DigConditions {
    fn default() -> Self {
        Self {
            attributes: MiningAttributes::default(),
            eyes_in_water: false,
            on_ground: true,
            effect_factors: DigSpeedFactors::default(),
        }
    }
}

/// `BlockState.is(HolderSet)`: whether the block of `state` is in `blocks`.
pub fn state_in(state: u16, blocks: &HolderSet<Blocks>) -> bool {
    let Some(id) = plank_data::blocks::block_index(state).and_then(|i| u32::try_from(i).ok())
    else {
        return false;
    };
    match blocks {
        HolderSet::Tag(tag) => {
            registry_tag("minecraft:block", tag.as_str()).is_some_and(|t| t.contains(id))
        }
        HolderSet::Direct(_) => blocks.contains_direct(id),
    }
}

/// The `tool` component of `stack`, if any.
pub fn tool_of(stack: &ItemStack) -> Option<&Tool> {
    match stack.get(ComponentType::TOOL) {
        Some(ComponentValue::Tool(tool)) => Some(tool),
        _ => None,
    }
}

/// `ItemStack.getDestroySpeed`: the speed of the first rule with a speed whose blocks contain
/// the state, else the default mining speed; 1 without a `tool` component.
pub fn tool_speed(stack: &ItemStack, state: u16) -> f32 {
    tool_of(stack).map_or(1.0, |tool| {
        tool.rules
            .iter()
            .find_map(|rule| rule.speed.filter(|_| state_in(state, &rule.blocks)))
            .unwrap_or(tool.default_mining_speed)
    })
}

/// `ItemStack.isCorrectToolForDrops`: the first rule with a drops flag whose blocks contain
/// the state decides; false otherwise.
pub fn is_correct_tool(stack: &ItemStack, state: u16) -> bool {
    tool_of(stack).is_some_and(|tool| {
        tool.rules
            .iter()
            .find_map(|rule| {
                rule.correct_for_drops
                    .filter(|_| state_in(state, &rule.blocks))
            })
            .unwrap_or(false)
    })
}

/// `Player.hasCorrectToolForDrops`: the block does not need the right tool, or the held stack
/// is one.
pub fn has_correct_tool_for_drops(stack: &ItemStack, state: u16) -> bool {
    let requires =
        plank_data::physics::block_of_state(state).is_some_and(|b| b.requires_correct_tool);
    !requires || is_correct_tool(stack, state)
}

/// `Player.getDestroySpeed`.
pub fn player_destroy_speed(stack: &ItemStack, state: u16, conditions: &DigConditions) -> f32 {
    let mut speed = tool_speed(stack, state);
    if speed > 1.0 {
        speed += conditions.attributes.mining_efficiency;
    }
    // Vanilla multiplies by the haste factor and then, separately, by the fatigue one: the
    // two f32 roundings are kept apart.
    speed *= conditions.effect_factors.haste;
    speed *= conditions.effect_factors.fatigue;
    speed *= conditions.attributes.block_break_speed;
    if conditions.eyes_in_water {
        speed *= conditions.attributes.submerged_mining_speed;
    }
    if !conditions.on_ground {
        speed /= 5.0;
    }
    speed
}

/// The block's hardness (`getDestroySpeed`); −1 for unbreakable blocks, 0 for unknown states.
pub fn hardness(state: u16) -> f32 {
    plank_data::physics::block_of_state(state).map_or(0.0, |b| b.destroy_time)
}

/// `BlockState.getDestroyProgress`: the fraction of the block broken per tick.
pub fn destroy_progress(stack: &ItemStack, state: u16, conditions: &DigConditions) -> f32 {
    let hardness = hardness(state);
    // Vanilla compares with exactly −1.
    #[allow(clippy::float_cmp)]
    if hardness == -1.0 {
        return 0.0;
    }
    let divisor = if has_correct_tool_for_drops(stack, state) {
        30.0
    } else {
        100.0
    };
    player_destroy_speed(stack, state, conditions) / hardness / divisor
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_data::blocks::default_state;
    use plank_items::ItemId;

    fn state(name: &str) -> u16 {
        default_state(name).unwrap()
    }

    fn item(name: &str) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).unwrap(), 1)
    }

    /// Ticks to break, the server's way: the first `n` with `progress × n ≥ 1`.
    fn ticks(progress: f32) -> u32 {
        (1..100_000u32)
            .find(|&n| {
                // Tick counts here are small.
                #[allow(clippy::cast_precision_loss)]
                let n = n as f32;
                progress * n >= 1.0
            })
            .expect("never breaks")
    }

    fn assert_close(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-6, "{a} != {b}");
    }

    /// The effect factor (Haste, Conduit Power, Mining Fatigue) multiplies the speed like
    /// vanilla's `Player.getDestroySpeed`.
    #[test]
    fn status_effects_scale_the_destroy_speed() {
        let stone = state("minecraft:stone");
        let hand = ItemStack::EMPTY;
        let base = DigConditions::default();
        let base_progress = destroy_progress(&hand, stone, &base);
        for (factors, label) in [
            (
                DigSpeedFactors {
                    haste: 1.4,
                    fatigue: 1.0,
                },
                "haste",
            ),
            (
                DigSpeedFactors {
                    haste: 1.0,
                    fatigue: 0.3,
                },
                "mining fatigue",
            ),
        ] {
            let factor = factors.haste * factors.fatigue;
            let conditions = DigConditions {
                effect_factors: factors,
                ..base
            };
            let progress = destroy_progress(&hand, stone, &conditions);
            assert_close(progress, base_progress * factor);
            assert_eq!(
                ticks(progress) < ticks(base_progress),
                factor > 1.0,
                "{label} should break {}",
                if factor > 1.0 { "sooner" } else { "later" }
            );
        }
    }

    /// Haste and Mining Fatigue both active multiply in vanilla's order, one f32
    /// multiplication each: `(speed × haste) × fatigue`, never `speed × (haste × fatigue)`,
    /// which rounds one ulp differently here.
    #[test]
    fn haste_then_fatigue_multiply_in_sequence() {
        let stone = state("minecraft:stone");
        let pickaxe = item("minecraft:iron_pickaxe");
        let conditions = DigConditions {
            attributes: MiningAttributes {
                mining_efficiency: 1.0,
                ..MiningAttributes::default()
            },
            effect_factors: DigSpeedFactors {
                haste: 1.2,
                fatigue: 0.3,
            },
            ..DigConditions::default()
        };
        // Iron pickaxe: 6, + 1 efficiency = 7.
        assert_close(tool_speed(&pickaxe, stone), 6.0);
        let speed = player_destroy_speed(&pickaxe, stone, &conditions);
        assert_eq!(speed, 7.0f32 * 1.2f32 * 0.3f32);
        assert_eq!(speed.to_bits(), 0x4021_47af);
        assert_ne!(speed, 7.0f32 * (1.2f32 * 0.3f32));
    }

    #[test]
    fn destroy_speed_table() {
        let ground = DigConditions::default();
        let stone = state("minecraft:stone");
        let hand = ItemStack::EMPTY;

        // Stone (hardness 1.5) by hand: not the right tool, 1 / 1.5 / 100 per tick: 150 ticks
        // (S3: 7.5 s).
        assert_close(destroy_progress(&hand, stone, &ground), 1.0 / 150.0);
        assert_eq!(ticks(destroy_progress(&hand, stone, &ground)), 150);
        assert!(!has_correct_tool_for_drops(&hand, stone));

        // Wooden pickaxe (speed 2, correct): 2 / 1.5 / 30.
        let wooden = item("minecraft:wooden_pickaxe");
        assert!(has_correct_tool_for_drops(&wooden, stone));
        assert_close(destroy_progress(&wooden, stone, &ground), 2.0 / 1.5 / 30.0);
        assert_eq!(ticks(destroy_progress(&wooden, stone, &ground)), 23);

        // Diamond pickaxe (speed 8): 8 / 1.5 / 30, 6 ticks.
        let diamond = item("minecraft:diamond_pickaxe");
        assert_close(tool_speed(&diamond, stone), 8.0);
        assert_eq!(ticks(destroy_progress(&diamond, stone, &ground)), 6);

        // Obsidian (hardness 50) needs a diamond pickaxe: 8 / 50 / 30, 188 ticks; a stone
        // pickaxe is not correct (speed 4, / 100): 1250 ticks.
        let obsidian = state("minecraft:obsidian");
        assert_close(hardness(obsidian), 50.0);
        assert_eq!(ticks(destroy_progress(&diamond, obsidian, &ground)), 188);
        let stone_pickaxe = item("minecraft:stone_pickaxe");
        assert!(!has_correct_tool_for_drops(&stone_pickaxe, obsidian));
        assert_eq!(
            ticks(destroy_progress(&stone_pickaxe, obsidian, &ground)),
            1250
        );

        // Dirt (0.5) by hand drops anyway (no correct tool needed): 1 / 0.5 / 30, 15 ticks;
        // with an iron shovel (speed 6): 3 ticks.
        let dirt = state("minecraft:dirt");
        assert!(has_correct_tool_for_drops(&hand, dirt));
        assert_eq!(ticks(destroy_progress(&hand, dirt, &ground)), 15);
        let shovel = item("minecraft:iron_shovel");
        assert_eq!(ticks(destroy_progress(&shovel, dirt, &ground)), 3);

        // Under water (eyes in water, standing on the bottom): × 0.2; airborne: ÷ 5; both.
        let underwater = DigConditions {
            eyes_in_water: true,
            ..ground
        };
        assert_eq!(ticks(destroy_progress(&diamond, stone, &underwater)), 29);
        let airborne = DigConditions {
            on_ground: false,
            ..ground
        };
        assert_eq!(ticks(destroy_progress(&hand, stone, &airborne)), 750);
        let swimming = DigConditions {
            eyes_in_water: true,
            on_ground: false,
            ..ground
        };
        assert_eq!(ticks(destroy_progress(&diamond, stone, &swimming)), 141);

        // Efficiency V on a diamond pickaxe: 8 + 26 = 34; 1 tick (insta-mine).
        let efficiency = DigConditions {
            attributes: MiningAttributes {
                mining_efficiency: 26.0,
                ..MiningAttributes::default()
            },
            ..ground
        };
        assert!(destroy_progress(&diamond, stone, &efficiency) >= 34.0 / 1.5 / 30.0 - 1e-6);
        // Efficiency only adds to speeds above 1: by hand it changes nothing.
        assert_close(
            destroy_progress(&hand, stone, &efficiency),
            destroy_progress(&hand, stone, &ground),
        );

        // Bedrock never breaks; a torch (hardness 0) breaks at once.
        assert_close(
            destroy_progress(&diamond, state("minecraft:bedrock"), &ground),
            0.0,
        );
        assert!(destroy_progress(&hand, state("minecraft:torch"), &ground).is_infinite());
    }

    #[test]
    fn tool_rules_pick_first_matching_rule() {
        // Swords mine cobwebs fast and correctly; shears are not a tool for stone.
        let sword = item("minecraft:diamond_sword");
        let cobweb = state("minecraft:cobweb");
        assert_close(tool_speed(&sword, cobweb), 15.0);
        assert!(is_correct_tool(&sword, cobweb));
        assert!(!is_correct_tool(
            &item("minecraft:shears"),
            state("minecraft:stone")
        ));
        assert!(tool_of(&sword).is_some_and(|t| !t.can_destroy_blocks_in_creative));
    }
}
