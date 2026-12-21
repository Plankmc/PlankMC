//! Beehives and bee nests used by a player (M11d BE): a full hive (honey level 5) gives its
//! harvest to shears (the honeycomb loot) or to a glass bottle (a honey bottle); either
//! empties it. Without a campfire below, the bees are angered (a nearby player becomes their
//! target) and released as an emergency; with smoke the honey level alone resets.
//!
//! The dispenser rows are the redstone package's; this file is the player's click.

use plank_items::ItemStack;
use plank_types::BlockPos;

use crate::block_entity::LiveState;
use crate::block_entity::beehive::{self, BeeReleaseStatus};
use crate::blocks::families::state::{get_int, in_tag};
use crate::blocks::sign::play_block_sound;
use crate::entity::ai::goal::target::inflate;
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

/// The honeycomb a harvested beehive drops (`harvest/beehive`: a constant count).
pub const HARVEST_HONEYCOMB: i32 = 3;

/// `BeehiveBlock.useItemOn` at a full hive: shears harvest the honeycomb, a glass bottle
/// fills with honey. `None` when the click is not for the hive.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let honey = get_int(state, "honey_level").unwrap_or(0);
    if honey < 5 {
        return None;
    }
    let pos = hit.pos;
    let placer = context.placer;
    let name = stack.item().name();
    let mut emptied = false;
    if name == "minecraft:shears" {
        let mut honeycomb = plank_items::ItemId::from_name("minecraft:honeycomb")
            .map(|item| ItemStack::of(item, HARVEST_HONEYCOMB))?;
        honeycomb.set_count(HARVEST_HONEYCOMB);
        let block_drops = world.context_ref().rules.block_drops;
        let random = &mut *context.random;
        if let Some(event) = crate::loot::drops::pop_resource(random, pos, honeycomb, block_drops) {
            world.context().events.push(event);
        }
        play_block_sound(world, pos, "minecraft:block.beehive.shear");
        crate::blocks::families::tier2_tools::hurt_held_item(
            stack,
            1,
            placer,
            hand,
            context.random,
            &mut Vec::new(),
        );
        emptied = true;
    } else if name == "minecraft:glass_bottle" {
        stack.shrink(1);
        play_block_sound(world, pos, "minecraft:item.bottle.fill");
        if let Some(element) = plank_items::ItemId::from_name("minecraft:honey_bottle") {
            let honey = ItemStack::of(element, 1);
            if stack.is_empty() {
                *stack = honey;
            } else {
                // No inventory reply exists: the extra bottle drops at the player, like
                // vanilla's `player.drop` when the inventory is full.
                world
                    .context()
                    .events
                    .push(crate::world::events::WorldEvent::SpawnItem {
                        pos: [placer.eyes.x, placer.eyes.y, placer.eyes.z],
                        stack: honey,
                        motion: None,
                        pickup_delay: 0,
                        thrower: None,
                        owner: None,
                    });
            }
        }
        emptied = true;
    }
    if !emptied {
        return None;
    }
    // `player.awardStat(Stats.ITEM_USED.get(item))` with the item taken before the harvest.
    world
        .context()
        .award
        .award(placer.entity_id, crate::stat::StatKind::Used, name, 1);
    harvest(world, pos, state, placer);
    // `BeehiveBlock.useItemOn` returns `InteractionResult.SUCCESS` (client-predicted): the
    // server does not send the actor its own swing.
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// The harvest after the item was taken: anger and release, or the honey reset under smoke.
fn harvest(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, placer: &Placer) {
    if beehive::is_sedated(world.as_dyn(), pos) {
        beehive::reset_honey_level(world, pos, state);
        return;
    }
    if hive_contains_bees(world.as_dyn(), pos) {
        anger_nearby_bees(world, pos);
    }
    // `releaseBeesAndResetHoneyLevel`: the honey level goes back to 0 (and the block update
    // reaches the clients) before the bees are released.
    beehive::reset_honey_level(world, pos, state);
    beehive::empty_all_living(
        world,
        pos,
        state,
        Some(placer.entity_id),
        BeeReleaseStatus::Emergency,
    );
}

/// Whether the live hive at `pos` holds bees (an undecoded hive reads its NBT).
pub fn hive_contains_bees(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    if let Some(live) = world.context_ref().block_entities.get(pos) {
        return match &live.state {
            LiveState::Beehive(hive) => !hive.is_empty(),
            _ => false,
        };
    }
    world
        .block_entity(pos)
        .is_some_and(|entity| !beehive::BeehiveLive::decode(&entity.nbt).is_empty())
}

/// `BeehiveBlock.angerNearbyBees`: every bee of the area around the hive without a
/// target picks a random player of the area (one level-random draw per bee). The
/// area is `new AABB(pos).inflate(8, 6, 8)`: the block cube [pos, pos+1] grown by
/// those amounts, [pos-8, pos+9] on x and z.
pub fn anger_nearby_bees(world: &mut dyn BlockWorld, pos: BlockPos) {
    let area = inflate(
        [
            f64::from(pos.x),
            f64::from(pos.y),
            f64::from(pos.z),
            f64::from(pos.x) + 1.0,
            f64::from(pos.y) + 1.0,
            f64::from(pos.z) + 1.0,
        ],
        8.0,
        6.0,
        8.0,
    );
    let bees: Vec<i32> = world
        .context_ref()
        .entities
        .query(&area, |_| true)
        .into_iter()
        .filter_map(|entry| match entry {
            crate::entity::index::IndexEntry::Entity(id) => Some(id),
            crate::entity::index::IndexEntry::Player(_) => None,
        })
        .filter(|&id| {
            world
                .context_ref()
                .entities
                .get(id)
                .is_some_and(|entity| match &entity.kind {
                    crate::entity::EntityKind::Mob(mob) => {
                        crate::entity::mob::kinds::bee::is_bee(&mob.species)
                    }
                    _ => false,
                })
        })
        .collect();
    if bees.is_empty() {
        return;
    }
    let players = world.context_ref().entities.players_in(&area);
    if players.is_empty() {
        return;
    }
    for id in bees {
        let has_target =
            world
                .context_ref()
                .entities
                .get(id)
                .is_some_and(|entity| match &entity.kind {
                    crate::entity::EntityKind::Mob(mob) => mob.mob.target.is_some(),
                    _ => false,
                });
        if has_target {
            continue;
        }
        let draw = world
            .context()
            .random
            .next_int_bounded(i32::try_from(players.len()).unwrap_or(1));
        let player = players[usize::try_from(draw).unwrap_or(0)];
        let mut no_players = crate::entity::players::NoPlayers;
        let mut cx = crate::entity::mob::MobCtx {
            world: &mut *world,
            players: &mut no_players,
            id,
        };
        cx.set_target(
            Some(crate::entity::EntityRef::Player(player)),
            crate::hooks::TargetReason::Unknown,
        );
    }
}

/// Whether the block at `pos` is a beehive or a bee nest.
pub fn is_hive(state: u16) -> bool {
    in_tag(state, "minecraft:beehives")
}
