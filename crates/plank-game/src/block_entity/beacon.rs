//! Beacons (`BeaconBlockEntity`): the pyramid, the beam and the powers it gives.
//!
//! # Saved state
//!
//! A beacon saves `primary_effect` and `secondary_effect` (mob-effect identifiers, only the six
//! a beacon accepts survive a load), `Levels` (the pyramid level the last check found), the
//! name and the lock. Everything else (the beam sections, the scan position) is transient and
//! lives in [`BeaconRuntime`], kept per position in
//! [`WorldContext::beacon_beams`](crate::world::WorldContext::beacon_beams).
//!
//! # The tick
//!
//! Each tick the beam is scanned upwards, 10 blocks at a time, from the beacon to the column's
//! `WORLD_SURFACE` height. A block that lets the beam through keeps the last section's height
//! growing; a stained glass (or a beacon) starts a section of its colour, or, next to an
//! existing one, a section of the average colour when the colour differs; a block that damps
//! the light fully (and is not bedrock) clears the scan. When the scan reaches the surface the
//! checking sections replace the beam's, the scan restarts at the bottom and the activation
//! sounds play.
//!
//! Every 80 ticks, while a beam exists, the pyramid is checked: up to four layers of
//! `minecraft:beacon_base_blocks` below the beacon give the level. A level above 0 applies the
//! selected powers to every player in range (duration `(9 + 2 × levels) × 20` ticks, the
//! primary at amplifier 1 when both powers are the same at four levels, the secondary at 0
//! when it differs) and plays the ambient sound.
//!
//! The powers can be set by the beacon menu: [`validate_effects`] is vanilla's check and
//! [`set_effects`] writes the accepted pair into the block entity, plays the power-select
//! sound while a beam exists and leaves the payment to the menu.

use plank_types::BlockPos;

use crate::blocks::families::state;
use crate::entity::events::EntityEvent;
use crate::living::effects::MobEffectInstance;
use crate::living::effects::behaviour::effect_id;
use crate::world::{BlockWorld, Direction, relative};

/// Key of the primary power.
pub const PRIMARY_EFFECT: &str = "primary_effect";
/// Key of the secondary power.
pub const SECONDARY_EFFECT: &str = "secondary_effect";
/// Key of the pyramid level.
pub const LEVELS: &str = "Levels";

/// The powers a beacon accepts, by level: speed and haste, resistance and jump boost,
/// strength, regeneration.
pub const BEACON_EFFECTS: [&[&str]; 4] = [
    &["minecraft:speed", "minecraft:haste"],
    &["minecraft:resistance", "minecraft:jump_boost"],
    &["minecraft:strength"],
    &["minecraft:regeneration"],
];

/// The transient beam state of one beacon (vanilla's fields).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BeaconRuntime {
    /// The finished beam sections.
    pub beam_sections: Vec<BeamSection>,
    /// The sections the running scan has built.
    pub checking_beam_sections: Vec<BeamSection>,
    /// The block the scan reached.
    pub last_check_y: i32,
    /// Whether [`BeaconRuntime::last_check_y`] was initialised for this level.
    pub started: bool,
}

/// One beam section: its colour (ARGB, as vanilla averages it) and its height in blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BeamSection {
    /// The colour.
    pub color: i32,
    /// Its height.
    pub height: i32,
}

impl BeamSection {
    /// A section of `color`, one block tall.
    pub const fn new(color: i32) -> Self {
        Self { color, height: 1 }
    }

    /// `increaseHeight`.
    pub fn increase_height(&mut self) {
        self.height += 1;
    }
}

/// The effects a beacon accepts as ids, in [`BEACON_EFFECTS`] order.
pub fn valid_effects() -> Vec<u32> {
    BEACON_EFFECTS
        .iter()
        .flat_map(|list| list.iter())
        .map(|name| effect_id(name))
        .collect()
}

/// `BeaconBlockEntity.filterEffect`: the effect when a beacon accepts it.
pub fn filter_effect(effect: Option<u32>) -> Option<u32> {
    effect.filter(|id| valid_effects().contains(id))
}

/// The saved effect `key` of `nbt`, filtered like a load does.
pub fn saved_effect(nbt: &plank_nbt::Compound, key: &str) -> Option<u32> {
    let name = nbt.string(key)?;
    let full = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    let registry = plank_data::registry::static_registry("minecraft:mob_effect")?;
    filter_effect(registry.id_of(&full))
}

/// The pyramid level saved in the beacon at `pos` (`Levels`, 0 when absent).
pub fn levels(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    world
        .block_entity(pos)
        .and_then(|entity| entity.nbt.int(LEVELS))
        .unwrap_or(0)
}

/// The primary power saved in the beacon at `pos`, filtered.
pub fn primary_power(world: &dyn BlockWorld, pos: BlockPos) -> Option<u32> {
    world
        .block_entity(pos)
        .and_then(|entity| saved_effect(&entity.nbt, PRIMARY_EFFECT))
}

/// The secondary power saved in the beacon at `pos`, filtered.
pub fn secondary_power(world: &dyn BlockWorld, pos: BlockPos) -> Option<u32> {
    world
        .block_entity(pos)
        .and_then(|entity| saved_effect(&entity.nbt, SECONDARY_EFFECT))
}

/// Whether `stack` may pay for a beacon power (`minecraft:beacon_payment_items`).
pub fn is_payment(stack: &plank_items::ItemStack) -> bool {
    let id = u32::from(stack.item().raw());
    plank_data::tags::registry_tag("minecraft:item", "minecraft:beacon_payment_items")
        .is_some_and(|tag| tag.contains(id))
}

/// `BeaconBlockEntity.getRequiredLevelsFor`: the level an effect needs (the first list that
/// holds it), `i32::MAX` for an effect a beacon never gives.
pub fn required_levels(effect: Option<u32>) -> i32 {
    let Some(effect) = effect else {
        return 0;
    };
    for (index, list) in BEACON_EFFECTS.iter().enumerate() {
        if list.iter().any(|name| effect_id(name) == effect) {
            return i32::try_from(index).map_or(i32::MAX, |index| index + 1);
        }
    }
    i32::MAX
}

/// `BeaconBlockEntity.validateEffects`.
pub fn validate_effects(
    first_power: Option<u32>,
    second_power: Option<u32>,
    pyramid_level: i32,
) -> bool {
    if second_power.is_some() && pyramid_level < 4 {
        return false;
    }
    let (first_requirement, second_requirement) =
        (required_levels(first_power), required_levels(second_power));
    if first_requirement > pyramid_level || second_requirement > pyramid_level {
        return false;
    }
    if first_requirement >= 4 {
        return false;
    }
    second_requirement == 0 || second_requirement >= 4 || first_power == second_power
}

/// The menu's effect selection (`ContainerData.set` 1 and 2 and the payment it consumed):
/// stores the pair when [`validate_effects`] accepts it against the saved level, and plays the
/// power-select sound while a beam exists. Returns whether it was accepted; the caller
/// consumes the payment item.
pub fn set_effects(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    primary: Option<u32>,
    secondary: Option<u32>,
) -> bool {
    let Some(nbt) = world.block_entity(pos).map(|entity| entity.nbt.clone()) else {
        return false;
    };
    let levels = nbt.int(LEVELS).unwrap_or(0);
    let primary = filter_effect(primary);
    let secondary = filter_effect(secondary);
    if !validate_effects(primary, secondary, levels) {
        return false;
    }
    let beam = world
        .context_ref()
        .beacon_beams
        .get(&pos)
        .is_some_and(|runtime| !runtime.beam_sections.is_empty());
    let registry = plank_data::registry::static_registry("minecraft:mob_effect");
    let mut write = |key: &str, effect: Option<u32>| {
        let name = effect
            .and_then(|id| registry.and_then(|r| r.entry(id)))
            .map(str::to_owned);
        if let Some(entity) = world.block_entity_mut(pos) {
            match name {
                Some(name) => {
                    entity.nbt.insert(key, name);
                }
                None => {
                    entity.nbt.remove(key);
                }
            }
        }
    };
    write(PRIMARY_EFFECT, primary);
    write(SECONDARY_EFFECT, secondary);
    drop(write);
    if beam {
        play_sound(world, pos, "minecraft:block.beacon.power_select");
    }
    true
}

/// The beacon tick: see the module documentation.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    if state::name(world.state(pos)) != "minecraft:beacon" {
        return;
    }
    let Some(nbt) = world.block_entity(pos).map(|entity| entity.nbt.clone()) else {
        return;
    };
    let now = world.game_time();
    let mut runtime = world
        .context()
        .beacon_beams
        .remove(&pos)
        .unwrap_or_default();
    if !runtime.started {
        runtime.last_check_y = world.min_y() - 1;
        runtime.started = true;
    }
    let previous_levels = nbt.int(LEVELS).unwrap_or(0);
    let mut levels = previous_levels;
    scan(world.as_dyn(), pos, &mut runtime);
    if now % 80 == 0 {
        if !runtime.beam_sections.is_empty() {
            levels = update_base(world.as_dyn(), pos);
        }
        if levels > 0 && !runtime.beam_sections.is_empty() {
            apply_effects(
                world,
                pos,
                levels,
                saved_effect(&nbt, PRIMARY_EFFECT),
                saved_effect(&nbt, SECONDARY_EFFECT),
                nbt.double("Paper.Range").filter(|range| *range >= 0.0),
            );
            play_sound(world, pos, "minecraft:block.beacon.ambient");
        }
    }
    let height = column_height(world.as_dyn(), pos.x, pos.z);
    if runtime.last_check_y >= height {
        runtime.last_check_y = world.min_y() - 1;
        let was_active = previous_levels > 0;
        runtime
            .beam_sections
            .clone_from(&runtime.checking_beam_sections);
        let is_active = levels > 0;
        if !was_active && is_active {
            play_sound(world, pos, "minecraft:block.beacon.activate");
            construct_beacon(world, pos, levels);
        } else if was_active && !is_active {
            play_sound(world, pos, "minecraft:block.beacon.deactivate");
        }
    }
    if levels != previous_levels
        && let Some(entity) = world.block_entity_quiet_mut(pos)
    {
        entity.nbt.insert(LEVELS, levels);
    }
    world.context().beacon_beams.insert(pos, runtime);
}

/// `BeaconBlockEntity.setRemoved` of the beacon `entity` taken from `pos`: its beam goes, and
/// a lit one with a beam sounds its deactivation (Paper asks for both).
pub fn set_removed(world: &mut dyn BlockWorld, pos: BlockPos, entity: &plank_world::BlockEntity) {
    let beam = world
        .context()
        .beacon_beams
        .remove(&pos)
        .is_some_and(|runtime| !runtime.beam_sections.is_empty());
    if beam && entity.nbt.int(LEVELS).unwrap_or(0) > 0 {
        play_sound(world, pos, "minecraft:block.beacon.deactivate");
    }
}

/// The surface height of the column of `(x, z)` (`Level.getHeight(WORLD_SURFACE, x, z)`).
fn column_height(world: &dyn BlockWorld, x: i32, z: i32) -> i32 {
    crate::village::siege::height(world, x, z)
}

/// `BeaconBlockEntity.tick`'s beam scan: up to ten blocks, from the scan position to the
/// column's surface.
fn scan(world: &dyn BlockWorld, pos: BlockPos, runtime: &mut BeaconRuntime) {
    let y = pos.y;
    let mut check_pos;
    if runtime.last_check_y < y {
        check_pos = pos;
        runtime.checking_beam_sections = Vec::new();
        runtime.last_check_y = y - 1;
    } else {
        check_pos = BlockPos::new(pos.x, runtime.last_check_y + 1, pos.z);
    }
    let last_set_block = column_height(world, pos.x, pos.z);
    let mut i = 0;
    while i < 10 && check_pos.y <= last_set_block {
        let block_state = world.state(check_pos);
        if let Some(color) = beam_color(block_state) {
            if runtime.checking_beam_sections.len() <= 1 {
                runtime.checking_beam_sections.push(BeamSection::new(color));
            } else if let Some(section) = runtime.checking_beam_sections.last_mut() {
                if color == section.color {
                    section.increase_height();
                } else {
                    let average = BeamSection::new(argb_average(section.color, color));
                    runtime.checking_beam_sections.push(average);
                }
            }
        } else {
            let dampens = i32::from(plank_data::light::dampening(block_state)) >= 15
                && state::name(block_state) != "minecraft:bedrock";
            match runtime.checking_beam_sections.last_mut() {
                Some(section) if !dampens => section.increase_height(),
                _ => {
                    runtime.checking_beam_sections.clear();
                    runtime.last_check_y = last_set_block;
                    break;
                }
            }
        }
        check_pos = relative(check_pos, Direction::Up);
        runtime.last_check_y += 1;
        i += 1;
    }
}

/// The beam colour of a block state: `BeaconBeamBlock.getColor().getTextureDiffuseColor()`,
/// for the beacon (white) and the stained glass and panes.
pub fn beam_color(state: u16) -> Option<i32> {
    let name = state::name(state);
    if name == "minecraft:beacon" {
        return Some(dye_texture_color("white"));
    }
    let color = name
        .strip_prefix("minecraft:")?
        .strip_suffix("_stained_glass_pane")
        .or_else(|| {
            name.strip_prefix("minecraft:")?
                .strip_suffix("_stained_glass")
        })?;
    Some(dye_texture_color(color))
}

/// `DyeColor.getTextureDiffuseColor` of the dye named `color` (RGB, as vanilla stores it).
fn dye_texture_color(color: &str) -> i32 {
    use plank_items::components::scalar::DyeColor;
    // `DyeColor.getTextureDiffuseColor` (RGB), by dye ordinal.
    const TEXTURE_DIFFUSE: [i32; 16] = [
        0xF9_FFFE, 0xF9_801D, 0xC7_4EBD, 0x3A_B3DA, 0xFE_D83D, 0x80_C71F, 0xF3_8BAA, 0x47_4F52,
        0x9D_9D97, 0x16_9C9C, 0x89_32B8, 0x3C_44AA, 0x83_5432, 0x5E_7C16, 0xB0_2E26, 0x1D_1D21,
    ];
    DyeColor::ALL
        .iter()
        .position(|dye| dye.name() == color)
        .and_then(|index| TEXTURE_DIFFUSE.get(index))
        .copied()
        .unwrap_or(TEXTURE_DIFFUSE[0])
}

/// `ARGB.average`: each channel averaged with integer division.
pub fn argb_average(lhs: i32, rhs: i32) -> i32 {
    let channel = |shift: u32| {
        let a = (lhs >> shift) & 0xFF;
        let b = (rhs >> shift) & 0xFF;
        a.midpoint(b)
    };
    (channel(24) << 24) | (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

/// `BeaconBlockEntity.updateBase`: the pyramid level (0 to 4).
pub fn update_base(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    let mut levels = 0;
    for step in 1..=4 {
        let ly = pos.y - step;
        if ly < world.min_y() {
            break;
        }
        let mut ok = true;
        'layer: for lx in pos.x - step..=pos.x + step {
            for lz in pos.z - step..=pos.z + step {
                if !state::in_static_tag(
                    world.state(BlockPos::new(lx, ly, lz)),
                    "minecraft:beacon_base_blocks",
                ) {
                    ok = false;
                    break 'layer;
                }
            }
        }
        if !ok {
            break;
        }
        levels = step;
    }
    levels
}

/// `BeaconBlockEntity.applyEffects`, with Paper's custom range when `range` is set.
fn apply_effects(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    levels: i32,
    primary: Option<u32>,
    secondary: Option<u32>,
    range: Option<f64>,
) {
    let Some(primary) = primary else {
        return;
    };
    let range = range.unwrap_or_else(|| f64::from(levels) * 10.0 + 10.0);
    let base_amp = i32::from(levels >= 4 && Some(primary) == secondary);
    let duration = (9 + levels * 2) * 20;
    let box_ = beacon_box(world.as_dyn(), pos, range);
    let players: Vec<i32> = world
        .players()
        .iter()
        .filter(|player| !player.spectator && intersects(&player.bounding_box, &box_))
        .map(|player| player.entity_id)
        .collect();
    for player in &players {
        queue_effect(
            world,
            *player,
            MobEffectInstance::with_flags(primary, duration, base_amp, true, true),
        );
    }
    if levels >= 4
        && Some(primary) != secondary
        && let Some(secondary) = secondary
    {
        for player in &players {
            queue_effect(
                world,
                *player,
                MobEffectInstance::with_flags(secondary, duration, 0, true, true),
            );
        }
    }
}

/// The box effects reach: `new AABB(pos).inflate(range).expandTowards(0, height, 0)`.
fn beacon_box(world: &dyn BlockWorld, pos: BlockPos, range: f64) -> [f64; 6] {
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    [
        x - range,
        y - range,
        z - range,
        x + 1.0 + range,
        y + 1.0 + range + f64::from(world.height()),
        z + 1.0 + range,
    ]
}

/// Whether two boxes intersect.
pub fn intersects(a: &[f64; 6], b: &[f64; 6]) -> bool {
    a[0] < b[3] && b[0] < a[3] && a[1] < b[4] && b[1] < a[4] && a[2] < b[5] && b[2] < a[5]
}

/// Queues `MobEffectInstance` for player `target` like `player.addEffect`.
fn queue_effect(world: &mut dyn BlockWorld, target: i32, effect: MobEffectInstance) {
    world
        .context()
        .events
        .entities
        .push(EntityEvent::PlayerEffect { target, effect });
}

/// `CriteriaTriggers.CONSTRUCT_BEACON.trigger` for the players around a beacon that just became
/// active.
fn construct_beacon(world: &mut dyn BlockWorld, pos: BlockPos, levels: i32) {
    let area = [
        f64::from(pos.x) - 10.0,
        f64::from(pos.y - 4) - 5.0,
        f64::from(pos.z) - 10.0,
        f64::from(pos.x) + 10.0,
        f64::from(pos.y) + 5.0,
        f64::from(pos.z) + 10.0,
    ];
    let players: Vec<i32> = world
        .players()
        .iter()
        .filter(|player| intersects(&player.bounding_box, &area))
        .map(|player| player.entity_id)
        .collect();
    for player in players {
        world.context().award.trigger_beacon(player, levels);
    }
}

/// `BeaconBlockEntity.playSound`: the block sound at the beacon, queued in the entity outbox
/// so it keeps its order with the effects the same tick gives.
pub fn play_sound(world: &mut dyn BlockWorld, pos: BlockPos, sound: &str) {
    let Some(sound) = crate::blocks::sign::sound_id(sound) else {
        return;
    };
    world.context().events.entities.push(EntityEvent::Sound {
        sound,
        source: crate::world::events::SoundSource::Blocks,
        pos: plank_types::Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        ),
        volume: 1.0,
        pitch: 1.0,
        except: None,
    });
}

#[cfg(test)]
mod tests;
