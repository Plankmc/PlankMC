//! Thrown tridents (M10b design B19; PJ §1.6; X1 S14): the arrow tick with the trident's
//! damage (Paper's `damage`, 8.0 by default, plus Impaling), the REVERSE deflection with powers
//! (0.02, 0.2, 0.02) off a victim, `dealt_damage`, Loyalty's return and its sound, and the
//! owner-only pickup of a returning trident ([`super::arrow::player_touch`]).
//!
//! `ThrownTrident.tick`, in vanilla's order: in ground for more than 4 ticks counts as having
//! dealt damage; with Loyalty (level L, from the stack's `trident_return_acceleration`), once it
//! dealt damage or returns, and while its owner resolves: an owner that is dead or a spectator
//! drops the trident (its item when `ALLOWED`); a non-player owner within its width + 1 of the
//! trident takes it back; otherwise the trident returns: no physics, `y += Δy × 0.015 L`
//! towards the owner's eyes, motion `× 0.95 + unit(eyes − pos) × 0.05 L`, and
//! `item.trident.return` (volume 10) on the first returning tick. Then the arrow tick
//! ([`super::arrow::abstract_tick`]); a trident finds the nearest entity only, and none once it
//! dealt damage. A trident with Loyalty and `ALLOWED` pickup never despawns.
//!
//! Channeling (M11c1 LT) summons its bolt on a victim through the shared post-attack loop
//! ([`crate::enchant::summon::apply_summon`]) and on a lightning rod through the arrow's block
//! hit ([`crate::enchant::summon::hit_block`]).

use plank_items::ItemStack;
use plank_types::Vec3;

use super::arrow::{
    alive, discard, do_knockback, facts_of, hurt_target, is_living_mob, parts, parts_mut,
    play_sound, post_attack_effects_on, projectile_source, spawn_at_location, weapon_value,
};
use super::deflect::{Deflection, TRIDENT_REVERSE_POWERS, deflect};
use super::motion::{add, normalize, scale, sub};
use super::{Pickup, ProjectileKind, owner};
use crate::entity::EntityRef;
use crate::entity::players::PlayerPort;
use crate::world::BlockWorld;

/// A trident in ground for more than this many ticks counts as having dealt damage.
pub const DEALT_AFTER_GROUND_TICKS: i32 = 4;
/// `item.trident.return`'s volume.
pub const RETURN_VOLUME: f32 = 10.0;
/// The hit sound on a victim.
pub const TRIDENT_HIT_SOUND: &str = "minecraft:item.trident.hit";
/// The return sound.
pub const TRIDENT_RETURN_SOUND: &str = "minecraft:item.trident.return";

/// One trident tick (`ThrownTrident.tick`, then the arrow tick); see the module documentation.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some((base, projectile, arrow)) = parts(world.as_dyn(), id) else {
        return;
    };
    let ProjectileKind::Trident(trident) = &projectile.kind else {
        return;
    };
    let dealt = trident.dealt_damage || arrow.in_ground_time > DEALT_AFTER_GROUND_TICKS;
    let (no_physics, pickup, level) = (arrow.no_physics, arrow.pickup, loyalty(&arrow.item));
    let (pos, motion, return_ticks) = (base.pos, base.motion, trident.return_ticks);
    set_dealt(world, id, dealt);
    let resolved = owner(world.as_dyn(), &*players, id);
    if let Some(owner) = resolved
        && level > 0
        && (dealt || no_physics)
    {
        let Some(facts) = owner_facts(world.as_dyn(), &*players, owner) else {
            return;
        };
        if !facts.acceptable {
            if pickup == Pickup::Allowed
                && let Some((_, _, arrow)) = parts(world.as_dyn(), id)
            {
                let stack = arrow.item.clone();
                spawn_at_location(world, stack, pos, 0.1);
            }
            discard(world, id);
            return;
        }
        if !owner.is_player() && pos.distance_squared(facts.eyes).sqrt() < facts.width + 1.0 {
            discard(world, id);
            return;
        }
        let towards = sub(facts.eyes, pos);
        let level = f64::from(level);
        if let Some((base, arrow)) = parts_mut(world, id) {
            arrow.no_physics = true;
            base.pos.y += towards.y * 0.015 * level;
            base.motion = add(scale(motion, 0.95), scale(normalize(towards), 0.05 * level));
        }
        if return_ticks == 0 {
            play_sound(world, id, TRIDENT_RETURN_SOUND, RETURN_VOLUME, 1.0);
        }
        if let Some(trident) = trident_mut(world, id) {
            trident.return_ticks = trident.return_ticks.saturating_add(1);
        }
    }
    super::arrow::abstract_tick(world, players, id);
}

/// `ThrownTrident.getLoyaltyFromItem`: the stack's `trident_return_acceleration`, clamped to
/// [0, 127].
pub fn loyalty(stack: &ItemStack) -> i32 {
    // A linear `add` draws nothing: a scratch random stands in for the entity's.
    let mut random = crate::util::java_random::JavaRandom::new(0);
    crate::enchant::process_item_value("trident_return_acceleration", stack, stack, 0, &mut random)
        .clamp(0, 127)
}

/// The trident fields of record `id`, mutable.
fn trident_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut super::TridentState> {
    match &mut super::get_mut(world, id)?.kind {
        ProjectileKind::Trident(trident) => Some(trident),
        _ => None,
    }
}

/// `dealtDamage = true` when `dealt`.
fn set_dealt(world: &mut dyn BlockWorld, id: i32, dealt: bool) {
    if dealt && let Some(trident) = trident_mut(world, id) {
        trident.dealt_damage = true;
    }
}

/// What the return reads about the owner.
struct OwnerFacts {
    /// `isAcceptibleReturnOwner`: alive, and not a spectator player.
    acceptable: bool,
    /// The eye position.
    eyes: Vec3,
    /// The box width (`getBbWidth`).
    width: f64,
}

/// `getEyeY`: the feet plus the float eye height widened (1.62f, not the double 1.62), from a
/// player's feet and eye heights.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla's float eye height"
)]
fn eye_y(feet: f64, eyes: f64) -> f64 {
    feet + f64::from((eyes - feet) as f32)
}

/// The owner's facts (a player from the port, a record from the store).
fn owner_facts(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    owner: EntityRef,
) -> Option<OwnerFacts> {
    match owner {
        EntityRef::Player(id) => players.living(id).map(|living| OwnerFacts {
            acceptable: living.alive && !living.spectator,
            eyes: Vec3::new(
                living.eyes.x,
                eye_y(living.feet.y, living.eyes.y),
                living.eyes.z,
            ),
            width: living.bounding_box[3] - living.bounding_box[0],
        }),
        EntityRef::Stored(id) => world.context_ref().entities.get(id).map(|entity| {
            let eye_height = f64::from(crate::entity::mob::eye_height_of(entity));
            let pos = entity.base.pos;
            OwnerFacts {
                acceptable: entity.base.is_alive(),
                eyes: Vec3::new(pos.x, pos.y + eye_height, pos.z),
                width: f64::from(entity.base.width),
            }
        }),
    }
}

/// `ThrownTrident.onHitEntity` (B19): the damage (Paper's `damage`, 8.0 by default) through
/// the stack's `damage` effects (Impaling never matches a player), source `trident`, `dealt
/// damage` set; on a hurt, the stack's post-attack effects and, on a player, the weapon's
/// knockback; then (every victim takes side effects) `item.trident.hit` and the REVERSE
/// deflection with powers (0.02, 0.2, 0.02) (X1 S14).
pub(super) fn on_hit_entity(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    target: EntityRef,
) {
    let Some((_, _, arrow)) = parts(world.as_dyn(), id) else {
        return;
    };
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Paper's (float) baseDamage"
    )]
    let damage = arrow.base_damage as f32;
    let stack = arrow.item.clone();
    let resolved = owner(world.as_dyn(), &*players, id);
    let source = projectile_source("minecraft:trident", id, resolved);
    let damage = weapon_value(world, "damage", &stack, id, target, &source, damage);
    set_dealt(world, id, true);
    // A boat or crystal the hit removes keeps its position for the effects (Channeling).
    let before = match target {
        EntityRef::Stored(record) if !is_living_mob(world.as_dyn(), record) => {
            Some(facts_of(world.as_dyn(), target))
        }
        _ => None,
    };
    let hurt = hurt_target(world, players, id, target, source.clone(), damage);
    if hurt {
        post_attack_effects_on(world, players, Some(&stack), target, before, &source);
        if alive(world.as_dyn(), id) {
            do_knockback(world, players, id, target, &source);
        }
    }
    if !alive(world.as_dyn(), id) {
        return;
    }
    play_sound(world, id, TRIDENT_HIT_SOUND, 1.0, 1.0);
    deflect(
        world,
        id,
        Deflection::Reverse {
            powers: TRIDENT_REVERSE_POWERS,
        },
        None,
        false,
    );
}
