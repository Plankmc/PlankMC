//! Brushable blocks (suspicious sand and gravel): brushing progress, stages, resets,
//! the archaeology loot roll, the drop, and the brush's own use tick.
//!
//! The live state (in the block-entity store) holds the revealed item, the hit
//! direction, a pending loot table and seed, and the transient brush counters
//! (cooldown, reset time) vanilla keeps off the save. Brushing more than 10 ticks
//! apart is refused by the cooldown; ten accepted brushes complete the block: the
//! item drops toward the hit face (split 10–30 by the level random), level event
//! 3008 fires and the block turns into plain sand or gravel.

use plank_data::shapes::Aabb;
use plank_items::ItemSlot;
use plank_items::ItemStack;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, GameMode, Vec3};

use crate::blocks::families::state::{self, with_int};
use crate::enchant::condition::EntityFacts;
use crate::enchant::location::facts_from_world;
use crate::entity::projectile::ProjectileKind;
use crate::entity::projectile::hit::single_entity_hit;
use crate::entity::static_entity::StaticKind;
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::clip;
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::loot::eval::EntityRoll;
use crate::loot::random::RandomSource;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::ticks::{TickKind, TickPriority, schedule_tick};
use crate::world::{BlockWorld, Direction, block_id, relative};

/// `REQUIRED_BRUSHES_TO_BREAK`.
pub const REQUIRED_BRUSHES: i32 = 10;
/// `BRUSH_COOLDOWN_TICKS`.
pub const COOLDOWN_TICKS: i64 = 10;
/// `BRUSH_RESET_TICKS`.
pub const RESET_TICKS: i64 = 40;
/// Retraction interval of `checkReset` (`retractionSpeed`).
pub const RETRACT_TICKS: i64 = 4;
/// `BrushableBlock.TICK_DELAY` (the reset tick's delay).
pub const TICK_DELAY: i32 = 2;

/// The decoded brushable block entity: the revealed item (or a locked saved one), the
/// first hit's direction, a pending loot table and seed, and the brush counters.
#[derive(Debug, Clone, PartialEq)]
pub struct BrushableLive {
    /// The item the block shows (empty while a loot table is pending).
    pub item: ItemSlot,
    /// The direction of the first brush (`hit_direction`).
    pub hit_direction: Option<Direction>,
    /// A pending archaeology loot table.
    pub loot_table: Option<String>,
    /// Its seed (0 walks the table's random sequence / the level random).
    pub loot_seed: i64,
    /// Accepted brushes since the count last reset.
    pub brush_count: i32,
    /// Game time at which the count starts retracting.
    pub resets_at_tick: i64,
    /// Game time the cooldown ends.
    pub cooldown_ends_at_tick: i64,
}

impl BrushableLive {
    /// Decodes from the saved compound (`loadAdditional`): a loot table wins over an
    /// item; the counters start at zero and are not saved.
    pub fn decode(nbt: &Compound) -> Self {
        let loot_table = nbt.string("LootTable").map(str::to_owned);
        let item = if loot_table.is_some() {
            ItemSlot::Empty
        } else {
            nbt.compound("item")
                .map_or(ItemSlot::Empty, ItemSlot::from_nbt)
        };
        let hit_direction = nbt
            .byte("hit_direction")
            .map(|b| Direction::ALL[i32::from(b).rem_euclid(6) as usize]);
        Self {
            item,
            hit_direction,
            loot_table,
            loot_seed: nbt.long("LootTableSeed").unwrap_or(0),
            brush_count: 0,
            resets_at_tick: 0,
            cooldown_ends_at_tick: 0,
        }
    }

    /// Writes the owned keys (`saveAdditional`, plus the transient hit direction
    /// through the update write-through): the loot table and its nonzero seed, else
    /// a non-empty item; the stale keys go away first.
    pub fn encode(&self, nbt: &mut Compound) {
        for key in ["item", "hit_direction", "LootTable", "LootTableSeed"] {
            nbt.remove(key);
        }
        if let Some(table) = &self.loot_table {
            nbt.insert("LootTable", Tag::String(table.clone()));
            if self.loot_seed != 0 {
                nbt.insert("LootTableSeed", Tag::Long(self.loot_seed));
            }
        } else if let Ok(Some(tag)) = self.item.to_nbt() {
            nbt.insert("item", Tag::Compound(tag));
        }
        if let Some(direction) = self.hit_direction {
            #[allow(clippy::cast_possible_truncation, reason = "the legacy id is in 0..=5")]
            nbt.insert("hit_direction", Tag::Byte(direction.ordinal() as i8));
        }
    }
}

/// Whether `state` is a brushable block (suspicious sand or gravel).
pub fn is_brushable(state: u16) -> bool {
    plank_data::physics::block_of_state(state).is_some_and(|b| b.class == "BrushableBlock")
}

/// The dusted stage of a brush count (0: none, 1: 1–2, 2: 3–5, 3: 6+).
pub const fn completion_state(count: i32) -> i32 {
    if count == 0 {
        0
    } else if count < 3 {
        1
    } else if count < 6 {
        2
    } else {
        3
    }
}

/// `unpackLootTable`: a pending table rolls its one item (the table's random
/// sequence, or a fresh random from a nonzero seed; no shuffle, unlike a container
/// fill) with the brusher as `this`, their luck and the brush as the tool, and is
/// forgotten; the `GENERATE_LOOT` trigger goes to the award sink, and the block
/// entity counts one `setChanged`.
fn unpack(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    live: &mut BrushableLive,
    user: i32,
    tool: &ItemStack,
) {
    let Some(table) = live.loot_table.take() else {
        return;
    };
    world.context().award.trigger_loot(user, &table);
    let brusher = EntityRef::Player(user);
    let this =
        facts_from_world(world.as_dyn(), brusher).unwrap_or_else(|| EntityFacts::of_ref(brusher));
    let luck = world
        .players()
        .iter()
        .find(|player| player.entity_id == user)
        .map_or(0.0, |player| player.luck);
    let params = EntityRoll {
        this: &this,
        attacker: None,
        direct_attacker: None,
        source: None,
        killed_by_player: false,
        attacking_player: None,
    };
    let items = crate::loot::entity::roll_with_tool(
        world,
        &table,
        live.loot_seed,
        &params,
        pos,
        luck,
        Some(tool),
    );
    live.item = items
        .into_iter()
        .next()
        .map_or(ItemSlot::Empty, ItemSlot::from_stack);
    world.context().block_entities.set_changed(pos);
}

/// The block a brushable block turns into at completion (plain sand or gravel; air
/// for any other block carrying the entity).
fn turns_into(state: u16) -> u16 {
    let name = match state::name(state) {
        "minecraft:suspicious_sand" => "minecraft:sand",
        "minecraft:suspicious_gravel" => "minecraft:gravel",
        _ => "minecraft:air",
    };
    plank_data::blocks::default_state(name).unwrap_or(0)
}

/// `brushingCompleted` + `dropContent`: the (possibly just-rolled) item drops toward
/// the hit face, split 10–30 with no velocity, level event 3008 fires at the block,
/// and the block becomes its plain block.
fn complete(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    live: &mut BrushableLive,
    state: u16,
    user: i32,
    tool: &ItemStack,
) {
    unpack(world, pos, live, user, tool);
    if let Some(mut stack) = live.item.stack().cloned()
        && !stack.is_empty()
    {
        let drop_direction = live.hit_direction.unwrap_or(Direction::Up);
        let drop_pos = relative(pos, drop_direction);
        let size = 0.25_f64;
        let at = [
            f64::from(drop_pos.x) + 0.5 * (1.0 - size) + size / 2.0,
            f64::from(drop_pos.y) + 0.5 + 0.25 / 2.0,
            f64::from(drop_pos.z) + 0.5 * (1.0 - size) + size / 2.0,
        ];
        let count = world.context().random.next_int_bounded(21) + 10;
        let dropped = stack.split(count);
        world.context().events.push(WorldEvent::SpawnItem {
            pos: at,
            stack: dropped,
            motion: Some([0.0, 0.0, 0.0]),
            // `dropContent` never calls `setDefaultPickUpDelay`: the field default 0.
            pickup_delay: 0,
            thrower: None,
            owner: None,
            motion_drawn: false,
        });
        live.item = ItemSlot::Empty;
    }
    world.context().events.push(WorldEvent::LevelEvent {
        event: 3008,
        pos,
        data: i32::from(state),
        global: false,
        except: None,
    });
    world.set_block_default(pos, turns_into(state), UpdateFlags::ALL);
}

/// Schedules the reset tick (`BrushableBlock`'s two-tick schedule).
fn schedule_reset(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    schedule_tick(
        world,
        TickKind::Block,
        pos,
        block_id(state),
        TICK_DELAY,
        TickPriority::Normal,
    );
}

/// Writes the `dusted` stage (`setBlockAndUpdate`).
fn set_dusted(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, stage: i32) {
    world.set_block_default(pos, with_int(state, "dusted", stage), UpdateFlags::ALL);
}

/// One brush of the block at `pos` by `user` (the player id for the loot context and
/// award) against face `direction` with `tool`: `true` when the block completes and
/// turns into its plain block (the brush then wears one damage).
pub fn brush(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    user: i32,
    direction: Direction,
    tool: &ItemStack,
) -> bool {
    crate::block_entity::with_live_ticking(world, pos, |world, live| {
        let crate::block_entity::LiveState::Brushable(state) = &mut live.state else {
            return false;
        };
        if state.hit_direction.is_none() {
            state.hit_direction = Some(direction);
        }
        let game_time = world.game_time();
        state.resets_at_tick = game_time + RESET_TICKS;
        if game_time < state.cooldown_ends_at_tick {
            return false;
        }
        state.cooldown_ends_at_tick = game_time + COOLDOWN_TICKS;
        unpack(world, pos, state, user, tool);
        let previous = completion_state(state.brush_count);
        state.brush_count += 1;
        let block_state = world.state(pos);
        if state.brush_count >= REQUIRED_BRUSHES {
            complete(world, pos, state, block_state, user, tool);
            return true;
        }
        schedule_reset(world, pos, block_state);
        let next = completion_state(state.brush_count);
        if previous != next {
            set_dusted(world, pos, block_state, next);
        }
        false
    })
    .unwrap_or(false)
}

/// `BrushableBlockEntity.checkReset`: retract the count by two every
/// [`RETRACT_TICKS`] once the reset time passes; at zero the hit direction and the
/// counters clear; otherwise the reset tick reschedules.
pub fn check_reset(world: &mut dyn BlockWorld, pos: BlockPos) {
    crate::block_entity::with_live_ticking(world, pos, |world, live| {
        let crate::block_entity::LiveState::Brushable(state) = &mut live.state else {
            return;
        };
        if state.brush_count != 0 && world.game_time() >= state.resets_at_tick {
            let block_state = world.state(pos);
            let previous = completion_state(state.brush_count);
            state.brush_count = (state.brush_count - 2).max(0);
            let next = completion_state(state.brush_count);
            if previous != next {
                set_dusted(world, pos, block_state, next);
            }
            state.resets_at_tick = world.game_time() + RETRACT_TICKS;
        }
        if state.brush_count == 0 {
            state.hit_direction = None;
            state.resets_at_tick = 0;
            state.cooldown_ends_at_tick = 0;
        } else {
            let block_state = world.state(pos);
            schedule_reset(world, pos, block_state);
        }
    });
}

/// The revealed item of the brushable block at `pos` (empty without one pending or
/// revealed; a pending loot table's item is not rolled by reading).
pub fn item_of(world: &dyn BlockWorld, pos: BlockPos) -> ItemSlot {
    if let Some(crate::block_entity::LiveState::Brushable(live)) = world
        .context_ref()
        .block_entities
        .get(pos)
        .map(|live| &live.state)
    {
        return live.item.clone();
    }
    world.block_entity(pos).map_or(ItemSlot::Empty, |entity| {
        BrushableLive::decode(&entity.nbt).item
    })
}

/// `BrushItem.calculateHitResult`: `ProjectileUtil.getHitResultOnViewVector` with
/// `EntitySelector.CAN_BE_PICKED` over `range` — a collider clip including the border to
/// the first block, then the nearest pickable entity on that segment. `Some` only for a
/// BLOCK result (an entity in the way, or a miss, ends the brush).
pub fn brush_hit(world: &dyn BlockWorld, placer: &Placer, range: f64) -> Option<Hit> {
    let (from, to) = clip::hand_ray(placer, range);
    let block = clip::clip_collider_hit(world, from, to, true);
    let end = block.as_ref().map_or(to, |found| found.hit.location);
    let source = EntityRef::Player(placer.entity_id);
    let search = search_box(world, placer, from, to);
    let entity_hit = single_entity_hit(world, from, end, &search, 0.0, &|entity| {
        entity != source && brush_pickable(world, entity)
    });
    if entity_hit.is_some() {
        return None;
    }
    block.map(|found| found.hit)
}

/// The entity search box of `getHitResultOnViewVector`: the source's box stretched
/// towards `to` and inflated by 1.
fn search_box(world: &dyn BlockWorld, placer: &Placer, from: Vec3, to: Vec3) -> Aabb {
    let base = world
        .players()
        .iter()
        .find(|player| player.entity_id == placer.entity_id)
        .map_or(
            [
                placer.feet.x - 0.3,
                placer.feet.y,
                placer.feet.z - 0.3,
                placer.feet.x + 0.3,
                placer.feet.y + 1.8,
                placer.feet.z + 0.3,
            ],
            |player| player.bounding_box,
        );
    let delta = [to.x - from.x, to.y - from.y, to.z - from.z];
    [
        base[0] + delta[0].min(0.0) - 1.0,
        base[1] + delta[1].min(0.0) - 1.0,
        base[2] + delta[2].min(0.0) - 1.0,
        base[3] + delta[0].max(0.0) + 1.0,
        base[4] + delta[1].max(0.0) + 1.0,
        base[5] + delta[2].max(0.0) + 1.0,
    ]
}

/// `Entity.isPickable` for the brush ray: players not spectating, living mobs, primed
/// TNT, falling blocks, vehicles, redirectable projectiles and shulker bullets, and the
/// block-attached and crystal statics (an armor stand unless it is a marker); dragon
/// parts count with their parent's graph.
fn brush_pickable(world: &dyn BlockWorld, entity: EntityRef) -> bool {
    match entity {
        EntityRef::Player(id) => world.players().iter().any(|player| {
            player.entity_id == id && !player.spectator && player.game_mode != GameMode::Spectator
        }),
        EntityRef::Stored(id) => {
            let store = &world.context_ref().entities;
            if store.is_part(id) {
                return true;
            }
            store.get(id).is_some_and(|record| {
                record.base.is_alive()
                    && match &record.kind {
                        EntityKind::Mob(_)
                        | EntityKind::PrimedTnt(_)
                        | EntityKind::FallingBlock(_)
                        | EntityKind::Vehicle(_) => true,
                        EntityKind::Static(stored) => match stored.kind() {
                            Some(StaticKind::ArmorStand) => {
                                !crate::entity::static_entity::armor_stand::is_marker(&stored.raw)
                            }
                            Some(_) => true,
                            None => false,
                        },
                        EntityKind::Projectile(projectile) => {
                            projectile.kind.is_redirectable()
                                || matches!(projectile.kind, ProjectileKind::ShulkerBullet(_))
                        }
                        _ => false,
                    }
            })
        }
    }
}

/// Whether brushing `state` draws the dust randoms (`BrushItem.onUseTick`:
/// `shouldSpawnTerrainParticles` and a render shape that is not invisible). The
/// no-terrain-particles blocks are the barrier and structure void in both versions,
/// plus fire and soul fire in 26.4; the invisible ones are air, the barrier, bubble
/// columns, the end portal and gateway, light, liquids, moving pistons and the
/// structure void.
fn should_spawn_dust(state: u16) -> bool {
    let name = crate::blocks::families::state::name(state);
    if invisible_render(name) {
        return false;
    }
    if matches!(name, "minecraft:barrier" | "minecraft:structure_void") {
        return false;
    }
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4
        && matches!(name, "minecraft:fire" | "minecraft:soul_fire")
    {
        return false;
    }
    true
}

/// The invisible-render-shape blocks by name (see [`should_spawn_dust`]).
fn invisible_render(name: &str) -> bool {
    matches!(
        name,
        "minecraft:air"
            | "minecraft:barrier"
            | "minecraft:bubble_column"
            | "minecraft:end_gateway"
            | "minecraft:end_portal"
            | "minecraft:light"
            | "minecraft:water"
            | "minecraft:lava"
            | "minecraft:moving_piston"
            | "minecraft:structure_void"
    )
}

/// The dust of one brush attempt (`BrushItem.spawnDustParticles`): `level.addParticle`
/// does nothing on a server level (the brushing client draws these itself), but the
/// count and the per-particle doubles still draw from the level random, thrown
/// sideways of the view by the brushing arm.
fn dust(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    hit: &crate::interaction::place_context::Hit,
    flip: f64,
) {
    let view = clip::view_vector(placer.pitch, placer.yaw);
    let (xd, zd) = match hit.face {
        Direction::Down | Direction::Up => (view.z, -view.x),
        Direction::North => (1.0, -0.1),
        Direction::South => (-1.0, 0.1),
        Direction::West => (-0.1, -1.0),
        Direction::East => (0.1, 1.0),
    };
    let count = world.context().random.next_int_origin_bound(7, 12);
    for _ in 0..count {
        let _vx = xd * flip * 3.0 * world.context().random.next_double();
        let _vz = zd * flip * 3.0 * world.context().random.next_double();
    }
}

/// `BrushItem.onUseTick` for a living user mid-brush (`remaining` ticks left of the
/// 200): recast the view, and every tenth tick at elapsed ≡ 5 (mod 10) dust, sound
/// and one accepted brush; no block in view releases the use. A completed brush
/// wears the held brush one damage (`hurtAndBreak` with its slot's break event).
pub fn on_use_tick(
    state: &mut crate::living::LivingState,
    ctx: &mut dyn crate::living::LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    if remaining < 0 || !ctx.is_player() {
        crate::inventory::use_state::release_using_item(state, ctx);
        return;
    }
    let user = ctx.entity_id();
    let hand = state.use_state.hand;
    let infinite = ctx.abilities().instabuild;
    let placer = Placer {
        entity_id: user,
        uuid: ctx.uuid(),
        mode: if infinite {
            GameMode::Creative
        } else {
            GameMode::Survival
        },
        yaw: ctx.yaw(),
        pitch: ctx.pitch(),
        eyes: ctx.eye_position(),
        feet: ctx.position(),
        secondary_use: false,
        op_level: 0,
    };
    let range = state.attributes.value("minecraft:block_interaction_range");
    let Some(hit) = brush_hit(ctx.world(), &placer, range) else {
        crate::inventory::use_state::release_using_item(state, ctx);
        return;
    };
    let elapsed = 200 - remaining + 1;
    if elapsed % 10 != 5 {
        return;
    }
    let slot = crate::inventory::use_state::slot_of(hand);
    let mut worn = ctx.equipment(slot).clone();
    let mut completed = false;
    let mut broke = false;
    {
        let main_arm_is_right = ctx.main_arm_is_right();
        let world = ctx.world();
        let block_state = world.state(hit.pos);
        if should_spawn_dust(block_state) {
            // `BrushItem.onUseTick`: the brushing arm is the used hand's arm — the
            // player's main arm in the main hand, its opposite in the off hand.
            let brushing_arm_right = if hand == Hand::Main {
                main_arm_is_right
            } else {
                !main_arm_is_right
            };
            let flip = if brushing_arm_right { 1.0 } else { -1.0 };
            dust(world, &placer, &hit, flip);
        }
        let name = state::name(block_state);
        let sound_name = match name {
            "minecraft:suspicious_sand" => "minecraft:item.brush.brushing.sand",
            "minecraft:suspicious_gravel" => "minecraft:item.brush.brushing.gravel",
            _ => "minecraft:item.brush.brushing.generic",
        };
        if let Some(sound) = crate::blocks::sign::sound_id(sound_name) {
            world.context().events.push(WorldEvent::Sound {
                sound,
                source: SoundSource::Blocks,
                pos: [
                    f64::from(hit.pos.x) + 0.5,
                    f64::from(hit.pos.y) + 0.5,
                    f64::from(hit.pos.z) + 0.5,
                ],
                volume: 1.0,
                pitch: 1.0,
                except: Some(user),
            });
        }
        if is_brushable(block_state) {
            completed = brush(world, hit.pos, user, hit.face, stack);
            if completed {
                let outcome = crate::inventory::durability::hurt_and_break(
                    &mut worn,
                    1,
                    infinite,
                    &mut world.context().random,
                );
                broke = outcome == crate::inventory::durability::Durability::Broke;
            }
        }
    }
    if completed {
        ctx.set_equipment(slot, worn);
        if broke {
            ctx.events().push(crate::living::LivingEvent::EntityEvent(
                crate::living::damage::break_event(slot),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use plank_items::{ItemId, ItemSlot, ItemStack};
    use plank_nbt::{Compound, Tag};
    use plank_types::{BlockPos, GameMode, Vec3};
    use plank_world::BlockEntity;

    use super::*;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::{Hand, Hit, Placer};
    use crate::interaction::use_on::{
        InteractionResult, UseContext, UseOutcome, UseReply, use_item_on,
    };
    use crate::living::{LivingCtx, LivingEvents, LivingState};
    use crate::loot::random::LegacyRandom;
    use crate::world::events::WorldEvent;
    use crate::world::memory::MemoryWorld;
    use crate::world::{BlockWorld, Direction};

    const POS: BlockPos = BlockPos::new(0, 64, 0);

    fn stack(name: &str, count: i32) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).unwrap(), count)
    }

    fn world_with(block: &str, nbt: Compound) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        world.put(
            BlockPos::new(0, 63, 0),
            plank_data::blocks::default_state("minecraft:stone").unwrap(),
        );
        let state = plank_data::blocks::default_state(block).unwrap();
        world.put(POS, state);
        let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
            .and_then(|r| r.id_of("minecraft:brushable_block"))
            .unwrap();
        let mut be = BlockEntity::new_at(kind, POS.x, POS.y, POS.z).unwrap();
        be.nbt = nbt;
        world.put_block_entity(POS, be);
        world
    }

    fn loot_nbt(table: &str, seed: i64) -> Compound {
        let mut nbt = Compound::new();
        nbt.insert("LootTable", Tag::String(table.to_owned()));
        if seed != 0 {
            nbt.insert("LootTableSeed", Tag::Long(seed));
        }
        nbt
    }

    fn dusted(world: &MemoryWorld) -> Option<String> {
        crate::blocks::families::state::get(world.state(POS), "dusted").map(ToOwned::to_owned)
    }

    /// Progress: the first brush rolls the loot table and shows the item, stages
    /// follow the count, the cooldown refuses a too-fast brush, and the tenth
    /// accepted brush completes the block (drop, level event 3008, plain sand).
    #[test]
    fn brush_progress_stages_cooldown_and_completion() {
        let mut world = world_with(
            "minecraft:suspicious_sand",
            loot_nbt("minecraft:archaeology/desert_pyramid", 42),
        );
        let tool = stack("minecraft:brush", 1);
        let brush_at = |world: &mut MemoryWorld, gt: i64| {
            world.set_game_time(gt);
            brush(world, POS, 7, Direction::South, &tool)
        };
        // First brush: accepted, item shown, stage 1.
        assert!(!brush_at(&mut world, 100));
        let shown = item_of(&world, POS);
        let shown_stack = shown.stack().cloned().expect("loot rolled on first brush");
        assert!(
            [
                "minecraft:archer_pottery_sherd",
                "minecraft:miner_pottery_sherd",
                "minecraft:prize_pottery_sherd",
                "minecraft:skull_pottery_sherd",
                "minecraft:diamond",
                "minecraft:tnt",
                "minecraft:gunpowder",
                "minecraft:emerald",
            ]
            .contains(&shown_stack.item().name()),
            "desert pyramid pool: {}",
            shown_stack.item().name()
        );
        assert_eq!(dusted(&world).as_deref(), Some("1"));
        // The loot table is gone from the saved keys, the item and hit direction stay.
        let nbt = &world.block_entity(POS).unwrap().nbt;
        assert!(nbt.string("LootTable").is_none(), "table unpacked");
        assert!(nbt.compound("item").is_some(), "item saved");
        assert_eq!(nbt.byte("hit_direction"), Some(3), "south");
        // Cooldown: the next brush 5 ticks later does not count.
        assert!(!brush_at(&mut world, 105));
        assert_eq!(dusted(&world).as_deref(), Some("1"));
        // Brushes at +10 each: stage 2 at the 3rd, stage 3 at the 6th.
        for (index, gt) in [110, 120, 130, 140, 150].into_iter().enumerate() {
            assert!(!brush_at(&mut world, gt), "brush {}", index + 2);
        }
        assert_eq!(dusted(&world).as_deref(), Some("3"));
        for gt in [160, 170, 180] {
            assert!(!brush_at(&mut world, gt));
        }
        world.context().events.drain().for_each(drop);
        // The tenth accepted brush completes the block.
        assert!(brush_at(&mut world, 190), "the tenth brush completes");
        assert_eq!(
            crate::blocks::families::state::name(world.state(POS)),
            "minecraft:sand"
        );
        let events: Vec<_> = world.context().events.drain().collect();
        let level_event = events.iter().any(
            |event| matches!(event, WorldEvent::LevelEvent { event: 3008, pos, .. } if *pos == POS),
        );
        assert!(level_event, "brush-complete level event: {events:?}");
        let dropped = events.iter().filter_map(|event| match event {
            WorldEvent::SpawnItem {
                pos,
                stack,
                pickup_delay,
                ..
            } => Some((*pos, stack.clone(), *pickup_delay)),
            _ => None,
        });
        let mut dropped: Vec<_> = dropped.collect();
        assert_eq!(dropped.len(), 1, "one drop: {events:?}");
        let (at, dropped_stack, pickup_delay) = dropped.pop().unwrap();
        assert_eq!(
            pickup_delay, 0,
            "the dropContent item keeps the default delay"
        );
        assert_eq!(dropped_stack.item(), shown_stack.item());
        assert_eq!(dropped_stack.count(), 1);
        // South of the block, centred, at the item's centre height (64 + 0.625).
        assert_eq!(at, [0.5, 64.625, 1.5]);
        let _ = &mut dropped;
    }

    /// The reset: untouched brushing retracts two per four ticks once the reset
    /// time passes, stages follow back down, and at zero the hit direction clears.
    #[test]
    fn brush_count_retracts_after_the_reset_time() {
        let mut world = world_with(
            "minecraft:suspicious_gravel",
            loot_nbt("minecraft:archaeology/ocean_ruin_cold", 7),
        );
        let tool = stack("minecraft:brush", 1);
        for gt in [0, 10, 20, 30] {
            world.set_game_time(gt);
            assert!(!brush(&mut world, POS, 7, Direction::East, &tool));
        }
        assert_eq!(
            dusted(&world).as_deref(),
            Some("2"),
            "four brushes: stage 2"
        );
        // The last brush was at 30: resets at 70, then every 4 ticks while scheduled.
        world.set_game_time(69);
        check_reset(&mut world, POS);
        assert_eq!(dusted(&world).as_deref(), Some("2"), "not yet");
        world.set_game_time(70);
        check_reset(&mut world, POS);
        assert_eq!(
            dusted(&world).as_deref(),
            Some("1"),
            "4 − 2 = 2 brushes: stage 1"
        );
        world.set_game_time(74);
        check_reset(&mut world, POS);
        assert_eq!(dusted(&world).as_deref(), Some("0"), "retracted to zero");
        let nbt = &world.block_entity(POS).unwrap().nbt;
        assert!(nbt.byte("hit_direction").is_none(), "hit direction cleared");
        assert!(nbt.compound("item").is_some(), "the revealed item stays");
    }

    /// A stored item (no loot table) drops as itself at completion.
    #[test]
    fn brush_drops_the_stored_item() {
        let mut nbt = Compound::new();
        let item = stack("minecraft:emerald", 1).to_nbt().unwrap();
        nbt.insert("item", Tag::Compound(item));
        let mut world = world_with("minecraft:suspicious_sand", nbt);
        let tool = stack("minecraft:brush", 1);
        let mut completed_at = None;
        for gt in (0..190).step_by(10) {
            world.set_game_time(i64::from(gt));
            if brush(&mut world, POS, 7, Direction::Up, &tool) {
                completed_at = Some(gt);
                break;
            }
        }
        assert_eq!(completed_at, Some(90), "the tenth accepted brush completes");
        let dropped: Vec<_> = world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                WorldEvent::SpawnItem { stack, .. } => Some(stack),
                _ => None,
            })
            .collect();
        assert_eq!(dropped, [stack("minecraft:emerald", 1)]);
    }

    /// The use tick: attempts at elapsed 5, 15, ... brush the block in view (sound,
    /// stages), the tenth completes it and wears the brush once; looking away
    /// releases the use.
    #[test]
    fn brush_use_tick_brushes_wears_and_releases() {
        struct Ctx<'a> {
            world: &'a mut MemoryWorld,
            held: ItemStack,
            events: LivingEvents,
            worn: Option<ItemStack>,
        }
        impl LivingCtx for Ctx<'_> {
            fn entity_id(&self) -> i32 {
                7
            }
            fn world(&mut self) -> &mut dyn BlockWorld {
                self.world
            }
            fn equipment(
                &self,
                slot: plank_items::components::equippable::EquipmentSlot,
            ) -> &ItemStack {
                let _ = slot;
                &self.held
            }
            fn abilities(&self) -> crate::living::Abilities {
                crate::living::Abilities {
                    instabuild: false,
                    ..Default::default()
                }
            }
            fn events(&mut self) -> &mut LivingEvents {
                &mut self.events
            }
            fn position(&self) -> Vec3 {
                Vec3::new(0.5, 64.0, 2.5)
            }
            fn yaw(&self) -> f32 {
                180.0
            }
            fn pitch(&self) -> f32 {
                30.0
            }
            fn set_equipment(
                &mut self,
                _slot: plank_items::components::equippable::EquipmentSlot,
                stack: ItemStack,
            ) {
                self.worn = Some(stack.clone());
                self.held = stack;
            }
        }
        let mut world = world_with(
            "minecraft:suspicious_sand",
            loot_nbt("minecraft:archaeology/desert_well", 3),
        );
        let mut state = LivingState::new_player();
        state
            .use_state
            .start(Hand::Main, stack("minecraft:brush", 1), 200);
        let mut ctx = Ctx {
            world: &mut world,
            held: stack("minecraft:brush", 1),
            events: LivingEvents::new(),
            worn: None,
        };
        for remaining in (1..=200).rev() {
            let elapsed = 200 - remaining + 1;
            ctx.world.set_game_time(i64::from(elapsed));
            on_use_tick(
                &mut state,
                &mut ctx,
                &stack("minecraft:brush", 1),
                remaining,
            );
            if !state.use_state.is_using() {
                break;
            }
        }
        let state_after = ctx.world.state(POS);
        assert_eq!(
            crate::blocks::families::state::name(state_after),
            "minecraft:sand",
            "ten tick attempts completed the block"
        );
        let worn = ctx.worn.expect("the brush wore at completion");
        assert_eq!(
            worn.get(plank_items::ComponentType::DAMAGE),
            Some(&plank_items::components::ComponentValue::Int(1)),
            "one damage at completion"
        );
    }

    /// The server sends no dust (`BrushItem.spawnDustParticles` calls
    /// `level.addParticle`, a no-op on a server level; the brushing client draws its
    /// own): no particle packets leave, but the level random still draws the count and
    /// the per-particle doubles, for either hand of either main arm.
    #[test]
    fn brush_dust_draws_without_sending_particles() {
        struct Ctx<'a> {
            world: &'a mut MemoryWorld,
            held: ItemStack,
            events: LivingEvents,
            main_arm_right: bool,
        }
        impl LivingCtx for Ctx<'_> {
            fn entity_id(&self) -> i32 {
                7
            }
            fn world(&mut self) -> &mut dyn BlockWorld {
                self.world
            }
            fn equipment(
                &self,
                slot: plank_items::components::equippable::EquipmentSlot,
            ) -> &ItemStack {
                let _ = slot;
                &self.held
            }
            fn abilities(&self) -> crate::living::Abilities {
                crate::living::Abilities {
                    instabuild: false,
                    ..Default::default()
                }
            }
            fn events(&mut self) -> &mut LivingEvents {
                &mut self.events
            }
            fn position(&self) -> Vec3 {
                Vec3::new(0.5, 64.0, 2.5)
            }
            fn yaw(&self) -> f32 {
                180.0
            }
            fn pitch(&self) -> f32 {
                30.0
            }
            fn main_arm_is_right(&self) -> bool {
                self.main_arm_right
            }
            fn set_equipment(
                &mut self,
                _slot: plank_items::components::equippable::EquipmentSlot,
                _stack: ItemStack,
            ) {
            }
        }

        fn dust_outcome(main_arm_right: bool, hand: Hand) -> (usize, bool) {
            let mut world = world_with(
                "minecraft:suspicious_sand",
                loot_nbt("minecraft:archaeology/desert_well", 3),
            );
            let before = world.context().random.clone();
            let mut state = LivingState::new_player();
            state
                .use_state
                .start(hand, stack("minecraft:brush", 1), 200);
            let mut ctx = Ctx {
                world: &mut world,
                held: stack("minecraft:brush", 1),
                events: LivingEvents::new(),
                main_arm_right,
            };
            // Elapsed tick 5: the first dust, sound and brush attempt.
            on_use_tick(&mut state, &mut ctx, &stack("minecraft:brush", 1), 196);
            let sent = ctx
                .world
                .context()
                .events
                .drain()
                .filter(|event| matches!(event, WorldEvent::Particles { .. }))
                .count();
            // The only level-random draws of the tick are the dust's: a count in
            // [7, 12) and two doubles per particle (the seeded loot roll draws none).
            let mut expected = before;
            let count = expected.next_int_origin_bound(7, 12);
            for _ in 0..count {
                let _ = (expected.next_double(), expected.next_double());
            }
            (sent, ctx.world.context().random == expected)
        }

        for (main_arm_right, hand) in [
            (true, Hand::Main),
            (false, Hand::Main),
            (true, Hand::Off),
            (false, Hand::Off),
        ] {
            let (sent, draws_match) = dust_outcome(main_arm_right, hand);
            assert_eq!(
                sent, 0,
                "no dust sent for {main_arm_right} {hand:?} (the client draws its own)"
            );
            assert!(
                draws_match,
                "the dust draws ran for {main_arm_right} {hand:?}"
            );
        }
    }

    /// The dust gate: terrain particles spawn and the render shape is visible — the
    /// barrier and structure void never draw, fire only in 26.4, ordinary blocks do.
    #[test]
    fn dust_gate_by_block_and_version() {
        fn state(name: &str) -> u16 {
            plank_data::blocks::default_state(name).unwrap()
        }
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                assert!(
                    should_spawn_dust(state("minecraft:suspicious_sand")),
                    "{version:?}"
                );
                assert!(should_spawn_dust(state("minecraft:stone")), "{version:?}");
                assert!(
                    !should_spawn_dust(state("minecraft:barrier")),
                    "{version:?}"
                );
                assert!(
                    !should_spawn_dust(state("minecraft:structure_void")),
                    "{version:?}"
                );
                assert!(!should_spawn_dust(state("minecraft:water")), "{version:?}");
                assert!(!should_spawn_dust(state("minecraft:light")), "{version:?}");
                let fire = should_spawn_dust(state("minecraft:fire"));
                assert_eq!(
                    fire,
                    version == plank_data::GameVersion::V26_3,
                    "{version:?}"
                );
            });
        }
    }

    /// The dust count is the official half-open seven to twelve draw: twelve
    /// grains never appear, and each seed lands on the count a fresh
    /// generator drawing from five values gives.
    #[test]
    fn brush_dust_count_stays_below_twelve() {
        let _ = stack("minecraft:brush", 1);
        let placer = Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode: GameMode::Survival,
            yaw: 180.0,
            pitch: 0.0,
            eyes: Vec3::new(0.5, 64.5, 2.5),
            feet: Vec3::new(0.5, 64.0, 2.5),
            secondary_use: false,
            op_level: 0,
        };
        let hit = Hit {
            pos: POS,
            face: Direction::South,
            location: Vec3::new(0.5, 64.5, 1.0),
            inside: false,
        };
        for seed in 0..64 {
            let mut world = world_with(
                "minecraft:suspicious_sand",
                loot_nbt("minecraft:archaeology/desert_well", 3),
            );
            world.context().random = LegacyRandom::new(seed);
            dust(&mut world, &placer, &hit, 1.0);
            // The server dust draws but sends nothing (the brushing client draws its
            // own): the count is the half-open draw, then two doubles per grain.
            let mut expected_random = LegacyRandom::new(seed);
            let count = expected_random.next_int_origin_bound(7, 12);
            for _ in 0..count {
                let _ = (expected_random.next_double(), expected_random.next_double());
            }
            assert!(count < 12, "seed {seed}");
            assert_eq!(
                world.context().random,
                expected_random,
                "seed {seed}: the dust draws"
            );
        }
    }

    /// `BrushItem.useOn`: a brush clicked on a block in view starts the use
    /// (consume + the start reply); the block use itself does nothing.
    #[test]
    fn brush_use_on_starts_using() {
        let mut world = world_with(
            "minecraft:suspicious_sand",
            loot_nbt("minecraft:archaeology/desert_well", 0),
        );
        let who = Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode: GameMode::Survival,
            yaw: 180.0,
            pitch: 0.0,
            eyes: Vec3::new(0.5, 64.5, 2.5),
            feet: Vec3::new(0.5, 64.0, 2.5),
            secondary_use: false,
            op_level: 0,
        };
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut hook = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: &who,
            signs: &mut signs,
            random: &mut random,
            containers: &mut hook,
            hotbar: None,
        };
        let mut held = stack("minecraft:brush", 1);
        let outcome: UseOutcome = use_item_on(
            &mut world,
            &mut context,
            Hand::Main,
            &mut held,
            &ItemStack::EMPTY,
            Hit {
                pos: POS,
                face: Direction::South,
                location: Vec3::new(0.5, 64.5, 1.0),
                inside: false,
            },
        );
        assert_eq!(outcome.result, InteractionResult::Consume);
        assert_eq!(outcome.replies, [UseReply::StartUsing { hand: Hand::Main }]);
        assert!(
            matches!(item_of(&world, POS), ItemSlot::Empty),
            "useOn only starts the use; the first brush tick rolls the loot"
        );
    }

    /// `BrushItem.calculateHitResult`: a pickable entity on the view ray ends the ray
    /// with an ENTITY hit, so `useOn` consumes without starting the use and `onUseTick`
    /// releases it; the reach is the `block_interaction_range` attribute.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one assertion block per ray case (use tick and useOn)"
    )]
    fn brush_ray_stops_at_entities_and_uses_the_range_attribute() {
        struct Ctx<'a> {
            world: &'a mut MemoryWorld,
            held: ItemStack,
            events: LivingEvents,
        }
        impl LivingCtx for Ctx<'_> {
            fn entity_id(&self) -> i32 {
                7
            }
            fn world(&mut self) -> &mut dyn BlockWorld {
                self.world
            }
            fn equipment(
                &self,
                _slot: plank_items::components::equippable::EquipmentSlot,
            ) -> &ItemStack {
                &self.held
            }
            fn abilities(&self) -> crate::living::Abilities {
                crate::living::Abilities {
                    instabuild: false,
                    ..Default::default()
                }
            }
            fn events(&mut self) -> &mut LivingEvents {
                &mut self.events
            }
            fn position(&self) -> Vec3 {
                Vec3::new(0.5, 64.0, 2.5)
            }
            fn yaw(&self) -> f32 {
                180.0
            }
            fn pitch(&self) -> f32 {
                0.0
            }
            fn eye_position(&self) -> Vec3 {
                Vec3::new(0.5, 64.5, 2.5)
            }
        }

        fn ticking(world: MemoryWorld, edit: impl FnOnce(&mut LivingState)) -> LivingState {
            let mut world = world;
            let mut state = LivingState::new_player();
            edit(&mut state);
            state
                .use_state
                .start(Hand::Main, stack("minecraft:brush", 1), 200);
            let mut ctx = Ctx {
                world: &mut world,
                held: stack("minecraft:brush", 1),
                events: LivingEvents::new(),
            };
            on_use_tick(&mut state, &mut ctx, &stack("minecraft:brush", 1), 196);
            state
        }

        fn world_with_pig() -> MemoryWorld {
            let mut world = world_with(
                "minecraft:suspicious_sand",
                loot_nbt("minecraft:archaeology/desert_well", 3),
            );
            world.add_mob("minecraft:pig", Vec3::new(0.5, 64.0, 1.5));
            world
        }

        // A pig between the eyes and the sand: the use releases at once.
        let state = ticking(world_with_pig(), |_| {});
        assert!(
            !state.use_state.is_using(),
            "an entity on the ray releases the brush use"
        );

        // The range attribute at 1: the sand (2.5 away) is out of reach, release again.
        let state = ticking(
            world_with(
                "minecraft:suspicious_sand",
                loot_nbt("minecraft:archaeology/desert_well", 3),
            ),
            |state| {
                state
                    .attributes
                    .set_base("minecraft:block_interaction_range", 1.0);
            },
        );
        assert!(
            !state.use_state.is_using(),
            "out of block_interaction_range releases the brush use"
        );

        // `useOn` with the pig in the way: consume, but no start.
        let mut world = world_with_pig();
        let who = Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode: GameMode::Survival,
            yaw: 180.0,
            pitch: 0.0,
            eyes: Vec3::new(0.5, 64.5, 2.5),
            feet: Vec3::new(0.5, 64.0, 2.5),
            secondary_use: false,
            op_level: 0,
        };
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut hook = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: &who,
            signs: &mut signs,
            random: &mut random,
            containers: &mut hook,
            hotbar: None,
        };
        let mut held = stack("minecraft:brush", 1);
        let outcome: UseOutcome = use_item_on(
            &mut world,
            &mut context,
            Hand::Main,
            &mut held,
            &ItemStack::EMPTY,
            Hit {
                pos: POS,
                face: Direction::South,
                location: Vec3::new(0.5, 64.5, 1.0),
                inside: false,
            },
        );
        assert_eq!(outcome.result, InteractionResult::Consume);
        assert!(
            outcome.replies.is_empty(),
            "no start behind an entity: {:?}",
            outcome.replies
        );

        // The same ray over a facts range of 1: the sand is out of reach, no start.
        let mut world = world_with(
            "minecraft:suspicious_sand",
            loot_nbt("minecraft:archaeology/desert_well", 3),
        );
        let mut facts = crate::world::PlayerFacts::standing(7, Vec3::new(0.5, 64.0, 2.5));
        facts.block_interaction_range = 1.0;
        world.set_players(vec![facts]);
        let mut held = stack("minecraft:brush", 1);
        let outcome: UseOutcome = use_item_on(
            &mut world,
            &mut context,
            Hand::Main,
            &mut held,
            &ItemStack::EMPTY,
            Hit {
                pos: POS,
                face: Direction::South,
                location: Vec3::new(0.5, 64.5, 1.0),
                inside: false,
            },
        );
        assert_eq!(outcome.result, InteractionResult::Consume);
        assert!(
            outcome.replies.is_empty(),
            "no start out of range: {:?}",
            outcome.replies
        );
    }

    /// `BrushableBlockEntity.unpackLootTable`: the roll has the brusher's luck.
    #[test]
    fn brushing_rolls_with_the_luck_of_the_user() {
        let tool = stack("minecraft:brush", 1);
        let fishes = plank_data::tags::registry_tag("minecraft:item", "minecraft:fishes")
            .expect("the fishes tag");
        for index in 1..=60_i64 {
            // Spread seeds: neighbouring ones give nearly the same first draw.
            let seed = index * 1_000_003_000_007;
            let mut world = world_with(
                "minecraft:suspicious_sand",
                loot_nbt("minecraft:gameplay/fishing", seed),
            );
            let mut lucky = crate::world::PlayerFacts::standing(7, Vec3::new(0.5, 64.0, 2.5));
            lucky.luck = 5.0;
            world.add_player(lucky);
            world.set_game_time(100);
            brush(&mut world, POS, 7, Direction::South, &tool);
            let shown = item_of(&world, POS).stack().cloned().expect("rolled");
            assert!(
                fishes.contains(u32::from(shown.item().raw())),
                "seed {seed}: {}",
                shown.item().name()
            );
        }
    }
}
