//! Shared mob placement gates (M11b design §4).
//!
//! The functions are neutral seams until package PL supplies the registry-backed rules.

use plank_types::{BlockPos, ChunkPos};
use plank_world::HeightmapKind;

use super::super::{Entity, EntityKind};
use super::species::Species;
use crate::entity::index::IndexEntry;
use crate::entity::physics::collide::no_collision;
use crate::entity::physics::shapes::CollisionContext;
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::light;

/// Vanilla's four spawn placement types.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Placement {
    /// No position restriction, and the default for a type with no registration.
    #[default]
    NoRestrictions,
    /// The candidate and its fluid must be water.
    InWater,
    /// The candidate and its fluid must be lava.
    InLava,
    /// A valid floor and two empty blocks.
    OnGround,
}

/// The registered placement type of `type_id` (`SpawnPlacements`, the same table in both
/// versions apart from the frostbite's 26.4 registration). A type with no registration -
/// the allay, the bee, the copper golem, the piglin brute, the sniffer, the tadpole and
/// the zombie nautilus among mobs - reads the default `NoRestrictions`, as do the
/// registered evoker, fox, illusioner, panda, phantom, shulker, trader llama, vex,
/// vindicator and warden.
pub fn placement_for(type_id: i32) -> Placement {
    match crate::entity::types::type_name(type_id) {
        Some(
            "minecraft:axolotl"
            | "minecraft:cod"
            | "minecraft:dolphin"
            | "minecraft:drowned"
            | "minecraft:elder_guardian"
            | "minecraft:glow_squid"
            | "minecraft:guardian"
            | "minecraft:nautilus"
            | "minecraft:pufferfish"
            | "minecraft:salmon"
            | "minecraft:squid"
            | "minecraft:tropical_fish",
        ) => Placement::InWater,
        Some("minecraft:strider") => Placement::InLava,
        Some(
            "minecraft:armadillo"
            | "minecraft:bat"
            | "minecraft:blaze"
            | "minecraft:bogged"
            | "minecraft:breeze"
            | "minecraft:camel"
            | "minecraft:camel_husk"
            | "minecraft:cat"
            | "minecraft:cave_spider"
            | "minecraft:chicken"
            | "minecraft:cow"
            | "minecraft:creaking"
            | "minecraft:creeper"
            | "minecraft:donkey"
            | "minecraft:ender_dragon"
            | "minecraft:enderman"
            | "minecraft:endermite"
            | "minecraft:frog"
            | "minecraft:frostbite"
            | "minecraft:ghast"
            | "minecraft:giant"
            | "minecraft:goat"
            | "minecraft:happy_ghast"
            | "minecraft:hoglin"
            | "minecraft:horse"
            | "minecraft:husk"
            | "minecraft:iron_golem"
            | "minecraft:llama"
            | "minecraft:magma_cube"
            | "minecraft:mooshroom"
            | "minecraft:mule"
            | "minecraft:ocelot"
            | "minecraft:parched"
            | "minecraft:parrot"
            | "minecraft:pig"
            | "minecraft:piglin"
            | "minecraft:pillager"
            | "minecraft:polar_bear"
            | "minecraft:rabbit"
            | "minecraft:ravager"
            | "minecraft:sheep"
            | "minecraft:silverfish"
            | "minecraft:skeleton"
            | "minecraft:skeleton_horse"
            | "minecraft:slime"
            | "minecraft:snow_golem"
            | "minecraft:spider"
            | "minecraft:stray"
            | "minecraft:sulfur_cube"
            | "minecraft:turtle"
            | "minecraft:villager"
            | "minecraft:wandering_trader"
            | "minecraft:witch"
            | "minecraft:wither"
            | "minecraft:wither_skeleton"
            | "minecraft:wolf"
            | "minecraft:zoglin"
            | "minecraft:zombie"
            | "minecraft:zombie_horse"
            | "minecraft:zombie_villager"
            | "minecraft:zombified_piglin",
        ) => Placement::OnGround,
        _ => Placement::NoRestrictions,
    }
}

/// The heightmap a type's natural candidates start from: `MOTION_BLOCKING` for the two
/// registrations that use it (the ocelot and the parrot), `MOTION_BLOCKING_NO_LEAVES` for
/// every other type, registered or not (the water placements included).
pub fn heightmap_for(type_id: i32, _placement: Placement) -> HeightmapKind {
    match crate::entity::types::type_name(type_id) {
        Some("minecraft:ocelot" | "minecraft:parrot") => HeightmapKind::MotionBlocking,
        _ => HeightmapKind::MotionBlockingNoLeaves,
    }
}

/// The placement-type position gate.
pub fn check_position(
    world: &dyn BlockWorld,
    type_id: i32,
    placement: Placement,
    pos: BlockPos,
) -> bool {
    match placement {
        Placement::NoRestrictions => true,
        Placement::InWater => {
            let fluid = crate::fluids::state::fluid_state(world.state(pos));
            let above_pos = BlockPos::new(pos.x, pos.y + 1, pos.z);
            let above = world.state(above_pos);
            fluid.is_water() && !crate::redstone::signal::is_conductor(world, above, above_pos)
        }
        Placement::InLava => crate::fluids::state::fluid_state(world.state(pos)).is_lava(),
        Placement::OnGround => super::kinds::zombie::spawn_position_ok(world, type_id, pos),
    }
}

/// Whether the type-rule gate applies to `species`: every typed species except an
/// unimplemented kind of the M11d/M11e families, which keeps the pre-seam generic path (no
/// rule call, so its generation draws do not change) until its codec is enabled.
pub fn has_type_rule(species: &Species) -> bool {
    if matches!(species, Species::Generic) {
        return false;
    }
    species.has_runtime_codec() || !super::kinds::is_pre_codec(species)
}

/// The registered type-specific spawn rule. `l` is the level random.
pub fn check_type_rule(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: SpawnReason,
    pos: BlockPos,
    l: &mut dyn RandomSource,
) -> bool {
    let species = Species::for_type(type_id);
    match species {
        // 26.4: `Monster.checkColdVariantSpawnRules` (SpawnPlacements of frostbite).
        Species::Frostbite(_) => cold_variant_rule(world, type_id, reason, pos, l),
        Species::Zombie(_)
        | Species::Husk(_)
        | Species::Skeleton(_)
        | Species::Creeper(_)
        | Species::Spider(_)
        | Species::CaveSpider(_)
        | Species::Enderman(_)
        | Species::Witch(_) => monster_rule(world, type_id, reason, pos, l),
        // ES: `Slime.checkSlimeSpawnRules`.
        Species::Slime(_) => super::kinds::slime::check_spawn_rules(world, type_id, reason, pos, l),
        Species::Generic => false,
        // `Mob.checkMobSpawnRules`: the dragon has no hook table of its own to ask.
        Species::EnderDragon(_) => {
            super::kinds::blaze::mob_spawn_floor(world, type_id, reason, pos)
        }
        Species::Cow(_) | Species::Chicken(_) | Species::Pig(_) | Species::Sheep(_) => {
            animal_rule(world, reason, pos)
        }
        Species::Armadillo(_) => armadillo_rule(world, pos),
        Species::Bat(_) => super::kinds::bat::check_spawn_rules(world, type_id, reason, pos, l),
        Species::GlowSquid(_) => glow_squid_rule(world, pos),
        Species::Squid(_) | Species::Cod(_) | Species::Salmon(_) | Species::Pufferfish(_) => {
            surface_water_rule(world, pos)
        }
        Species::TropicalFish(_) => tropical_fish_rule(world, pos),
        // M11c1 SK: each new kind's rule in its kind file.
        species => super::kinds::check_spawn_rules(&species, world, type_id, reason, pos, l),
    }
}

/// The constructed mob's spawn rule. `l` is the level random.
pub fn check_mob_rule(
    world: &dyn BlockWorld,
    mob: &Entity,
    reason: SpawnReason,
    l: &mut dyn RandomSource,
) -> bool {
    let EntityKind::Mob(mob_state) = &mob.kind else {
        return false;
    };
    match &mob_state.species {
        Species::Cow(_)
        | Species::Chicken(_)
        | Species::Pig(_)
        | Species::Sheep(_) => animal_rule(world, reason, mob.base.block_pos()),
        Species::Generic => false,
        // ZF: `PathfinderMob.checkSpawnRules`, a walk target value of at least 0 at the mob's
        // block: a `Monster`'s `0.5 − light`, the giant's `light − 0.5`.
        // IP: the vindicator and the ravager are `Monster`s too (the pillager's walk target
        // value is always 0); NF: the blaze.
        Species::Drowned(_)
        | Species::ZombieVillager(_)
        | Species::ZombifiedPiglin(_)
        | Species::Vindicator(_)
        | Species::Ravager(_)
        | Species::Blaze(_)
        // M11c2 BR and WS: `Monster.getWalkTargetValue`.
        | Species::Breeze(_)
        | Species::Wither(_) => {
            -crate::entity::ai::random_pos::light_cost(world, mob.base.block_pos()) >= 0.0
        }
        // M11c2 WD: the warden's own `getWalkTargetValue` is always 0 (so the rule holds
        // whenever the floor does).
        Species::Warden(_) => true,
        Species::Giant(_) => {
            crate::entity::ai::random_pos::light_cost(world, mob.base.block_pos()) >= 0.0
        }
        // M11d RB: `PathfinderMob.checkSpawnRules`: the rabbit's walk target value.
        Species::Rabbit(_) => {
            super::kinds::rabbit::check_mob_spawn_rules(world, mob.base.block_pos())
        }
        // M11d PN: `PathfinderMob.checkSpawnRules`: the panda's walk target value.
        Species::Panda(_) => {
            super::kinds::panda::check_mob_spawn_rules(world, mob.base.block_pos())
        }
        // `Animal.getWalkTargetValue`: the ground of both may be no grass.
        Species::Armadillo(_) | Species::Parrot(_) => {
            super::kinds::parrot::check_mob_spawn_rules(world, mob.base.block_pos())
        }
        // M11d DM: `MushroomCow.getWalkTargetValue` (mycelium 10, else the light cost).
        Species::Mooshroom(_) => {
            super::kinds::mooshroom::check_mob_spawn_rules(world, mob.base.block_pos())
        }
        // M11d/M11e SK: an opaque kind of a reserved family has no goals or codec yet, so a
        // standard spawner must not create it (a custom spawner bypasses this rule in its
        // caller).
        species if super::kinds::is_pre_codec(species) => false,
        _ => {
            let _ = (reason, l);
            true
        }
    }
}

/// `LevelReader.isUnobstructed(entity)` for the box `aabb`: nothing collides with it and no
/// player, mob, falling block or primed TNT stands in it.
pub(crate) fn is_unobstructed(world: &dyn BlockWorld, aabb: &plank_data::shapes::Aabb) -> bool {
    if !no_collision(world, aabb, &CollisionContext::empty()) {
        return false;
    }
    let entities = &world.context_ref().entities;
    !entities
        .query(aabb, |_| true)
        .into_iter()
        .any(|entry| match entry {
            IndexEntry::Player(_) => true,
            IndexEntry::Entity(id) => entities.get(id).is_some_and(|entity| {
                entity.base.is_alive()
                    && matches!(
                        entity.kind,
                        EntityKind::Mob(_) | EntityKind::FallingBlock(_) | EntityKind::PrimedTnt(_)
                    )
            }),
        })
}

/// Whether the type's `checkSpawnObstruction` override drops the default liquid test and
/// asks only for an unobstructed box: the water animals and the schooling fish, the
/// ageable water creatures (squid, glow squid, dolphin), the nautiluses, the axolotl, the
/// guardians, the strider and the drowned. Every other mob keeps the default test.
fn skips_liquid_test(type_id: i32) -> bool {
    matches!(
        crate::entity::types::type_name(type_id),
        Some(
            "minecraft:squid"
                | "minecraft:glow_squid"
                | "minecraft:cod"
                | "minecraft:salmon"
                | "minecraft:pufferfish"
                | "minecraft:tropical_fish"
                | "minecraft:dolphin"
                | "minecraft:axolotl"
                | "minecraft:nautilus"
                | "minecraft:zombie_nautilus"
                | "minecraft:guardian"
                | "minecraft:elder_guardian"
                | "minecraft:strider"
                | "minecraft:drowned"
        )
    )
}

/// The ocelot's part of its obstruction override beyond the box: at or above sea level
/// with a grass block or leaves directly under it.
fn ocelot_ground_ok(world: &dyn BlockWorld, mob: &Entity) -> bool {
    let pos = mob.base.block_pos();
    if pos.y < world.context_ref().environment.sea_level {
        return false;
    }
    let below_pos = BlockPos::new(pos.x, pos.y - 1, pos.z);
    let below = world.state(below_pos);
    crate::blocks::families::state::name(below) == "minecraft:grass_block"
        || crate::blocks::families::state::in_static_tag(below, "minecraft:leaves")
}

/// The constructed mob's collision/obstruction gate.
pub fn check_obstruction(world: &dyn BlockWorld, mob: &Entity) -> bool {
    let aabb = mob.base.bounding_box();
    // M11c1 IP: `Ravager.checkSpawnObstruction` only refuses liquid.
    if crate::entity::types::type_name(mob.base.type_id) == Some("minecraft:ravager") {
        return !contains_liquid(world, &aabb);
    }
    // M11d/M11e IG: `IronGolem.checkSpawnObstruction` (a standable floor, three empty
    // blocks, then the unobstructed box) replaces the liquid test.
    if matches!(
        &mob.kind,
        EntityKind::Mob(state) if matches!(state.species, Species::IronGolem(_))
    ) {
        return super::kinds::iron_golem::check_spawn_obstruction(world, mob);
    }
    // The ocelot's own override: the default test plus its ground rule.
    if crate::entity::types::type_name(mob.base.type_id) == Some("minecraft:ocelot") {
        return is_unobstructed(world, &aabb)
            && !contains_liquid(world, &aabb)
            && ocelot_ground_ok(world, mob);
    }
    if !is_unobstructed(world, &aabb) {
        return false;
    }
    // The default `Mob.checkSpawnObstruction`: no liquid in the box and unobstructed, for
    // every mob whose override does not drop the liquid test.
    skips_liquid_test(mob.base.type_id) || !contains_liquid(world, &aabb)
}

/// `Mob.checkSpawnObstruction` in a generation region (`WorldGenRegion`): such a region sees
/// no entities, so `isUnobstructed` holds; the mob's own override and the default liquid test
/// remain. Block collision was already checked before the mob was created.
pub fn check_spawn_obstruction_in_generation(world: &dyn BlockWorld, mob: &Entity) -> bool {
    let aabb = mob.base.bounding_box();
    if crate::entity::types::type_name(mob.base.type_id) == Some("minecraft:ravager") {
        return !contains_liquid(world, &aabb);
    }
    if matches!(
        &mob.kind,
        EntityKind::Mob(state) if matches!(state.species, Species::IronGolem(_))
    ) {
        return super::kinds::iron_golem::check_spawn_obstruction(world, mob);
    }
    if crate::entity::types::type_name(mob.base.type_id) == Some("minecraft:ocelot") {
        return !contains_liquid(world, &aabb) && ocelot_ground_ok(world, mob);
    }
    skips_liquid_test(mob.base.type_id) || !contains_liquid(world, &aabb)
}

/// The placement-adjusted top candidate for a column (`NaturalSpawner.getTopNonCollidingPos`):
/// the first free block above the type's heightmap (`MOTION_BLOCKING` for the ocelot and
/// the parrot, `MOTION_BLOCKING_NO_LEAVES` otherwise); under a ceiling, the floor of the first air pocket
/// below the heightmap's top; then the placement's adjustment (on ground: one block down when
/// the block below is passable on land, such as thin snow or a carpet).
pub fn top_position(
    world: &dyn BlockWorld,
    type_id: i32,
    placement: Placement,
    x: i32,
    z: i32,
) -> BlockPos {
    if !world
        .world_border()
        .is_within_bounds(f64::from(x), f64::from(z))
    {
        return BlockPos::new(x, world.context_ref().environment.sea_level + 1, z);
    }
    let Some(chunk) = world.chunk_at(ChunkPos::new(x >> 4, z >> 4)) else {
        return BlockPos::new(x, world.min_y(), z);
    };
    let kind = heightmap_for(type_id, placement);
    #[allow(clippy::cast_sign_loss)]
    let index = ((x & 15) | ((z & 15) << 4)) as usize;
    let stored = match chunk.heightmaps().get(kind) {
        Some(map) if !chunk.heightmaps_stale() => map.get(index),
        _ => chunk.primed_heightmap(kind).get(index),
    };
    let mut pos = BlockPos::new(x, chunk.min_y() + i32::try_from(stored).unwrap_or(0), z);
    let ceiling =
        crate::environment::attributes::dimension(world.context_ref().environment.dimension)
            .is_some_and(|dimension| dimension.has_ceiling);
    if ceiling {
        let air = |world: &dyn BlockWorld, pos: BlockPos| {
            crate::blocks::families::state::is_air(world.state(pos))
        };
        loop {
            pos = BlockPos::new(pos.x, pos.y - 1, pos.z);
            if air(world, pos) || pos.y < world.min_y() - 1 {
                break;
            }
        }
        loop {
            pos = BlockPos::new(pos.x, pos.y - 1, pos.z);
            if !air(world, pos) || pos.y <= world.min_y() {
                break;
            }
        }
    }
    if placement == Placement::OnGround {
        let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
        if crate::entity::ai::path::types::is_pathfindable(
            world.state(below),
            crate::entity::ai::path::types::PathMode::Land,
        ) {
            return below;
        }
    }
    pos
}

/// `EntitySpawnReason.isSpawner`: spawners skip the floor and sky checks.
const fn is_spawner(reason: SpawnReason) -> bool {
    matches!(reason, SpawnReason::Spawner | SpawnReason::TrialSpawner)
}

/// `EntitySpawnReason.ignoresLightRequirements`: only trial spawners ignore light.
const fn ignores_light(reason: SpawnReason) -> bool {
    matches!(reason, SpawnReason::TrialSpawner)
}

/// `Monster.checkColdVariantSpawnRules`: the monster rule, then (not for a spawner) true in a
/// `#spawns_cold_variants_underground` biome or under the open sky counted above any powder
/// snow.
pub(crate) fn cold_variant_rule(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: SpawnReason,
    pos: BlockPos,
    l: &mut dyn RandomSource,
) -> bool {
    let can_spawn = monster_rule(world, type_id, reason, pos, l);
    let biome = crate::environment::biome_zoom::biome_at(world, pos);
    if plank_data::tags::registry_tag(
        "minecraft:worldgen/biome",
        "minecraft:spawns_cold_variants_underground",
    )
    .is_some_and(|tag| tag.contains(biome))
    {
        return can_spawn;
    }
    let mut sky = pos;
    loop {
        sky = BlockPos::new(sky.x, sky.y + 1, sky.z);
        if crate::blocks::families::state::name(world.state(sky)) != "minecraft:powder_snow" {
            break;
        }
    }
    can_spawn
        && (is_spawner(reason)
            || crate::entity::ai::goal::movement::can_see_sky(
                world,
                BlockPos::new(sky.x, sky.y - 1, sky.z),
            ))
}

pub(crate) fn monster_rule(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: SpawnReason,
    pos: BlockPos,
    l: &mut dyn RandomSource,
) -> bool {
    if world.context_ref().environment.difficulty == 0 {
        return false;
    }
    if !ignores_light(reason) && !dark_enough(world, pos, l) {
        return false;
    }
    if is_spawner(reason) {
        return true;
    }
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    if !super::kinds::zombie::valid_spawn_floor(world.state(below), type_id) {
        return false;
    }
    crate::entity::types::type_name(type_id) != Some("minecraft:husk")
        || light::sky_light(world, pos) >= 15
}

/// `Monster.isDarkEnoughToSpawn` (its `L` draws).
pub(crate) fn dark_enough(world: &dyn BlockWorld, pos: BlockPos, l: &mut dyn RandomSource) -> bool {
    let sky = light::sky_light(world, pos);
    if sky > l.next_int_bounded(32) {
        return false;
    }
    let environment = world.context_ref().environment;
    let (block_limit, fixed_level) = match environment.dimension {
        "minecraft:the_nether" => (15, Some(7)),
        "minecraft:the_end" => (0, Some(15)),
        _ => (0, None),
    };
    if block_limit < 15 && light::block_light(world, pos) > block_limit {
        return false;
    }
    let brightness = if environment.thundering {
        light::raw_brightness(world, pos, 10)
    } else {
        light::max_local_raw_brightness(world, pos)
    };
    let test = fixed_level.unwrap_or_else(|| l.next_int_bounded(8));
    brightness <= test
}

pub(crate) fn animal_rule(world: &dyn BlockWorld, reason: SpawnReason, pos: BlockPos) -> bool {
    let below = world.state(BlockPos::new(pos.x, pos.y - 1, pos.z));
    crate::blocks::families::state::in_static_tag(below, "minecraft:animals_spawnable_on")
        // `isBrightEnoughToSpawn`: the raw brightness without the sky darkening.
        && (ignores_light(reason) || light::raw_brightness(world, pos, 0) > 8)
}

/// `Armadillo.checkArmadilloSpawnRules`: its own ground (grass, and the badlands' red sand,
/// terracotta and coarse dirt), and bright enough whatever the reason: a trial spawner
/// does not lift the light rule as it does for the other animals.
fn armadillo_rule(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let below = world.state(BlockPos::new(pos.x, pos.y - 1, pos.z));
    crate::blocks::families::state::in_static_tag(below, "minecraft:armadillo_spawnable_on")
        && light::raw_brightness(world, pos, 0) > 8
}

/// `WaterAnimal.checkSurfaceWaterAnimalSpawnRules` (and `AgeableWaterCreature`'s): from 13
/// below the sea level up to it, water fluid below and a plain water block above (not the
/// candidate itself).
fn surface_water_rule(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let sea = world.context_ref().environment.sea_level;
    pos.y >= sea - 13 && pos.y <= sea && water_below_and_above(world, pos)
}

/// Water (the fluid) below `pos` and a plain water block above it.
fn water_below_and_above(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    crate::fluids::state::fluid_state(world.state(BlockPos::new(pos.x, pos.y - 1, pos.z)))
        .is_water()
        && is_water_block(world.state(BlockPos::new(pos.x, pos.y + 1, pos.z)))
}

/// `TropicalFish.checkTropicalFishSpawnRules`: water below and above, and either a biome of
/// `#allows_tropical_fish_spawns_at_any_height` or the surface water rule.
fn tropical_fish_rule(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    if !water_below_and_above(world, pos) {
        return false;
    }
    let biome = crate::environment::biome_zoom::biome_at(world, pos);
    let any_height = plank_data::tags::registry_tag(
        "minecraft:worldgen/biome",
        "minecraft:allows_tropical_fish_spawns_at_any_height",
    )
    .is_some_and(|tag| tag.contains(biome));
    any_height || surface_water_rule(world, pos)
}

/// `GlowSquid.checkGlowSquidSpawnRules`: 33 or more below the sea level, a raw brightness of
/// 0 without the sky darkening, and a plain water block.
fn glow_squid_rule(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    pos.y <= world.context_ref().environment.sea_level - 33
        && light::raw_brightness(world, pos, 0) == 0
        && is_water_block(world.state(pos))
}

/// `BlockState.is(Blocks.WATER)`.
fn is_water_block(state: u16) -> bool {
    crate::blocks::families::state::name(state) == "minecraft:water"
}

#[allow(clippy::cast_possible_truncation, reason = "Mth.floor and Mth.ceil")]
fn contains_liquid(world: &dyn BlockWorld, aabb: &plank_data::shapes::Aabb) -> bool {
    for x in aabb[0].floor() as i32..aabb[3].ceil() as i32 {
        for y in aabb[1].floor() as i32..aabb[4].ceil() as i32 {
            for z in aabb[2].floor() as i32..aabb[5].ceil() as i32 {
                if !crate::fluids::state::fluid_state(world.state(BlockPos::new(x, y, z)))
                    .is_empty()
                {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests;
