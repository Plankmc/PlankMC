//! Beehives and bee nests used by a player (M11d BE): a full hive (honey level 5) gives its
//! harvest to shears (the honeycomb loot) or to a glass bottle (a honey bottle); either
//! empties it. Without a campfire below, the bees are angered (a nearby player becomes their
//! target) and released as an emergency; with smoke the honey level alone resets.
//!
//! The dispenser rows are the redstone package's; this file is the player's click.

use plank_items::ItemStack;
use plank_types::{BlockPos, GameMode};

use crate::block_entity::LiveState;
use crate::block_entity::beehive::{self, BeeReleaseStatus};
use crate::blocks::families::state::{get_int, in_static_tag};
use crate::blocks::sign::{play_block_sound, sound_id};
use crate::entity::EntityRef;
use crate::entity::ai::goal::target::inflate;
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::interaction::use_on::{
    InteractionResult, SwingSource, UseContext, UseOutcome, UseReply,
};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::game_event::{GameEvent, GameEventContext, SourceFlags, block_center};

/// The table of the honeycomb a harvested beehive drops.
pub const HARVEST_TABLE: &str = "minecraft:harvest/beehive";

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
    let mut replies = Vec::new();
    if name == "minecraft:shears" {
        let honeycomb = crate::loot::interact::roll_block_interact(
            world,
            HARVEST_TABLE,
            pos,
            state,
            Some(stack),
        );
        let block_drops = world.context_ref().rules.block_drops;
        for drop in honeycomb {
            let random = &mut *context.random;
            if let Some(event) = crate::loot::drops::pop_resource(random, pos, drop, block_drops) {
                world.context().events.push(event);
            }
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
        post_harvest(world, GameEvent::SHEAR, pos, placer);
        emptied = true;
    } else if name == "minecraft:glass_bottle" {
        stack.shrink(1);
        // `playSound(player, player.getX(), ..., BOTTLE_FILL, BLOCKS, 1, 1)`: at the player,
        // excluded from hearing it.
        if let Some(sound) = sound_id("minecraft:item.bottle.fill") {
            world.context().events.push(WorldEvent::Sound {
                sound,
                source: SoundSource::Blocks,
                pos: [placer.feet.x, placer.feet.y, placer.feet.z],
                volume: 1.0,
                pitch: 1.0,
                except: Some(placer.entity_id),
            });
        }
        if let Some(element) = plank_items::ItemId::from_name("minecraft:honey_bottle") {
            let honey = ItemStack::of(element, 1);
            if stack.is_empty() {
                *stack = honey;
            } else {
                // `player.getInventory().add`: the application puts it into the inventory
                // and drops it from the player only when that is full.
                replies.push(UseReply::GiveItem {
                    stack: honey,
                    unless_present: false,
                });
            }
        }
        post_harvest(world, GameEvent::FLUID_PICKUP, pos, placer);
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
    Some(UseOutcome {
        result: InteractionResult::Success(SwingSource::Client),
        replies,
    })
}

/// The game event of a harvest: at the hive, with the player as the source.
fn post_harvest(world: &mut dyn BlockWorld, event: GameEvent, pos: BlockPos, placer: &Placer) {
    let context =
        GameEventContext::of(EntityRef::Player(placer.entity_id)).with_flags(SourceFlags {
            spectator: placer.mode == GameMode::Spectator,
            stepping_carefully: placer.secondary_use,
            dampens_vibrations: false,
        });
    world.post_game_event(event, block_center(pos), &context);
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
    in_static_tag(state, "minecraft:beehives")
}

#[cfg(test)]
mod tests {
    use plank_types::{GameMode, Vec3};

    use super::*;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::Placer;
    use crate::interaction::use_on::{ContainerUse, UseReply};
    use crate::loot::random::LegacyRandom;
    use crate::world::Direction;
    use crate::world::memory::MemoryWorld;

    const P: BlockPos = BlockPos::new(0, 64, 0);
    const ID: i32 = 7;

    fn stack(name: &str, count: i32) -> ItemStack {
        ItemStack::of(
            plank_items::ItemId::from_name(&format!("minecraft:{name}")).unwrap(),
            count,
        )
    }

    /// Clicks the full hive at `P` with `held` in the main hand through the block's click.
    fn click(world: &mut MemoryWorld, held: &mut ItemStack) -> UseOutcome {
        let who = Placer {
            entity_id: ID,
            uuid: 0xAB,
            mode: GameMode::Survival,
            yaw: 0.0,
            pitch: 60.0,
            eyes: Vec3::new(0.5, 66.0, -1.5),
            feet: Vec3::new(0.5, 64.4, -1.5),
            secondary_use: false,
            op_level: 0,
        };
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let containers: &mut ContainerUse<'_> = &mut no_containers;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: &who,
            signs: &mut signs,
            random: &mut random,
            containers,
            hotbar: None,
        };
        let hit = Hit {
            pos: P,
            face: Direction::Up,
            location: Vec3::new(0.5, 64.9, 0.5),
            inside: false,
        };
        let state = world.state(P);
        use_item_on(world, &mut context, Hand::Main, held, state, hit).unwrap()
    }

    fn full_hive() -> MemoryWorld {
        let mut world = MemoryWorld::new();
        world.put(
            P,
            crate::redstone::interact::testing::sw("beehive", &[("honey_level", "5")]),
        );
        world
    }

    /// `BeehiveBlock.useItemOn` with stacked glass bottles: the filled bottle goes to the
    /// inventory (`Inventory.add`), and the hand keeps the remaining bottles; only a full
    /// inventory drops it. With one bottle the hand becomes the honey bottle.
    #[test]
    fn honey_bottles_go_to_the_inventory_before_dropping() {
        let mut world = full_hive();
        let mut held = stack("glass_bottle", 2);
        let outcome = click(&mut world, &mut held);
        assert_eq!(held, stack("glass_bottle", 1), "one bottle is left");
        assert!(
            matches!(
                outcome.replies.as_slice(),
                [UseReply::GiveItem { stack: honey, unless_present: false }]
                    if honey.item().name() == "minecraft:honey_bottle"
            ),
            "the filled bottle is an inventory give: {:?}",
            outcome.replies
        );
        assert!(
            !world
                .context_ref()
                .events
                .events()
                .iter()
                .any(|event| matches!(event, crate::world::events::WorldEvent::SpawnItem { .. })),
            "nothing is dropped while the hand keeps bottles"
        );

        // One bottle: it becomes the honey bottle in the hand, with no give.
        let mut world = full_hive();
        let mut held = stack("glass_bottle", 1);
        let outcome = click(&mut world, &mut held);
        assert_eq!(held, stack("honey_bottle", 1));
        assert!(outcome.replies.is_empty(), "{:?}", outcome.replies);
    }
}
