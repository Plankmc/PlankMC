//! Block contact effects (M10 design D11, D24 block side; EN §1.5, DM §1.3): the
//! `entity_inside`, `step_on` and `fall_on` bodies of the blocks that touch entities.
//!
//! `entity_inside` (the contact pass, [`crate::entity::physics::inside`], hands the entity as
//! the collector's [`ContactBody`]):
//!
//! | Block | Effect |
//! |---|---|
//! | fire, soul fire | clear freezing, ignite (the negative grace counts up first), then `in_fire` 1.0 (soul fire 2.0) after the ignite |
//! | lava cauldron | as lava: clear freezing, ignite 15 s, then `lava` 4.0 |
//! | water and powder snow cauldrons | a burning entity lowers the level before the extinguish; extinguish |
//! | powder snow | stuck (0.9, 1.5, 0.9) for non-living entities and living ones whose feet are in it; a burning entity melts it (with `mob_griefing`, or a player) before the extinguish; freeze; extinguish |
//! | cobweb | stuck (0.25, 0.05, 0.25), (0.5, 0.25, 0.5) with weaving |
//! | cactus | `cactus` 1.0 at once |
//! | sweet berry bush | living entities but foxes and bees: stuck (0.8, 0.75, 0.8); grown (age > 0) and moved 0.003 or more on X or Z: `sweet_berry_bush` 1.0 at once |
//! | wither rose | living entities, not on peaceful: wither for 40 ticks |
//! | lit campfire | living entities: `campfire` 1.0 (soul campfire 2.0) at once |
//! | honey block | sliding down a side: the slide motion, fall distance reset, sound and event 53 one time in five each |
//! | bubble column | precise contact only: above the column's top the motion rises (`min(1.8, vy + 0.1)`) or sinks (`max(−0.9, vy − 0.03)` with drag); inside `min(0.7, vy + 0.06)` or `max(−0.3, vy − 0.03)` and the fall distance resets |
//! | nether portal, end portal | an entity that may use portals is marked inside (`setAsInsidePortal`, [`crate::fire::portal::process`]); the end portal only inside its slab |
//! | end gateway | the same while the gateway is not cooling down, then its cooldown starts |
//! | crops | a ravager with `mob_griefing` breaks wheat, carrots, potatoes, beetroots and torchflower crops (Paper's `entity.change_block`) and pitcher crops, with their drops |
//! | open eyeblossom | not on peaceful: a bee without poison is poisoned for 25 ticks |
//! | frogspawn | a falling block destroys it, without drops |
//! | lily pad | a boat breaks it (Paper's `entity.change_block`), with its drop |
//!
//! `step_on`: magma hurts living entities that are not sneaking (`hot_floor` 1.0); slime slows
//! an entity that is not sneaking and moves slowly up or down (`|vy| < 0.1`: lateral ×
//! `0.4 + |vy| × 0.2`). Redstone ore is RS's (`redstone::ore`).
//!
//! `fall_on` (D25): hay ×0.2 damage, slime no damage unless sneaking, honey ×0.2 (slide sound,
//! event 54), powder snow no damage (the fall sound from 4 blocks for living entities),
//! pointed dripstone tips pointing up +2.5 blocks and ×2 as `stalagmite`, every other block
//! the distance less its probe reduction (beds and shelf mushrooms half).
//!
//! Not here: the hopper's passive pickup (IT, `block_entity/hopper.rs`; wired at integration),
//! pressure plates and tripwire (RS, routed before this module), big dripleaf (its own
//! module), farmland and turtle-egg trampling (RS, [`crate::entity::push_up`], routed from
//! [`step_on`] and [`fall_on`]). The bounce after landing lives in
//! `Entity.move` (MV); [`update_entity_movement_after_fall_on`] keeps vanilla's base for the
//! callers of the behaviour hook.

use plank_types::{BlockPos, Vec3};

use crate::blocks::families::state::{get, get_bool, get_int, name, with_int};
use crate::entity::events::EntityEvent;
use crate::entity::physics::collide::floor;
use crate::entity::physics::inside::{
    ContactAction, ContactBody, ContactHost, InsideEffect, InsideEffectCollector, WorldHost,
    is_type, play_sound, write_back,
};
use crate::entity::physics::movement::FallDamage;
use crate::entity::{EntityKind, EntityRef};
use crate::fire::portal::process::PortalKind;
use crate::fluids::state::fluid_state;
use crate::hooks::{Decision, EntityChangeBlock};
use crate::world::BlockWorld;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};

/// `entityInside` of the contact blocks; see the module documentation.
#[allow(clippy::too_many_lines, reason = "one arm per block")]
pub fn entity_inside(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    entity: EntityRef,
    precise: bool,
    collector: &mut InsideEffectCollector,
) {
    match name(state) {
        // IT: the hopper's passive pickup of an item inside its bowl.
        "minecraft:hopper" => {
            crate::block_entity::hopper::entity_inside(world, state, pos, entity);
        }
        "minecraft:fire" => fire(collector, 1.0),
        "minecraft:soul_fire" => fire(collector, 2.0),
        "minecraft:lava_cauldron" => {
            collector.apply(InsideEffect::ClearFreeze);
            collector.apply(InsideEffect::LavaIgnite);
            collector.run_after(InsideEffect::LavaIgnite, ContactAction::LavaHurt);
        }
        "minecraft:water_cauldron" | "minecraft:powder_snow_cauldron" => {
            collector.run_before(InsideEffect::Extinguish, ContactAction::LowerCauldron(pos));
            collector.apply(InsideEffect::Extinguish);
        }
        "minecraft:powder_snow" => powder_snow(world, state, pos, collector),
        // `Spider.makeStuckInBlock`: cobwebs never hold spiders (M11b CS).
        "minecraft:cobweb"
            if !crate::entity::mob::kinds::spider::ignores_cobweb(collector.body().type_id) =>
        {
            let body = collector.body_mut();
            let multiplier = if body.weaving {
                Vec3::new(0.5, 0.25, 0.5)
            } else {
                Vec3::new(0.25, f64::from(0.05_f32), 0.25)
            };
            body.make_stuck(multiplier);
        }
        "minecraft:cactus" => collector.hurt("minecraft:cactus", 1.0),
        "minecraft:sweet_berry_bush" => sweet_berry_bush(state, collector),
        "minecraft:wither_rose" => {
            let peaceful = world.context_ref().environment.difficulty == 0;
            if !peaceful && collector.body().living {
                collector.effect_unless_invulnerable("minecraft:wither", 40, "minecraft:wither");
            }
        }
        "minecraft:open_eyeblossom" => eyeblossom(world.as_dyn(), pos, collector.body_mut()),
        "minecraft:wheat"
        | "minecraft:carrots"
        | "minecraft:potatoes"
        | "minecraft:beetroots"
        | "minecraft:torchflower_crop"
        | "minecraft:pitcher_crop"
            if matches!(entity, EntityRef::Stored(_))
                && is_type(collector.body().type_id, "minecraft:ravager") =>
        {
            ravager_tramples(world, state, pos, entity.id());
        }
        "minecraft:frogspawn" if is_type(collector.body().type_id, "minecraft:falling_block") => {
            crate::world::destroy_block(world, pos, false, None, UPDATE_LIMIT);
        }
        "minecraft:lily_pad" if is_stored_boat(world.as_dyn(), entity) => {
            let to = crate::world::fluid_block(state);
            if change_block(world, entity.id(), pos, to, false) {
                crate::world::destroy_block(world, pos, true, Some(entity.id()), UPDATE_LIMIT);
            }
        }
        "minecraft:campfire" | "minecraft:soul_campfire" => {
            if get_bool(state, "lit") && collector.body().living {
                let damage = if name(state) == "minecraft:soul_campfire" {
                    2.0
                } else {
                    1.0
                };
                collector.hurt("minecraft:campfire", damage);
            }
        }
        "minecraft:honey_block" => honey_slide(world, pos, collector.body_mut()),
        "minecraft:bubble_column" if precise => {
            bubble_column(world, state, pos, collector.body_mut());
        }
        // M12 Q2: the portals' `entityInside`.
        "minecraft:nether_portal" if can_use_portal(collector.body()) => {
            collector.body_mut().portals.push((PortalKind::Nether, pos));
        }
        "minecraft:end_portal" if can_use_portal(collector.body()) => {
            collector.body_mut().portals.push((PortalKind::End, pos));
        }
        "minecraft:end_gateway"
            if can_use_portal(collector.body())
                && world.block_entity(pos).is_some()
                && !crate::block_entity::gateway::is_cooling_down(world.as_dyn(), pos) =>
        {
            collector
                .body_mut()
                .portals
                .push((PortalKind::Gateway, pos));
            crate::block_entity::gateway::trigger_cooldown(world, pos);
        }
        _ => {}
    }
}

/// `canUsePortal(false)` of the entity in the pass (official 26.3 and 26.4 alike):
/// `ThrowableProjectile` always may; the wither, the ender dragon and the fishing bobber
/// never (Paper keeps the wither at never unless a plugin sets its portal flag, which no
/// plugin API here does); every other entity only alive (`Entity`), not a passenger, not
/// sleeping (a living entity), and a creaking not while bound to its heart. The end
/// portal's credits for a player who has not seen them are not shown here, so the player
/// travels as if they had (the application intercepts that case).
fn can_use_portal(body: &ContactBody) -> bool {
    let throwable = [
        "minecraft:snowball",
        "minecraft:ice_ball",
        "minecraft:egg",
        "minecraft:ender_pearl",
        "minecraft:experience_bottle",
        "minecraft:splash_potion",
        "minecraft:lingering_potion",
    ]
    .iter()
    .any(|name| is_type(body.type_id, name));
    if throwable {
        return true;
    }
    if is_type(body.type_id, "minecraft:wither")
        || is_type(body.type_id, "minecraft:ender_dragon")
        || is_type(body.type_id, "minecraft:fishing_bobber")
    {
        return false;
    }
    if !body.alive || body.is_passenger || body.heart_bound {
        return false;
    }
    !(body.living && body.sleeping)
}

/// Whether `entity` is a boat or raft (`instanceof AbstractBoat`).
fn is_stored_boat(world: &dyn BlockWorld, entity: EntityRef) -> bool {
    matches!(entity, EntityRef::Stored(id) if crate::entity::vehicle::boat::is_boat(world, id))
}

/// `EyeblossomBlock.entityInside`: off peaceful, a bee that is not poisoned yet and touches a
/// flower that attracts bees is poisoned for 25 ticks (the check keeps the effect from being
/// renewed every tick).
fn eyeblossom(world: &dyn BlockWorld, pos: BlockPos, body: &mut ContactBody) {
    if world.context_ref().environment.difficulty == 0
        || !is_type(body.type_id, "minecraft:bee")
        || !crate::entity::mob::kinds::bee::goals::attracts_bees(world, pos)
    {
        return;
    }
    let Some(poison) = plank_data::effects::mob_effect_id("minecraft:poison") else {
        return;
    };
    let entity = world.context_ref().entities.get(body.entity.id());
    if matches!(
        entity.map(|e| &e.kind),
        Some(EntityKind::Mob(mob)) if !mob.living.effects.has(u32::from(poison))
    ) {
        body.added_effects.push(("minecraft:poison", 25));
    }
}

/// `CropBlock.entityInside` and `PitcherCropBlock.entityInside` for a ravager: with
/// `mob_griefing` the crop breaks with its drops. Paper asks `entity.change_block` first for
/// the crops (starting cancelled without the rule); the pitcher crop only reads the rule.
fn ravager_tramples(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, ravager: i32) {
    let griefing = world.context_ref().rules.mob_griefing;
    let allowed = if name(state) == "minecraft:pitcher_crop" {
        griefing
    } else {
        let air = plank_data::default_state!("minecraft:air").unwrap_or_default();
        change_block(world, ravager, pos, air, !griefing)
    };
    if allowed {
        crate::world::destroy_block(world, pos, true, Some(ravager), UPDATE_LIMIT);
    }
}

/// Paper's `callEntityChangeBlockEvent(entity, pos, to)`, starting cancelled when `cancelled`:
/// whether the change happens.
fn change_block(
    world: &mut dyn BlockWorld,
    entity: i32,
    pos: BlockPos,
    to: u16,
    cancelled: bool,
) -> bool {
    let event = EntityChangeBlock {
        entity,
        pos,
        to,
        cancelled,
    };
    let scope = world.context_ref().hook_scope();
    let hooks = world.context().hooks.clone();
    match hooks.ask(|hooks| hooks.entity_change_block(scope, &event)) {
        Decision::Allow => !cancelled,
        Decision::Cancel => false,
        Decision::Modify(allowed) => allowed,
    }
}

/// `BaseFireBlock.entityInside`.
fn fire(collector: &mut InsideEffectCollector, damage: f32) {
    collector.apply(InsideEffect::ClearFreeze);
    collector.apply(InsideEffect::FireIgnite);
    collector.run_after(
        InsideEffect::FireIgnite,
        ContactAction::Hurt {
            kind: "minecraft:in_fire",
            amount: damage,
        },
    );
}

/// `PowderSnowBlock.entityInside`.
fn powder_snow(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    collector: &mut InsideEffectCollector,
) {
    let body = collector.body_mut();
    let feet = BlockPos::new(floor(body.pos.x), floor(body.pos.y), floor(body.pos.z));
    // 26.4: `Frostbite.makeStuckInBlock` ignores powder snow.
    let frostbite = crate::entity::types::type_name(body.type_id) == Some("minecraft:frostbite");
    if (!body.living || name(world.state(feet)) == name(state)) && !frostbite {
        body.make_stuck(Vec3::new(f64::from(0.9_f32), 1.5, f64::from(0.9_f32)));
    }
    collector.run_before(InsideEffect::Extinguish, ContactAction::MeltPowderSnow(pos));
    collector.apply(InsideEffect::Freeze);
    collector.apply(InsideEffect::Extinguish);
}

/// `SweetBerryBushBlock.entityInside`.
fn sweet_berry_bush(state: u16, collector: &mut InsideEffectCollector) {
    let body = collector.body_mut();
    if !body.living
        || is_type(body.type_id, "minecraft:fox")
        || is_type(body.type_id, "minecraft:bee")
    {
        return;
    }
    body.make_stuck(Vec3::new(f64::from(0.8_f32), 0.75, f64::from(0.8_f32)));
    if get_int(state, "age").unwrap_or(0) == 0 {
        return;
    }
    let moved = body.known_movement();
    if moved.x * moved.x + moved.z * moved.z > 0.0 {
        let least = f64::from(0.003_f32);
        if moved.x.abs() >= least || moved.z.abs() >= least {
            collector.hurt("minecraft:sweet_berry_bush", 1.0);
        }
    }
}

/// `HoneyBlock.entityInside`: an entity off the ground, below the block's top, falling faster
/// than 0.08 and past the block's side slides: Y motion −0.05 (lateral scaled by `−0.05 / vy`
/// below −0.13), the fall distance resets; living entities and primed TNT then play the
/// slide sound and broadcast event 53, each one time in five on the entity random.
fn honey_slide(world: &mut dyn BlockWorld, pos: BlockPos, body: &mut ContactBody) {
    if body.on_ground || body.pos.y > f64::from(pos.y) + 0.9375 - 1.0e-7 || body.motion.y >= -0.08 {
        return;
    }
    let dx = (f64::from(pos.x) + 0.5 - body.pos.x).abs();
    let dz = (f64::from(pos.z) + 0.5 - body.pos.z).abs();
    let reach = 0.4375 + f64::from(body.width / 2.0);
    if dx + 1.0e-7 <= reach && dz + 1.0e-7 <= reach {
        return;
    }
    let v = body.motion;
    body.motion = if v.y < -0.13 {
        let k = -0.05 / v.y;
        Vec3::new(v.x * k, -0.05, v.z * k)
    } else {
        Vec3::new(v.x, -0.05, v.z)
    };
    body.fall_distance = 0.0;
    // `HoneyBlock.maybeDoSlideAchievement`: every twentieth tick while sliding.
    if let crate::entity::EntityRef::Player(player) = body.entity
        && world.game_time() % 20 == 0
    {
        let state = world.state(pos);
        world.context().award.trigger_facts(
            player,
            crate::award::trigger::SLIDE_DOWN_BLOCK,
            crate::award::TriggerFacts {
                block_state: Some(state),
                ..crate::award::TriggerFacts::default()
            },
        );
    }
    if body.living || is_type(body.type_id, "minecraft:tnt") {
        if world.context().entity_random.next_int(5) == 0 {
            play_sound(world, body, "minecraft:block.honey_block.slide", 1.0, 1.0);
        }
        if world.context().entity_random.next_int(5) == 0 {
            entity_event(world, body.entity, 53);
        }
    }
}

/// `BubbleColumnBlock.entityInside` (precise only).
fn bubble_column(world: &dyn BlockWorld, state: u16, pos: BlockPos, body: &mut ContactBody) {
    if body.entity.is_player() && !body.pushed_by_fluid {
        // A flying player ignores the column.
        return;
    }
    let drag = get_bool(state, "drag");
    let above = world.state(BlockPos::new(pos.x, pos.y + 1, pos.z));
    let open = crate::entity::physics::shapes::default_collision_shape(above).is_empty()
        && fluid_state(above).is_empty();
    // `AbstractBoat.onAboveBubbleColumn` only starts its countdown (the boat tick applies
    // the timed boost); the generic push is not run for it.
    if open && crate::entity::vehicle::boat::is_boat(world, body.entity.id()) {
        return;
    }
    let v = body.motion;
    let y = if open {
        if drag {
            (v.y - 0.03).max(-0.9)
        } else {
            (v.y + 0.1).min(1.8)
        }
    } else {
        body.fall_distance = 0.0;
        if drag {
            (v.y - 0.03).max(-0.3)
        } else {
            (v.y + 0.06).min(0.7)
        }
    };
    body.motion = Vec3::new(v.x, y, v.z);
}

/// `broadcastEntityEvent(entity, event)`.
fn entity_event(world: &mut dyn BlockWorld, entity: EntityRef, event: i8) {
    world
        .context()
        .events
        .entities
        .push(EntityEvent::EntityEvent {
            id: entity.id(),
            event,
        });
}

/// Whether the contact pass runs this block's `stepOn` on the body itself (magma, slime).
pub fn steps_on_body(state: u16) -> bool {
    matches!(
        name(state),
        "minecraft:magma_block" | "minecraft:slime_block"
    )
}

/// `stepOn` of magma and slime on `body` (see the module documentation).
pub fn step_on_body(host: &mut dyn ContactHost, state: u16, pos: BlockPos, body: &mut ContactBody) {
    let _ = pos;
    match name(state) {
        "minecraft:magma_block" => {
            if !body.sneaking && body.living {
                let source = crate::living::damage::DamageSource::of("minecraft:hot_floor");
                host.hurt(body, &source, 1.0);
            }
        }
        "minecraft:slime_block" => {
            let d = body.motion.y.abs();
            if d < 0.1 && !body.sneaking {
                let e = 0.4 + d * 0.2;
                body.motion = Vec3::new(body.motion.x * e, body.motion.y, body.motion.z * e);
            }
        }
        _ => {}
    }
}

/// The body of `entity` (a stored record or a player's facts).
fn body_of(world: &dyn BlockWorld, entity: EntityRef) -> Option<ContactBody> {
    match entity {
        EntityRef::Stored(id) => ContactBody::of_stored(world, id),
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|p| p.entity_id == id)
            .map(ContactBody::of_player),
    }
}

/// `stepOn` of the contact blocks (magma, slime) for `entity`, outside the contact pass.
pub fn step_on(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, entity: EntityRef) {
    // RS (M10 D40): turtle eggs break under entities.
    if name(state) == "minecraft:turtle_egg" {
        crate::entity::push_up::turtle_egg_step_on(world, state, pos, entity);
        return;
    }
    if !steps_on_body(state) {
        return;
    }
    let Some(mut body) = body_of(world, entity) else {
        return;
    };
    let before = body.clone();
    step_on_body(&mut WorldHost(world), state, pos, &mut body);
    write_back(world, &before, &body);
}

/// `handleEntityOnFireInside` of a layered cauldron at `pos`: one level less (a powder snow
/// cauldron turns into a water cauldron of its level first); level 0 leaves an empty
/// cauldron. Written with `setBlockAndUpdate`.
pub fn lower_cauldron_on_fire(world: &mut dyn BlockWorld, pos: BlockPos) {
    let state = world.state(pos);
    let level = match name(state) {
        "minecraft:water_cauldron" | "minecraft:powder_snow_cauldron" => {
            get_int(state, "level").unwrap_or(1)
        }
        _ => return,
    };
    let lowered = if level <= 1 {
        plank_data::default_state!("minecraft:cauldron")
    } else {
        plank_data::default_state!("minecraft:water_cauldron").map(|water| {
            let kept = if name(state) == "minecraft:water_cauldron" {
                state
            } else {
                water
            };
            with_int(kept, "level", level - 1)
        })
    };
    if let Some(lowered) = lowered {
        world.set_block_default(pos, lowered, UpdateFlags::ALL);
    }
}

/// `updateEntityMovementAfterFallOn` of every block: vanilla's base stops the vertical
/// motion. The bounces of slime, beds and shelf mushrooms are applied by `Entity.move` itself
/// in 26.3 (MV, D10), so no block overrides this hook.
pub fn update_entity_movement_after_fall_on(
    world: &dyn BlockWorld,
    state: u16,
    motion: Vec3,
    living: bool,
    suppresses_bounce: bool,
) -> Vec3 {
    let _ = (world, state, living, suppresses_bounce);
    Vec3::new(motion.x, 0.0, motion.z)
}

/// `fallOn` of every block (see the module documentation): the `causeFallDamage` the landing
/// asks for.
pub fn fall_on(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    entity: EntityRef,
    fall_distance: f64,
) -> FallDamage {
    let scaled = |multiplier: f32| FallDamage {
        multiplier,
        ..FallDamage::plain(fall_distance)
    };
    match name(state) {
        "minecraft:hay_block" => scaled(0.2),
        // `SlimeBlock.fallOn` (26.3 and 26.4 alike): only a non-sneaking entity is
        // asked for `causeFallDamage(distance, 0)`; sneaking calls nothing at all.
        "minecraft:slime_block" => {
            if body_of(world, entity).is_some_and(|b| b.sneaking) {
                FallDamage::not_called(fall_distance)
            } else {
                scaled(0.0)
            }
        }
        "minecraft:honey_block" => {
            if let Some(body) = body_of(world, entity) {
                play_sound(world, &body, "minecraft:block.honey_block.slide", 1.0, 1.0);
                entity_event(world, entity, 54);
            }
            scaled(0.2)
        }
        "minecraft:powder_snow" => {
            if fall_distance >= 4.0
                && let Some(body) = body_of(world, entity)
                && body.living
            {
                let sound = if fall_distance < 7.0 {
                    "minecraft:entity.player.small_fall"
                } else {
                    "minecraft:entity.player.big_fall"
                };
                play_sound(world, &body, sound, 1.0, 1.0);
            }
            // `PowderSnowBlock.fallOn` plays its landing sound and calls nothing.
            FallDamage::not_called(fall_distance)
        }
        // RS (M10 D40): trampling, then the base fall.
        "minecraft:farmland" => {
            crate::entity::push_up::farmland_fall_on(world, state, pos, entity, fall_distance);
            base_fall(state, fall_distance)
        }
        "minecraft:turtle_egg" => {
            crate::entity::push_up::turtle_egg_fall_on(world, state, pos, entity);
            base_fall(state, fall_distance)
        }
        "minecraft:pointed_dripstone" | "minecraft:icicle"
            if get(state, "vertical_direction") == Some("up")
                && get(state, "thickness") == Some("tip") =>
        {
            FallDamage {
                distance: fall_distance + 2.5,
                multiplier: 2.0,
                kind: "minecraft:stalagmite",
                called: true,
            }
        }
        _ => base_fall(state, fall_distance),
    }
}

/// Vanilla's base `fallOn`: the distance less the block's reduction, multiplier 1, `fall`.
fn base_fall(state: u16, fall_distance: f64) -> FallDamage {
    let reduction =
        plank_data::physics::block_of_state(state).map_or(0.0, |b| b.fall_distance_reduction);
    FallDamage::plain(fall_distance * f64::from(1.0 - reduction))
}

#[cfg(test)]
mod tests;
