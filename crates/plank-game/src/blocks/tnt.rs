//! The TNT block (M10 design D18): priming when placed powered or powered by a neighbour,
//! by flint and steel or a fire charge (block to air with flags 11, the item damaged or
//! shrunk), by an explosion (`was_exploded`: the chain fuse) and unstable TNT broken in
//! survival; refused when `tnt_explodes` is false. The entity is [`crate::entity::tnt`].
//!
//! * `onPlace` (a block other than TNT before) and `neighborChanged`: with a neighbour signal
//!   ([`has_neighbor_signal`]), a primed TNT and the block removed (`removeBlock`, flags 3).
//! * `useItemOn` with flint and steel or a fire charge: a primed TNT owned by the player, the
//!   block set to air with flags 11, then the flint and steel loses a durability point
//!   (creative players are spared) or the fire charge shrinks by one; a success with the
//!   client's swing. When `tnt_explodes` is false the click passes (vanilla also shows
//!   `block.minecraft.tnt.disabled` in the action bar: the use outcome has no reply for it
//!   yet). An adventure player cannot prime it (the click still succeeds).
//! * `playerWillDestroy`: unstable TNT broken by a player who is not in creative primes
//!   (no owner); the break goes on (unstable TNT drops nothing).
//! * `wasExploded`: a chained TNT ([`tnt::spawn_chained`]); `dropFromExplosion`: never.

use plank_items::ItemStack;
use plank_types::{BlockPos, GameMode};

use crate::blocks::families::state::{get_bool, name, same_block};
use crate::blocks::families::tier2_tools::hurt_held_item;
use crate::entity::EntityRef;
use crate::entity::tnt::{self, Owner};
use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::redstone::signal::has_neighbor_signal;
use crate::world::explosion::ExplosionParams;
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, remove_block};

/// `TntBlock.onPlace`: a TNT placed powered primes.
pub fn on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, old_state: u16) {
    if same_block(old_state, state) {
        return;
    }
    prime_if_powered(world, pos);
}

/// `TntBlock.neighborChanged`: a powered TNT primes.
pub fn neighbor_changed(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = state;
    prime_if_powered(world, pos);
}

/// `hasNeighborSignal(pos) && prime(level, pos)` → `removeBlock(pos, false)`.
fn prime_if_powered(world: &mut dyn BlockWorld, pos: BlockPos) {
    if has_neighbor_signal(world.as_dyn(), pos) && tnt::prime(world, pos, None).is_some() {
        remove_block(world, pos, false);
    }
}

/// `TntBlock.useItemOn` with flint and steel or a fire charge in `stack`; `None` for any
/// other item.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let flint_and_steel = match stack.item().name() {
        "minecraft:flint_and_steel" => true,
        "minecraft:fire_charge" => false,
        _ => return None,
    };
    if name(state) != "minecraft:tnt" {
        return None;
    }
    let placer = context.placer;
    if !world.context_ref().rules.tnt_explodes {
        return Some(UseOutcome::of(InteractionResult::Pass));
    }
    let mut replies = Vec::new();
    let used = stack.item().name();
    let owner = Owner {
        entity: EntityRef::Player(placer.entity_id),
        uuid: Some(placer.uuid),
    };
    if placer.mode != GameMode::Adventure && tnt::prime_owned(world, hit.pos, Some(owner)).is_some()
    {
        let air = plank_data::blocks::default_state("minecraft:air").unwrap_or(0);
        world.set_block_default(hit.pos, air, UpdateFlags::ALL_IMMEDIATE);
        // 26.4 plays the lighter's sound here (26.3 plays none) and draws its pitch first.
        if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
            if flint_and_steel {
                let pitch = context.random.next_float() * 0.4 + 0.8;
                crate::fire::starter::play_sound(
                    world,
                    hit.pos,
                    crate::fire::starter::FLINT_AND_STEEL_SOUND,
                    pitch,
                    None,
                    crate::world::events::SoundSource::Players,
                );
            } else {
                let pitch = (context.random.next_float() - context.random.next_float()) * 0.2 + 1.0;
                crate::fire::starter::play_sound(
                    world,
                    hit.pos,
                    crate::fire::starter::FIRE_CHARGE_SOUND,
                    pitch,
                    None,
                    crate::world::events::SoundSource::Blocks,
                );
            }
        }
        if flint_and_steel {
            hurt_held_item(stack, 1, placer, hand, context.random, &mut replies);
        } else {
            stack.shrink(1);
        }
        // `player.awardStat(Stats.ITEM_USED.get(item))` after the damage or consume.
        world
            .context()
            .award
            .award(placer.entity_id, crate::stat::StatKind::Used, used, 1);
    }
    Some(UseOutcome {
        result: InteractionResult::Success(SwingSource::Client),
        replies,
    })
}

/// `TntBlock.playerWillDestroy`: unstable TNT broken by a survival player primes.
pub fn player_will_destroy(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, player: i32) {
    if !get_bool(state, "unstable") {
        return;
    }
    let creative = world
        .players()
        .iter()
        .find(|p| p.entity_id == player)
        .is_some_and(|p| p.game_mode == GameMode::Creative);
    if !creative {
        tnt::prime(world, pos, None);
    }
}

/// `TntBlock.wasExploded`: a chain TNT with a fuse of `level random [0, 20) + 10`.
pub fn was_exploded(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    explosion: &ExplosionParams,
) {
    let _ = state;
    tnt::spawn_chained(world, pos, explosion);
}

/// `TntBlock.dropFromExplosion`: TNT never drops itself.
pub fn drop_from_explosion(state: u16, explosion: &ExplosionParams) -> bool {
    let _ = (state, explosion);
    false
}
