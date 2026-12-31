//! Explosions (M10 design D19, D20; EN §1.11): `ServerExplosion.explode` in vanilla's steps,
//! with Paper's changes.
//!
//! 1. **Positions** ([`calculate_positions`]): for each of the 1352 points on the surface of a
//!    16³ grid, a unit direction and a power `radius × (0.7 + nextFloat() × 0.6)` from the level
//!    random; from the centre, while the power is positive: stop outside the build height; a
//!    non-air block or a fluid costs `(max(block resistance, fluid resistance) + 0.3) × 0.3`
//!    (water and lava resist 100; the Nether portal of a TNT that went through one costs
//!    nothing and is never listed); the first time a position is still under power its block is
//!    judged once: it is listed when Paper calls it destroyable ([`is_destroyable`]) and it is
//!    not air (air is listed only for a fire explosion); a moving piston that is its piston's
//!    own part also lists the base behind it (Paper's headless-piston fix); then a 0.3 step and
//!    a 0.225 loss. This is Paper's ray walk (its collision optimisations): the list is in
//!    discovery order, ray by ray, and holds no air, so the `explode` packet's block count and
//!    the shuffle of step 3 see only real blocks.
//! 2. **Entities** ([`hurt_entities`]): with a radius of at least 1e-5, every entity in the
//!    box `centre ± (2r + 1)` (floored) in query order except the source, alive and not
//!    spectating (Paper); items are skipped when the explosion does not affect block-like
//!    entities, block-attached entities also when the direct source is in water, and boats
//!    and minecarts when a mob is behind it while `mob_griefing` is off. Within `2r` (feet distance): the direction from the centre to the eyes (a
//!    TNT: its position), the exposure ([`seen_percent`]), the damage
//!    `((1 − d) e)² + (1 − d) e) / 2 × 7 × 2r + 1` ([`damage_amount`]) through the hurt rules
//!    (players: [`EntityEvent::PlayerHurt`]), then the push `(1 − d) e` along the direction.
//!    The ender dragon follows Paper: no hit of its own; within its reach each of its parts
//!    in the box takes one, from the part's distance and the dragon's exposure (no reach
//!    check per part), and the dragon is pushed once.
//!    26.3 pushes every victim (players: [`EntityEvent::PlayerPush`]; records: their motion
//!    and `needs_sync`) and records a player's knockback for the packet when it is neither
//!    spectating nor flying in creative. 26.4 pushes only what `isPushedByExplosions`
//!    allows (not a passenger; a player also not spectating or flying in creative): a victim
//!    controlled by a player has its impulse recorded for that player's `add_entity_motion`,
//!    and the server simulates the push only when `canSimulateMovement` answers so (a
//!    vehicle ridden by a player is simulated by the rider's client).
//! 3. **Blocks** (an interaction other than KEEP): the list is shuffled with the level random,
//!    then Paper walks it backwards keeping the non-air positions; each position's block runs
//!    its `on_explosion_hit` ([`default_on_explosion_hit`]: `spawnAfterBreak` (ore experience
//!    for a player-caused blast, a silverfish from an infested block), the loot into the
//!    16-stack collectors, air with flags 3, `was_exploded`, where TNT chains); the collected
//!    stacks pop at their positions afterwards (`block_drops`).
//! 4. **Fire** (fire explosions): each listed position, with `nextInt(3) == 0`, air above a
//!    solid-render block, becomes fire (flags 3).
//! 5. **The packet work** ([`EntityEvent::Explode`]): pushed last, so the application sends
//!    `explode` to every player within 64 blocks after the explosion's spawns and removals
//!    (D20, S2: killed items' removals, chained TNT, drops, `explode`; the caller's own
//!    removal follows).
//!
//! The block count is the size of the final list (Paper's non-air list when blocks are
//! touched, the raw position set for KEEP).
//!
//! # The decision point after the damage (26.4)
//!
//! `ServerExplosion.hurtEntities` reads `isPushedByExplosions`, the controlling passenger and
//! `canSimulateMovement` after the victim's `hurtServer`. A stored victim is hurt at once in
//! Plank, so its decision reads the post-hurt record (a victim its own blast killed keeps the
//! 26.4 impulse, while `push_stored` refuses a dead victim's motion). A player's hurt is
//! an [`EntityEvent::PlayerHurt`] drained later, so the player's decision uses its pre-hurt
//! facts: in vanilla nothing in the hurt changes a player's spectator, creative-flying or
//! passenger state (`die` does not dismount), whereas Plank's death dismounts the player at
//! once (`player/death.rs`) - judging after the deferred hurt would push a dead ex-rider
//! vanilla does not push. The application still runs the hurt before the push (the events
//! drain in order) and sends every `add_entity_motion` before the `explode` packets.
//!
//! # Known differences (design §5)
//!
//! * Loot tables roll with the level random even when they name a random sequence (the
//!   sequences live with the application's interaction state).
//! * Frames, paintings and visible armour stands are hurt (not pushed) when the explosion
//!   affects block-like entities (v1.0).
//!
//! # M10b (design B28, B29)
//!
//! [`ExplosionParams`] carries the damage calculator's settings ([`ExplosionDamage`], vanilla's
//! `SimpleExplosionDamageCalculator` for wind charges, Wind Burst and the wind charged effect),
//! the packet's visuals ([`ExplosionVisuals`], copied into [`ExplosionOutcome::visuals`]) and
//! whether the explosion is a wind charge's ([`ExplosionParams::sets_impulse`]). M10's callers
//! keep their behaviour with [`ExplosionDamage::DEFAULT`], [`ExplosionVisuals::DEFAULT`] and
//! no impulse: every term below is the identity for them.
//!
//! * **Positions**: with immune blocks the resistance is 3 600 000 for a block of the tag and
//!   nothing for every other block or fluid (the rays cross them for free).
//! * **Entities**: the knockback multiplier is the calculator's (a simple calculator gives a
//!   flying player 0); without damage and with a multiplier of 0 the exposure is 0 (not
//!   computed); damage only when the calculator damages entities; the push is
//!   `(1 − d) × exposure × multiplier`. Projectiles and area effect clouds are victims like any
//!   entity: a projectile's hurt only marks its velocity for a sync (fireballs and wind charges
//!   not even that), a cloud's does nothing; arrows and tridents in the ground and wind charges
//!   are never pushed; a redirectable projectile (`#redirectable_projectile`: large fireballs
//!   and wind charges) takes the damage source's causing entity as its owner (a player owner
//!   through [`ExplosionOutcome::redirected_to_players`], the application knowing the UUID).
//! * **`onExplosionHit`**: every player victim is listed in [`ExplosionOutcome::hit_players`]
//!   with its position; the application sets the impulse context of each (B29: a wind charge's
//!   explosion sets the impact there with a grace of at least 40, any other explosion zeroes the
//!   grace).
//! * **TRIGGER**: the block reactions are [`crate::blocks::wind_trigger`]'s.

use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_types::{BlockPos, Vec3};

use super::flags::UpdateFlags;
use super::{BlockWorld, Direction, Rules, relative};
use crate::entity::events::EntityEvent;
use crate::entity::physics::inside;
use crate::entity::physics::shapes::CollisionContext;
use crate::entity::projectile::ProjectileKind;
use crate::entity::static_entity::{StaticKind, armor_stand};
use crate::entity::{EntityKind, EntityRef, index::IndexEntry};
use crate::fluids::state::fluid_state;
use crate::living::damage::DamageSource;
use crate::loot::random::RandomSource;
use crate::world::game_event::{GameEvent, GameEventContext};
use judged::{Judged, States};
use reader::Reader;

mod judged;
mod reader;

/// `Explosion.BlockInteraction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockInteraction {
    /// `KEEP`: no block breaks.
    Keep,
    /// `DESTROY`: blocks break and drop everything (TNT without `tnt_explosion_drop_decay`).
    Destroy,
    /// `DESTROY_WITH_DECAY`: drops decay by `1 / radius`.
    DestroyWithDecay,
    /// `TRIGGER_BLOCK`: wind charges toggle blocks (M10b).
    TriggerBlock,
}

/// What an explosion is (`ServerExplosion`'s constructor arguments).
#[derive(Debug, Clone, PartialEq)]
pub struct ExplosionParams {
    /// The centre.
    pub center: Vec3,
    /// The radius (`power`).
    pub radius: f32,
    /// A fire explosion (respawn anchors in the overworld, fireballs in M10b).
    pub fire: bool,
    /// What happens to blocks.
    pub interaction: BlockInteraction,
    /// The exploding entity (excluded from the victims), if any.
    pub source: Option<EntityRef>,
    /// The indirect source when the caller resolved it (a projectile's living owner):
    /// [`indirect_source`] answers it before the source entity's own rules. `None` when the
    /// caller knows none.
    pub indirect_source: Option<EntityRef>,
    /// The damage source (`None`: `explosion` from the source entity, or a block explosion).
    pub damage_source: Option<DamageSource>,
    /// The damage calculator's settings (M10b B28).
    pub damage: ExplosionDamage,
    /// The `explode` packet's particles and sound (M10b B28).
    pub particles: ExplosionVisuals,
    /// The explosion is a thrown or summoned wind charge's (`ServerPlayer.onExplosionHit`
    /// checks that the source is a `minecraft:wind_charge`): the players it reaches get an
    /// impulse context (M10b B29); any other explosion zeroes their impulse grace.
    pub sets_impulse: bool,
}

impl ExplosionParams {
    /// A wind charge's burst at `center` (B27, X1 S7): radius 1.2, no fire, TRIGGER, the wind
    /// charge's calculator ([`ExplosionDamage::WIND_CHARGE`]), the wind visuals, the impulse;
    /// `source` is the charge.
    pub const fn wind_charge(center: Vec3, source: Option<EntityRef>) -> Self {
        Self {
            center,
            radius: WIND_CHARGE_RADIUS,
            fire: false,
            interaction: BlockInteraction::TriggerBlock,
            source,
            damage_source: None,
            damage: ExplosionDamage::WIND_CHARGE,
            particles: ExplosionVisuals::WIND,
            sets_impulse: true,
            indirect_source: None,
        }
    }

    /// A breeze wind charge's burst at `center` (M11c2 BR): radius 3, no fire, TRIGGER, the
    /// abstract wind charge's calculator ([`ExplosionDamage::WIND`]), the breeze visuals, no
    /// impulse context (only a plain wind charge sets one); `source` is the charge.
    pub const fn breeze_wind_charge(center: Vec3, source: Option<EntityRef>) -> Self {
        Self {
            center,
            radius: BREEZE_WIND_CHARGE_RADIUS,
            fire: false,
            interaction: BlockInteraction::TriggerBlock,
            source,
            damage_source: None,
            damage: ExplosionDamage::WIND,
            particles: ExplosionVisuals::BREEZE,
            sets_impulse: false,
            indirect_source: None,
        }
    }
}

/// The radius of a wind charge's burst.
pub const WIND_CHARGE_RADIUS: f32 = 1.2;
/// `BreezeWindCharge.RADIUS`.
pub const BREEZE_WIND_CHARGE_RADIUS: f32 = 3.0;
/// The blocks wind explosions cannot affect (`#minecraft:blocks_wind_charge_explosions`).
pub const WIND_IMMUNE_BLOCKS: &str = "minecraft:blocks_wind_charge_explosions";
/// The resistance of an immune block (`SimpleExplosionDamageCalculator`).
pub const IMMUNE_RESISTANCE: f32 = 3_600_000.0;

/// The damage calculator of an explosion (M10b B28: `ExplosionDamageCalculator` or
/// `SimpleExplosionDamageCalculator`'s settings).
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches of the calculators"
)]
pub struct ExplosionDamage {
    /// Entities are damaged (wind charges and Wind Burst: no).
    pub damages_entities: bool,
    /// The knockback multiplier (wind charges 1.22; Wind Burst 1.2 / 1.75 / 2.2).
    pub knockback_multiplier: f32,
    /// The block tag whose blocks the explosion cannot affect (without `#`; wind charges
    /// `minecraft:blocks_wind_charge_explosions`).
    pub immune_blocks: Option<&'static str>,
    /// A simple calculator: a flying player's knockback multiplier is 0 (M10's calculator:
    /// `false`, flying players are pushed).
    pub spares_flying_players: bool,
    /// A TNT that went through a portal (`PrimedTnt.USED_PORTAL_DAMAGE_CALCULATOR`): the
    /// Nether portal block neither resists the blast nor breaks.
    pub used_portal: bool,
    /// A primed TNT minecart (`MinecartTNT`): rails, and every block with a rail on it,
    /// neither resist the blast (their fluid included) nor break.
    pub spares_rails: bool,
    /// A position whose resistance is fixed whatever is there (the respawn anchor's own cell
    /// when water would flow into it: `Blocks.WATER.getExplosionResistance()`).
    pub resistance_override: Option<(BlockPos, f32)>,
}

impl ExplosionDamage {
    /// M10's calculator: damaging, knockback × 1.0, no immune blocks.
    pub const DEFAULT: Self = Self {
        damages_entities: true,
        knockback_multiplier: 1.0,
        immune_blocks: None,
        spares_flying_players: false,
        used_portal: false,
        spares_rails: false,
        resistance_override: None,
    };

    /// A thrown or summoned wind charge's calculator (`WindCharge`): no damage, knockback ×
    /// 1.22, the wind-immune blocks.
    pub const WIND_CHARGE: Self = Self {
        damages_entities: false,
        knockback_multiplier: 1.22,
        immune_blocks: Some(WIND_IMMUNE_BLOCKS),
        spares_flying_players: true,
        used_portal: false,
        spares_rails: false,
        resistance_override: None,
    };

    /// `AbstractWindCharge`'s calculator (breeze charges, the wind charged effect's burst): no
    /// damage, knockback × 1.0, the wind-immune blocks.
    pub const WIND: Self = Self {
        damages_entities: false,
        knockback_multiplier: 1.0,
        immune_blocks: Some(WIND_IMMUNE_BLOCKS),
        spares_flying_players: true,
        used_portal: false,
        spares_rails: false,
        resistance_override: None,
    };

    /// `PrimedTnt.USED_PORTAL_DAMAGE_CALCULATOR`: the TNT went through a portal, so Nether
    /// portal blocks are crossed without resistance and left standing.
    pub const USED_PORTAL: Self = Self {
        used_portal: true,
        ..Self::DEFAULT
    };

    /// The calculator of a primed TNT minecart's own explosion.
    pub const PRIMED_TNT_CART: Self = Self {
        spares_rails: true,
        ..Self::DEFAULT
    };

    /// Wind Burst's calculator at `level` (`enchantment/wind_burst.json`): no damage, the
    /// knockback multiplier 1.2 / 1.75 / 2.2 (beyond: `1.5 + 0.35 × (level − 1)`), the
    /// wind-immune blocks.
    pub fn wind_burst(level: i32) -> Self {
        let knockback_multiplier = match level {
            1 => 1.2,
            2 => 1.75,
            3 => 2.2,
            #[allow(clippy::cast_precision_loss, reason = "enchantment levels are small")]
            _ => 1.5 + 0.35 * (level - 1) as f32,
        };
        Self {
            knockback_multiplier,
            ..Self::WIND
        }
    }

    /// `getBlockExplosionResistance`: with immune blocks, 3 600 000 for a block of the tag and
    /// `None` for anything else; otherwise [`block_resistance`]. The Nether portal of a
    /// used-portal TNT is crossed for free (`Optional.empty()`).
    pub fn resistance(&self, state: u16) -> Option<f32> {
        if self.used_portal && is_nether_portal(state) {
            return None;
        }
        match self.immune_blocks {
            Some(tag) => {
                crate::blocks::families::state::in_tag(state, tag).then_some(IMMUNE_RESISTANCE)
            }
            None => block_resistance(state),
        }
    }

    /// `shouldBlockExplode`: false only for the Nether portal of a used-portal TNT (the
    /// block is not added to the blast's set).
    pub fn should_block_explode(&self, state: u16) -> bool {
        !(self.used_portal && is_nether_portal(state))
    }

    /// [`ExplosionDamage::resistance`] with the position known: a fixed resistance at the
    /// override position wins (the respawn anchor's cell in water), whatever is there.
    pub fn resistance_at(&self, pos: BlockPos, state: u16) -> Option<f32> {
        match self.resistance_override {
            Some((at, resistance)) if at == pos => Some(resistance),
            _ => self.resistance(state),
        }
    }

    /// `getKnockbackMultiplier` for an entity (`flying`: a player flying with its abilities).
    pub fn knockback_multiplier_for(&self, flying: bool) -> f32 {
        if flying && self.spares_flying_players {
            0.0
        } else {
            self.knockback_multiplier
        }
    }
}

impl Default for ExplosionDamage {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The `explode` packet's visuals (M10b B28).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExplosionVisuals {
    /// The particle of a small explosion (a `minecraft:particle_type` key).
    pub small: &'static str,
    /// The particle of a large explosion.
    pub large: &'static str,
    /// The default block particles (`poof` × 0.5, `smoke`) go; `false`: the empty list (wind
    /// charges).
    pub block_particles: bool,
    /// The sound (a `minecraft:sound_event` key).
    pub sound: &'static str,
}

impl ExplosionVisuals {
    /// TNT-like visuals (M10's packet): `explosion` / `explosion_emitter`, the default block
    /// particles, `entity.generic.explode`.
    pub const DEFAULT: Self = Self {
        small: "minecraft:explosion",
        large: "minecraft:explosion_emitter",
        block_particles: true,
        sound: "minecraft:entity.generic.explode",
    };

    /// A wind charge's and Wind Burst's visuals (X1 S7): `gust_emitter_small` /
    /// `gust_emitter_large`, no block particles, `entity.wind_charge.wind_burst`.
    pub const WIND: Self = Self {
        small: "minecraft:gust_emitter_small",
        large: "minecraft:gust_emitter_large",
        block_particles: false,
        sound: "minecraft:entity.wind_charge.wind_burst",
    };

    /// A breeze charge's and the wind charged effect's visuals: the wind ones with
    /// `entity.breeze.wind_burst`.
    pub const BREEZE: Self = Self {
        sound: "minecraft:entity.breeze.wind_burst",
        ..Self::WIND
    };
}

impl Default for ExplosionVisuals {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// What an explosion did, for the `explode` packet (D20) and the callers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExplosionOutcome {
    /// The centre.
    pub center: Vec3,
    /// The radius.
    pub radius: f32,
    /// The blocks the explosion listed, in processing order.
    pub blocks: Vec<BlockPos>,
    /// The knockback recorded for players (not spectating, not creative-flying), by entity id.
    pub knockback: Vec<(i32, Vec3)>,
    /// Whether the explosion interacted with blocks (the particle choice).
    pub interacts_with_blocks: bool,
    /// The source entity is silent: the packet asks the client not to play the sound.
    pub silent: bool,
    /// The packet's particles and sound (M10b B28, from [`ExplosionParams::particles`]).
    pub visuals: ExplosionVisuals,
    /// Every player the explosion reached (`onExplosionHit`), with its position then, in hit
    /// order (M10b B29; creative fliers included).
    pub hit_players: Vec<(i32, Vec3)>,
    /// The explosion is a wind charge's (from [`ExplosionParams::sets_impulse`]).
    pub sets_impulse: bool,
    /// Redirectable projectiles whose new owner is a player, as `(projectile, player)` entity
    /// ids: the application writes the player's UUID as the owner.
    pub redirected_to_players: Vec<(i32, i32)>,
    /// The impulse 26.4 sends as `add_entity_motion`, `(pushed entity, controlling passenger or
    /// itself, plain push)`: one per pushed entity, whatever the explode packet's range.
    pub motions: Vec<(i32, i32, Vec3)>,
}

impl ExplosionOutcome {
    /// `isSmall`: a radius below 2 or no block interaction (the `explosion` particle instead of
    /// the emitter).
    pub fn is_small(&self) -> bool {
        self.radius < 2.0 || !self.interacts_with_blocks
    }

    /// The block count of the packet.
    pub fn block_count(&self) -> i32 {
        i32::try_from(self.blocks.len()).unwrap_or(i32::MAX)
    }
}

/// The drops of the blocks an explosion breaks, merged into stacks of up to 16 per position
/// (`ServerExplosion.addOrAppendStack`), popped after the blocks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExplosionDrops {
    /// `(position, stack)` collectors, in creation order.
    pub stacks: Vec<(BlockPos, ItemStack)>,
}

/// The most items a collector holds (`ServerExplosion`'s merge cap).
pub const COLLECTOR_CAP: i32 = 16;
/// Fluids' explosion resistance (water and lava).
pub const FLUID_RESISTANCE: f32 = 100.0;
/// The squared range of the `explode` packet (`distanceToSqr < 4096`).
pub const PACKET_RANGE_SQ: f64 = 4096.0;

/// The block interaction of a TNT explosion (`ExplosionInteraction.TNT`):
/// `DESTROY_WITH_DECAY` with `tnt_explosion_drop_decay`, else `DESTROY`.
pub const fn tnt_interaction(rules: &Rules) -> BlockInteraction {
    if rules.tnt_explosion_drop_decay {
        BlockInteraction::DestroyWithDecay
    } else {
        BlockInteraction::Destroy
    }
}

/// The block interaction of a block explosion (`ExplosionInteraction.BLOCK`: beds, respawn
/// anchors): `DESTROY_WITH_DECAY` with `block_explosion_drop_decay`, else `DESTROY`.
pub const fn block_interaction(rules: &Rules) -> BlockInteraction {
    if rules.block_explosion_drop_decay {
        BlockInteraction::DestroyWithDecay
    } else {
        BlockInteraction::Destroy
    }
}

/// The block interaction of a mob explosion (`ExplosionInteraction.MOB`): KEEP without
/// `mob_griefing`, else by `mob_explosion_drop_decay`.
pub const fn mob_interaction(rules: &Rules) -> BlockInteraction {
    if !rules.mob_griefing {
        BlockInteraction::Keep
    } else if rules.mob_explosion_drop_decay {
        BlockInteraction::DestroyWithDecay
    } else {
        BlockInteraction::Destroy
    }
}

/// `Explosion.getIndirectSourceEntity`: the caller's resolved owner (a projectile's living
/// owner), else a TNT's owner, a living source itself (a mob's or a player's), otherwise
/// nobody.
pub fn indirect_source(world: &dyn BlockWorld, explosion: &ExplosionParams) -> Option<EntityRef> {
    if let Some(source) = explosion.indirect_source {
        return Some(source);
    }
    match explosion.source? {
        player @ EntityRef::Player(_) => Some(player),
        EntityRef::Stored(id) => match &world.context_ref().entities.get(id)?.kind {
            EntityKind::PrimedTnt(tnt) => tnt.owner_ref,
            // `case LivingEntity livingEntity -> livingEntity`.
            EntityKind::Mob(_) => Some(EntityRef::Stored(id)),
            _ => None,
        },
    }
}

/// The explosion's damage source: the given one, else `damageSources().explosion(this)`:
/// `player_explosion` when both a direct and an indirect source exist, else `explosion`.
///
/// A source without a position of its own carries its direct entity's
/// (`DamageSource.getSourcePosition` reads it from the entity object, which keeps it after
/// its removal): a player's hurt is applied after a fireball, wither skull or cart has left
/// the store. The `damage_event` packet of a source with entities sends no position.
pub fn damage_source(world: &dyn BlockWorld, explosion: &ExplosionParams) -> DamageSource {
    let mut source = explosion.damage_source.clone().unwrap_or_else(|| {
        let causing = indirect_source(world, explosion);
        let kind = if explosion.source.is_some() && causing.is_some() {
            "minecraft:player_explosion"
        } else {
            "minecraft:explosion"
        };
        DamageSource {
            kind: kind.to_owned(),
            direct: explosion.source,
            causing,
            position: None,
        }
    });
    if source.position.is_none()
        && let Some(EntityRef::Stored(id)) = source.direct
    {
        source.position = world.context_ref().entities.get(id).map(|e| e.base.pos);
    }
    source
}

/// `ServerExplosion.explode` (D19); see the module documentation.
#[allow(
    clippy::needless_pass_by_value,
    reason = "D19 fixes the signature (the W0 seam other packages call)"
)]
pub fn explode(world: &mut dyn BlockWorld, params: ExplosionParams) -> ExplosionOutcome {
    // `this.level.gameEvent(this.source, GameEvent.EXPLODE, this.center)` first.
    let context = params
        .source
        .map_or_else(GameEventContext::default, GameEventContext::of);
    world.post_game_event(GameEvent::EXPLODE, params.center, &context);
    let interacts = params.interaction != BlockInteraction::Keep;
    let mut outcome = ExplosionOutcome {
        center: params.center,
        radius: params.radius,
        interacts_with_blocks: interacts,
        silent: source_silent(world.as_dyn(), &params),
        visuals: params.particles,
        sets_impulse: params.sets_impulse,
        ..ExplosionOutcome::default()
    };
    // CraftBukkit: an explosion smaller than 0.1 does nothing (the packet still goes out).
    if params.radius >= 0.1 {
        let mut positions = calculate_positions(world, &params);
        hurt_entities(world, &params, &mut outcome);
        if interacts {
            positions = interact_with_blocks(world, &params, positions);
        }
        if params.fire {
            create_fire(world, &positions);
        }
        outcome.blocks = positions;
    }
    world
        .context()
        .events
        .entities
        .push(EntityEvent::Explode(Box::new(outcome.clone())));
    outcome
}

/// Whether the source entity is silent.
fn source_silent(world: &dyn BlockWorld, params: &ExplosionParams) -> bool {
    match params.source {
        Some(EntityRef::Stored(id)) => world
            .context_ref()
            .entities
            .get(id)
            .is_some_and(|e| e.base.silent),
        _ => false,
    }
}

// =============================================================================================
// Positions
// =============================================================================================

/// Paper's `Block.isDestroyable` under the settings of `world`: with
/// `allow-permanent-block-break-exploits` every block is.
pub fn is_destroyable_in(world: &dyn BlockWorld, state: u16) -> bool {
    let unsupported = world.context_ref().environment.unsupported;
    unsupported.allow_permanent_block_break_exploits || is_destroyable(state)
}

/// Paper's `Block.isDestroyable` (with `allow-permanent-block-break-exploits` off): every
/// block but bedrock, end portal frames, end portals, end gateways, command blocks, barriers,
/// structure blocks and jigsaws.
pub fn is_destroyable(state: u16) -> bool {
    !matches!(
        plank_data::blocks::block_of_state(state).map_or("", |b| b.name),
        "minecraft:bedrock"
            | "minecraft:end_portal_frame"
            | "minecraft:end_portal"
            | "minecraft:end_gateway"
            | "minecraft:command_block"
            | "minecraft:repeating_command_block"
            | "minecraft:chain_command_block"
            | "minecraft:barrier"
            | "minecraft:structure_block"
            | "minecraft:jigsaw"
    )
}

/// Whether `state` is a Nether portal block (`Blocks.NETHER_PORTAL`).
fn is_nether_portal(state: u16) -> bool {
    crate::blocks::families::state::name(state) == "minecraft:nether_portal"
}

/// `ExplosionDamageCalculator.getBlockExplosionResistance`: `None` for air without a fluid,
/// else the larger of the block's and the fluid's resistance.
pub fn block_resistance(state: u16) -> Option<f32> {
    let fluid = fluid_state(state);
    let air = plank_data::blocks::is_air(state);
    if air && fluid.is_empty() {
        return None;
    }
    let block = if air {
        0.0
    } else {
        plank_data::physics::block_of_state(state).map_or(0.0, |b| b.explosion_resistance)
    };
    let fluid = if fluid.is_empty() {
        0.0
    } else {
        FLUID_RESISTANCE
    };
    Some(block.max(fluid))
}

/// `Mth.floor` of a coordinate, saturating like Java (0 for NaN): Java's own truncate and
/// step down, which needs no library call where the processor has no rounding instruction.
#[inline]
#[allow(clippy::cast_possible_truncation, reason = "Java's Mth.floor")]
fn floor(value: f64) -> i32 {
    let truncated = value as i32;
    if value < f64::from(truncated) {
        truncated.saturating_sub(1)
    } else {
        truncated
    }
}

/// The part of `value` above its [`f64::floor`], `value - value.floor()`.
#[inline]
fn fraction(value: f64) -> f64 {
    if value.abs() < 2_147_483_647.0 {
        value - f64::from(floor(value))
    } else {
        value - value.floor()
    }
}

/// `BlockPos.containing`.
fn containing(x: f64, y: f64, z: f64) -> BlockPos {
    BlockPos::new(floor(x), floor(y), floor(z))
}

/// `ServerExplosion.calculateExplodedPositions` as Paper runs it (step 1 of the module
/// documentation): the positions in discovery order. Draws one `nextFloat` of the level random
/// per ray.
#[allow(clippy::cast_precision_loss, reason = "grid indices below 16")]
pub fn calculate_positions(world: &mut dyn BlockWorld, params: &ExplosionParams) -> Vec<BlockPos> {
    let mut list = Vec::new();
    let mut reader = Reader::default();
    let mut states = States::new(world.as_dyn(), params);
    let center = params.center;
    let mut judged = Judged::around(center, params.radius);
    for j in 0..16 {
        for k in 0..16 {
            for l in 0..16 {
                if !(j == 0 || j == 15 || k == 0 || k == 15 || l == 0 || l == 15) {
                    continue;
                }
                let mut dx = f64::from(j as f32 / 15.0 * 2.0 - 1.0);
                let mut dy = f64::from(k as f32 / 15.0 * 2.0 - 1.0);
                let mut dz = f64::from(l as f32 / 15.0 * 2.0 - 1.0);
                let length = (dx * dx + dy * dy + dz * dz).sqrt();
                dx /= length;
                dy /= length;
                dz /= length;
                let draw = world.context().random.next_float();
                let mut power = params.radius * (0.7 + draw * 0.6);
                let (mut x, mut y, mut z) = (center.x, center.y, center.z);
                let step = f64::from(0.3_f32);
                while power > 0.0 {
                    let pos = containing(x, y, z);
                    let Some(state) = reader.state_in_bounds(world.as_dyn(), pos) else {
                        break;
                    };
                    let spared =
                        params.damage.spares_rails && rail_at_or_above(world.as_dyn(), pos, state);
                    let judgement = states.of(state);
                    let resistance = match params.damage.resistance_override {
                        Some((at, resistance)) if at == pos => Some(resistance),
                        _ => judgement.resistance,
                    };
                    if let Some(resistance) = resistance {
                        let resistance = if spared { 0.0 } else { resistance };
                        power -= (resistance + 0.3) * 0.3;
                    }
                    // Only a position that would be listed is remembered: whether it would
                    // is the same at every visit.
                    if power > 0.0 && !spared && judgement.listable && judged.insert(pos) {
                        list.push(pos);
                        // It may write the moving piston's block entity.
                        reader.forget();
                        headless_piston_base(world, state, pos, &mut list);
                    }
                    x += dx * step;
                    y += dy * step;
                    z += dz * step;
                    power -= 0.225_000_01;
                }
            }
        }
    }
    list
}

/// Whether `state`, at `pos`, or the block above it is a rail (`#minecraft:rails`), as the
/// level holds it now.
fn rail_at_or_above(world: &dyn BlockWorld, pos: BlockPos, state: u16) -> bool {
    let is_rail = |state| crate::blocks::families::state::in_static_tag(state, "minecraft:rails");
    let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
    is_rail(state) || (world.in_valid_bounds(above) && is_rail(world.state(above)))
}

/// Paper's headless-piston fix: a moving piston that is its piston's own part adds the
/// position behind it (against its facing).
fn headless_piston_base(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    list: &mut Vec<BlockPos>,
) {
    let unsupported = world.context_ref().environment.unsupported;
    if unsupported.allow_headless_pistons
        || crate::blocks::families::state::name(state) != "minecraft:moving_piston"
    {
        return;
    }
    if let Some(moving) = crate::piston::moving::get(world, pos)
        && moving.source
    {
        let facing =
            crate::blocks::families::state::get_dir(state, "facing").unwrap_or(moving.direction);
        list.push(relative(pos, facing.opposite()));
    }
}

// =============================================================================================
// Entities
// =============================================================================================

/// What an explosion's source is, as the wind rules see it: `EntityTypes.WIND_CHARGE` or
/// `EntityTypes.BREEZE_WIND_CHARGE` (`canTriggerBlocks` tests the breeze one,
/// `shouldAffectBlocklikeEntities` both).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindSource {
    /// No wind charge (any other entity, or none).
    Other,
    /// A thrown or summoned wind charge.
    WindCharge,
    /// A breeze's wind charge.
    BreezeWindCharge,
}

/// The [`WindSource`] of an explosion's source entity.
pub fn wind_source(world: &dyn BlockWorld, source: Option<EntityRef>) -> WindSource {
    let Some(EntityRef::Stored(id)) = source else {
        return WindSource::Other;
    };
    match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Projectile(projectile)) => match &projectile.kind {
            ProjectileKind::WindCharge(charge) if charge.breeze => WindSource::BreezeWindCharge,
            ProjectileKind::WindCharge(_) => WindSource::WindCharge,
            _ => WindSource::Other,
        },
        _ => WindSource::Other,
    }
}

/// `ServerExplosion.shouldAffectBlocklikeEntities`: with `mob_griefing`, every explosion but a
/// wind charge's; without, only the destroying interactions. Both wind charge kinds count as
/// wind; any other source (a living body's Wind Charged burst, TNT, a fireball) does not.
pub fn affects_blocklike_entities(world: &dyn BlockWorld, params: &ExplosionParams) -> bool {
    let rules = &world.context_ref().rules;
    let not_wind = wind_source(world, params.source) == WindSource::Other;
    if rules.mob_griefing {
        not_wind
    } else {
        matches!(
            params.interaction,
            BlockInteraction::Destroy | BlockInteraction::DestroyWithDecay
        ) && not_wind
    }
}

/// `ExplosionDamageCalculator.getEntityDamageAmount`: with `x = (1 − d) e`, the damage is
/// `(x² + x) / 2 × 7 × 2r + 1`, where `d` is the feet distance over `2r` and `e` the exposure.
#[allow(
    clippy::cast_possible_truncation,
    clippy::manual_midpoint,
    reason = "vanilla's formula and (float) cast"
)]
pub fn damage_amount(radius: f32, distance: f64, seen: f32) -> f32 {
    let diameter = radius * 2.0;
    let d = distance / f64::from(diameter);
    let e = (1.0 - d) * f64::from(seen);
    ((e * e + e) / 2.0 * 7.0 * f64::from(diameter) + 1.0) as f32
}

/// `Vec3.normalize`: zero below a length of 1e-5.
fn normalize(v: Vec3) -> Vec3 {
    let length = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    if length < f64::from(1.0e-5_f32) {
        Vec3::ZERO
    } else {
        Vec3::new(v.x / length, v.y / length, v.z / length)
    }
}

/// A victim as the explosion sees it.
struct Victim {
    entity: EntityRef,
    feet: Vec3,
    /// The eyes, or a TNT's position.
    aim: Vec3,
    bounding_box: Aabb,
    context: CollisionContext,
    /// A player recorded for the packet.
    recorded: bool,
    /// A player flying with its abilities (a simple calculator spares it).
    flying: bool,
}

/// The victims of the explosion, in query order (step 2 of the module documentation).
#[allow(clippy::too_many_lines, reason = "one arm per kind of victim")]
fn victims(world: &dyn BlockWorld, params: &ExplosionParams, source_wet: bool) -> Vec<Victim> {
    let area = victim_area(params);
    let blocklike = affects_blocklike_entities(world.as_dyn(), params);
    // `VehicleEntity.ignoreExplosion`: boats and minecarts, against a mob without griefing.
    let vehicles_ignore = !world.context_ref().rules.mob_griefing && mob_behind(world, params);
    let entities = &world.context_ref().entities;
    let source = params.source.map(EntityRef::id);
    let mut out = Vec::new();
    for entry in entities.query(&area, |entry| Some(entry.id()) != source) {
        match entry {
            IndexEntry::Player(id) => {
                let Some(facts) = world.players().iter().find(|p| p.entity_id == id) else {
                    continue;
                };
                if facts.spectator || !facts.alive {
                    continue;
                }
                out.push(Victim {
                    entity: EntityRef::Player(id),
                    feet: facts.feet,
                    aim: facts.eyes,
                    bounding_box: facts.bounding_box,
                    context: CollisionContext {
                        entity: Some(EntityRef::Player(id)),
                        entity_bottom: facts.feet.y,
                        descending: facts.sneaking,
                        ..CollisionContext::empty()
                    },
                    recorded: !facts.creative_flying,
                    flying: facts.creative_flying,
                });
            }
            IndexEntry::Entity(id) => {
                let Some(entity) = entities.get(id) else {
                    continue;
                };
                let base = &entity.base;
                let aim = match &entity.kind {
                    // `ignoreExplosion`: an end crystal is never ignored (it has no
                    // override); block-attached entities (leash knots too), and visible armor
                    // stands, are hit when the explosion reaches block-like entities, the
                    // former only when the direct source is not in water.
                    EntityKind::Static(stored) => {
                        let hit = match stored.kind() {
                            Some(StaticKind::EndCrystal) => true,
                            Some(kind) if kind.is_block_attached() => blocklike && !source_wet,
                            Some(StaticKind::ArmorStand) => blocklike && !stored.is_invisible(),
                            _ => false,
                        };
                        if !hit {
                            continue;
                        }
                        eyes(entity)
                    }
                    EntityKind::Item(_) if !blocklike => continue,
                    EntityKind::Vehicle(_) if vehicles_ignore => continue,
                    EntityKind::PrimedTnt(_) => base.pos,
                    _ => eyes(entity),
                };
                if !is_alive_victim(entity) {
                    continue;
                }
                let falling = matches!(entity.kind, EntityKind::FallingBlock(_));
                out.push(Victim {
                    entity: EntityRef::Stored(id),
                    feet: base.pos,
                    aim,
                    bounding_box: entity.bounding_box(),
                    context: CollisionContext::of_entity(EntityRef::Stored(id), base, falling),
                    recorded: false,
                    flying: false,
                });
            }
        }
    }
    out
}

/// Whether the explosion's indirect source is a mob (`getIndirectSourceEntity() instanceof
/// Mob`): [`indirect_source`]'s answer, and for a projectile whose caller resolved no owner
/// (a wind charge) the owner it names, if that is a mob.
fn mob_behind(world: &dyn BlockWorld, params: &ExplosionParams) -> bool {
    let entities = &world.context_ref().entities;
    let is_mob = |id| {
        entities
            .get(id)
            .is_some_and(|e| matches!(e.kind, EntityKind::Mob(_)))
    };
    if let Some(cause) = indirect_source(world, params) {
        return matches!(cause, EntityRef::Stored(id) if is_mob(id));
    }
    let Some(EntityRef::Stored(id)) = params.source else {
        return false;
    };
    let owner = match entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Projectile(projectile)) => projectile.common.owner,
        _ => None,
    };
    owner.is_some_and(|uuid| {
        entities.iter().any(|e| {
            e.base.uuid == uuid && e.base.is_alive() && matches!(e.kind, EntityKind::Mob(_))
        })
    })
}

/// `getDirectSourceEntity().isInWater()`: what the source's last fluid update found. A player
/// and a vehicle keep no such mark here, so their box is asked now.
fn source_in_water(world: &mut dyn BlockWorld, params: &ExplosionParams) -> bool {
    match params.source {
        None => false,
        Some(player @ EntityRef::Player(_)) => {
            crate::entity::physics::fluid::update_fluid_state(world, player).in_water
        }
        Some(EntityRef::Stored(id)) => match world.context_ref().entities.get(id) {
            Some(entity) if matches!(entity.kind, EntityKind::Vehicle(_)) => {
                crate::entity::physics::fluid::touches_water(world.as_dyn(), id)
            }
            entity => entity.is_some_and(|entity| entity.base.physics.in_water),
        },
    }
}

/// The box victims are looked for in: `centre ± (2r + 1)`, floored.
fn victim_area(params: &ExplosionParams) -> [f64; 6] {
    let reach = f64::from(params.radius * 2.0);
    let c = params.center;
    [
        f64::from(floor(c.x - reach - 1.0)),
        f64::from(floor(c.y - reach - 1.0)),
        f64::from(floor(c.z - reach - 1.0)),
        f64::from(floor(c.x + reach + 1.0)),
        f64::from(floor(c.y + reach + 1.0)),
        f64::from(floor(c.z + reach + 1.0)),
    ]
}

/// Paper's hurt of a multipart victim (the ender dragon): the dragon takes no hit of its own.
/// Each of its parts inside the box takes one, in part order, with the amount from the
/// part's own distance and the dragon's exposure `seen`. A part has no reach check: the
/// amount of a far one can be below 0.01, which the dragon's hurt refuses. The parts are
/// never victims themselves, and the push is the dragon's, once.
fn hurt_parts(
    world: &mut dyn BlockWorld,
    parent: i32,
    params: &ExplosionParams,
    seen: f32,
    source: &DamageSource,
) {
    let hits: Vec<(i32, f32)> = world
        .context_ref()
        .entities
        .parts_in(&victim_area(params))
        .into_iter()
        .filter(|part| part.parent == parent)
        .map(|part| {
            let distance = part.pos.distance_squared(params.center).sqrt();
            (part.id, damage_amount(params.radius, distance, seen))
        })
        .collect();
    for (part, amount) in hits {
        hurt_stored(world, part, source, amount);
    }
}

/// `Entity.getEyePosition`, which the push of every victim but primed TNT aims at.
fn eyes(entity: &crate::entity::Entity) -> Vec3 {
    let pos = entity.base.pos;
    let eye = crate::entity::mob::eye_height_of(entity);
    Vec3::new(pos.x, pos.y + f64::from(eye), pos.z)
}

/// Paper's filter of the victim list, `Entity::isAlive`: not removed, and for a living entity
/// (a mob, an armor stand) health above 0. A dead one that has not been removed yet is no
/// victim. Spectators are no victims either; only players can be spectators.
fn is_alive_victim(entity: &crate::entity::Entity) -> bool {
    entity.base.is_alive()
        && match &entity.kind {
            EntityKind::Mob(mob) => mob.living.health > 0.0,
            EntityKind::Static(stored) if stored.kind() == Some(StaticKind::ArmorStand) => {
                stored.raw.float("Health").is_none_or(|health| health > 0.0)
            }
            _ => true,
        }
}

/// The entity id of a victim.
const fn victim_id(victim: &Victim) -> i32 {
    match victim.entity {
        EntityRef::Player(target) => target,
        EntityRef::Stored(id) => id,
    }
}

/// `Entity.isPushedByExplosions` (26.4): an entity that rides something is not pushed, and a
/// player is also not pushed when spectating or flying in creative (`Player`'s override).
/// Read after the victim's damage, as `ServerExplosion.hurtEntities` does.
fn is_pushed_by_explosions(world: &dyn BlockWorld, entity: EntityRef) -> bool {
    match entity {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|facts| facts.entity_id == id)
            .is_some_and(|facts| {
                !facts.spectator && !facts.creative_flying && facts.vehicle.is_none()
            }),
        EntityRef::Stored(id) => world
            .context_ref()
            .entities
            .get(id)
            .is_some_and(|entity| entity.base.vehicle.is_none()),
    }
}

/// `Entity.getControllingPassengerOrSelf() instanceof ServerPlayer`: the player controlling
/// the victim, if any. A player answers itself (`Player` has no controlling-passenger
/// override); a stored vehicle answers the first passenger when the riding rules make it a
/// controlling player (a saddled horse, a boat, a steered pig, ...).
fn player_controller(world: &dyn BlockWorld, entity: EntityRef) -> Option<i32> {
    match entity {
        EntityRef::Player(id) => Some(id),
        EntityRef::Stored(id) => {
            let record = world.context_ref().entities.get(id)?;
            let can_carry_player = match &record.kind {
                EntityKind::Mob(_) => true,
                EntityKind::Vehicle(vehicle) => {
                    matches!(
                        vehicle.kind,
                        crate::entity::vehicle::VehicleKind::Boat { .. }
                    )
                }
                _ => false,
            };
            can_carry_player
                .then(|| crate::entity::riding::controlling_player_in(world, id))
                .flatten()
        }
    }
}

/// `Entity.canSimulateMovement` on a server (26.4): a player's move simulation is
/// `AUTHORITATIVE_SIDE_AND_SERVER`, which answers true there; a stored entity's is
/// `AUTHORITATIVE_SIDE`, i.e. `!isClientAuthoritative` (false exactly when the rider chain
/// reaches a player: that player's client simulates it), except the kinds that simulate on
/// both sides (TNT, items, falling blocks, projectiles, experience orbs).
fn can_simulate_movement(world: &dyn BlockWorld, entity: EntityRef) -> bool {
    match entity {
        EntityRef::Player(_) => true,
        EntityRef::Stored(id) => {
            let Some(record) = world.context_ref().entities.get(id) else {
                return false;
            };
            match &record.kind {
                EntityKind::PrimedTnt(_)
                | EntityKind::Item(_)
                | EntityKind::FallingBlock(_)
                | EntityKind::Projectile(_)
                | EntityKind::ExperienceOrb(_) => true,
                _ => !is_client_authoritative(world, id),
            }
        }
    }
}

/// `Entity.isClientAuthoritative` (26.4): a player is; any other entity is when its
/// controlling passenger is (so a boat or a saddled horse ridden by a player is simulated by
/// that player's client).
fn is_client_authoritative(world: &dyn BlockWorld, id: i32) -> bool {
    if player_controller(world, EntityRef::Stored(id)).is_some() {
        return true;
    }
    crate::entity::mount::controlling_passenger(world, id)
        .is_some_and(|rider| is_client_authoritative(world, rider))
}

/// Applies a victim's push: a player's `Entity.pushFromExplosion` is the `PlayerPush`
/// request (and 26.3's recorded knockback for the `explode` packet), a stored victim's is
/// [`push_stored`].
fn push_victim(
    world: &mut dyn BlockWorld,
    victim: &Victim,
    push: Vec3,
    modern: bool,
    outcome: &mut ExplosionOutcome,
) {
    match victim.entity {
        EntityRef::Player(target) => {
            world
                .context()
                .events
                .entities
                .push(EntityEvent::PlayerPush {
                    target,
                    motion: push,
                });
            if !modern && victim.recorded {
                outcome.knockback.push((target, push));
            }
        }
        EntityRef::Stored(id) => push_stored(world, id, push),
    }
}

/// `LivingEntity.getAttributeValue(Attributes.EXPLOSION_KNOCKBACK_RESISTANCE)` of a
/// victim: a player's snapshot value (Blast Protection included), a stored mob's own,
/// 0 for anything else.
fn explosion_knockback_resistance(world: &dyn BlockWorld, entity: EntityRef) -> f64 {
    match entity {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|facts| facts.entity_id == id)
            .map_or(0.0, |facts| facts.explosion_knockback_resistance),
        EntityRef::Stored(id) => {
            let store = &world.context_ref().entities;
            match store.get(id).map(|entity| &entity.kind) {
                Some(EntityKind::Mob(mob)) => mob
                    .living
                    .attributes
                    .value("minecraft:explosion_knockback_resistance"),
                _ => store.get(id).map_or(0.0, |entity| {
                    armor_stand::resistance(entity, "minecraft:explosion_knockback_resistance")
                }),
            }
        }
    }
}

/// `ServerExplosion.hurtEntities` (step 2 of the module documentation).
pub fn hurt_entities(
    world: &mut dyn BlockWorld,
    params: &ExplosionParams,
    outcome: &mut ExplosionOutcome,
) {
    if params.radius < 1.0e-5 {
        return;
    }
    // 26.4's push rules (`isPushedByExplosions`, the impulse packet and
    // `canSimulateMovement`); 26.3 pushes every victim.
    let modern = plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4);
    let diameter = f64::from(params.radius * 2.0);
    let center = params.center;
    let source = damage_source(world.as_dyn(), params);
    let source_wet = source_in_water(world, params);
    for victim in victims(world.as_dyn(), params, source_wet) {
        // Only the removal is asked again: health is asked when the list is made (as in
        // Paper), so a victim this blast kills is still pushed.
        if let EntityRef::Stored(id) = victim.entity {
            let store = &world.context_ref().entities;
            let alive = store
                .resolve(id)
                .and_then(|record| store.get(record))
                .is_some_and(|e| e.base.is_alive());
            if !alive {
                continue;
            }
        }
        // M11c2 WD: `Warden.ignoreExplosion` while digging or emerging.
        if crate::entity::mob::kinds::warden::ignores_explosion(world.as_dyn(), victim.entity) {
            continue;
        }
        let distance = victim.feet.distance_squared(center).sqrt();
        let d = distance / diameter;
        if d > 1.0 {
            continue;
        }
        let direction = normalize(Vec3::new(
            victim.aim.x - center.x,
            victim.aim.y - center.y,
            victim.aim.z - center.z,
        ));
        let calculator = params.damage;
        let multiplier = calculator.knockback_multiplier_for(victim.flying);
        let seen = if !calculator.damages_entities && multiplier == 0.0 {
            0.0
        } else {
            seen_percent(
                world.as_dyn(),
                center,
                &victim.bounding_box,
                &victim.context,
            )
        };
        if calculator.damages_entities {
            let amount = damage_amount(params.radius, distance, seen);
            match victim.entity {
                EntityRef::Player(target) => {
                    world
                        .context()
                        .events
                        .entities
                        .push(EntityEvent::PlayerHurt {
                            target,
                            source: source.clone(),
                            amount,
                        });
                }
                EntityRef::Stored(id) if !world.context_ref().entities.part_ids(id).is_empty() => {
                    hurt_parts(world, id, params, seen, &source);
                }
                EntityRef::Stored(id) => hurt_stored(world, id, &source, amount),
            }
        }
        // `Attributes.EXPLOSION_KNOCKBACK_RESISTANCE` (Blast Protection on players,
        // the victim record's own value on stored victims): unclamped, as vanilla.
        let resistance = explosion_knockback_resistance(world.as_dyn(), victim.entity);
        let strength = (1.0 - d) * f64::from(seen) * f64::from(multiplier) * (1.0 - resistance);
        let push = Vec3::new(
            direction.x * strength,
            direction.y * strength,
            direction.z * strength,
        );
        // 26.3 pushes every victim. 26.4 asks `isPushedByExplosions` (a passenger, a
        // spectator or a creative flier is not pushed), sends the impulse of a
        // player-controlled victim to that player (`add_entity_motion`) and simulates the
        // push on the server only when `canSimulateMovement` answers so (the rider's client
        // simulates a vehicle ridden by a player). Every decision is taken after the
        // victim's own damage, as `ServerExplosion.hurtEntities` does.
        if modern {
            if is_pushed_by_explosions(world.as_dyn(), victim.entity) {
                let controller = player_controller(world.as_dyn(), victim.entity);
                if let Some(player) = controller {
                    outcome.motions.push((victim_id(&victim), player, push));
                }
                if controller.is_none() || can_simulate_movement(world.as_dyn(), victim.entity) {
                    push_victim(world, &victim, push, modern, outcome);
                }
            }
        } else {
            push_victim(world, &victim, push, modern, outcome);
        }
        if let EntityRef::Player(target) = victim.entity {
            outcome.hit_players.push((target, victim.feet));
        }
        if let EntityRef::Stored(id) = victim.entity
            && is_redirectable(world.as_dyn(), id)
        {
            redirect(world, params, &source, id, outcome);
        }
    }
}

/// `hurtServer` of a stored victim: a projectile only marks its velocity for a sync unless it
/// is invulnerable (`Projectile.hurtServer`; fireballs and wind charges do nothing), a cloud
/// does nothing, anything else follows [`inside::hurt_stored`].
pub(crate) fn hurt_stored(world: &mut dyn BlockWorld, id: i32, source: &DamageSource, amount: f32) {
    // M11c2 MP: a child hitbox has no record of its own; the mob pipeline routes the hit to
    // its parent with the part's rule.
    if world.context_ref().entities.is_part(id) {
        crate::entity::mob::living::hurt_stored(world, id, source, amount);
        return;
    }
    // A shulker bullet's own hurtServer destroys it (with its hurt sound) whatever the source:
    // the generic projectile branch below would only mark its velocity for a sync.
    if crate::entity::projectile::shulker_bullet::is_bullet(world.as_dyn(), id) {
        crate::entity::projectile::shulker_bullet::hurt_server(world, id);
        return;
    }
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    match &entity.kind {
        EntityKind::Projectile(projectile) => {
            let hurting = matches!(
                projectile.kind,
                ProjectileKind::SmallFireball(_)
                    | ProjectileKind::LargeFireball(_)
                    | ProjectileKind::WindCharge(_)
            );
            if !hurting && !entity.base.invulnerable {
                entity.base.sync_velocity = true;
            }
            return;
        }
        EntityKind::AreaEffectCloud(_)
        | EntityKind::Lightning(_)
        | EntityKind::Fangs(_)
        | EntityKind::Display(_)
        | EntityKind::Interaction(_)
        | EntityKind::Marker => return,
        // v1.0: frames, paintings and armor stands take their own rules.
        EntityKind::Static(_) => {
            crate::entity::static_entity::hurt(world, id, source);
            return;
        }
        // M11a: mobs take the living damage pipeline (MB).
        EntityKind::Mob(_) => {
            crate::entity::mob::living::hurt_stored(world, id, source, amount);
            return;
        }
        _ => {}
    }
    inside::hurt_stored(world, id, source, amount);
}

/// `pushFromExplosion` of a stored victim still in the level: the motion grows by `push`
/// (finite only) and the record syncs; arrows and tridents in the ground and wind charges
/// ignore pushes.
fn push_stored(world: &mut dyn BlockWorld, id: i32, push: Vec3) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let pushable = match &entity.kind {
        EntityKind::Projectile(projectile) => match &projectile.kind {
            ProjectileKind::Arrow(arrow) | ProjectileKind::SpectralArrow(arrow) => !arrow.in_ground,
            ProjectileKind::Trident(trident) => !trident.arrow.in_ground,
            ProjectileKind::WindCharge(_) => false,
            _ => true,
        },
        // `BlockAttachedEntity.push` does nothing (Paper) and a crystal stays where it is; an
        // armor stand is a living entity and is pushed.
        EntityKind::Static(_) => armor_stand::is_armor_stand(entity),
        _ => true,
    };
    if pushable
        && entity.base.is_alive()
        && push.x.is_finite()
        && push.y.is_finite()
        && push.z.is_finite()
    {
        let m = entity.base.motion;
        entity.base.motion = Vec3::new(m.x + push.x, m.y + push.y, m.z + push.z);
        entity.base.needs_sync = true;
    }
}

/// Whether the stored entity `id` is a projectile of `#redirectable_projectile` (large
/// fireballs and wind charges; breeze charges are M11).
fn is_redirectable(world: &dyn BlockWorld, id: i32) -> bool {
    match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Projectile(projectile)) => matches!(
            projectile.kind,
            ProjectileKind::LargeFireball(_) | ProjectileKind::WindCharge(_)
        ),
        _ => false,
    }
}

/// `projectile.setOwner(damageSource.getEntity())` for the redirectable projectile `id`: the
/// causing entity of `source` (an explosion whose source is a projectile and whose damage
/// source was not given: the projectile's own owner, its UUID being all the domain knows of
/// it); a player owner goes to the outcome for the application.
fn redirect(
    world: &mut dyn BlockWorld,
    params: &ExplosionParams,
    source: &DamageSource,
    id: i32,
    outcome: &mut ExplosionOutcome,
) {
    let owner = match (params.damage_source.is_none(), params.source) {
        (true, Some(EntityRef::Stored(exploding))) => {
            match world.context_ref().entities.get(exploding).map(|e| &e.kind) {
                Some(EntityKind::Projectile(projectile)) => Some(projectile.common.owner),
                _ => None,
            }
        }
        _ => None,
    };
    let owner = match (owner, source.causing) {
        (Some(uuid), _) => uuid,
        (None, None) => None,
        (None, Some(EntityRef::Player(player))) => {
            outcome.redirected_to_players.push((id, player));
            return;
        }
        (None, Some(EntityRef::Stored(causing))) => world
            .context_ref()
            .entities
            .get(causing)
            .map(|e| e.base.uuid),
    };
    if let Some(EntityKind::Projectile(projectile)) =
        world.context().entities.get_mut(id).map(|e| &mut e.kind)
    {
        projectile.common.owner = owner;
    }
}

/// `ServerExplosion.getSeenPercent(centre, entity)` as Paper's Moonrise runs it: the share
/// of the points of a grid over the entity's box (steps `1 / (2 × size + 1)` per axis,
/// centred laterally, the offset folded into the start and one fused multiply-add per
/// axis) from which a collider ray to the centre (no fluids) misses every block.
pub fn seen_percent(
    world: &dyn BlockWorld,
    center: Vec3,
    aabb: &Aabb,
    context: &CollisionContext,
) -> f32 {
    let sx = 1.0 / ((aabb[3] - aabb[0]) * 2.0 + 1.0);
    let sy = 1.0 / ((aabb[4] - aabb[1]) * 2.0 + 1.0);
    let sz = 1.0 / ((aabb[5] - aabb[2]) * 2.0 + 1.0);
    let gx = (1.0 - (1.0 / sx).floor() * sx) / 2.0;
    let gz = (1.0 - (1.0 / sz).floor() * sz) / 2.0;
    if sx < 0.0 || sy < 0.0 || sz < 0.0 {
        return 0.0;
    }
    // Moonrise: the lateral offsets folded into the starts, then one fused multiply-add
    // per axis (one rounding; the two-rounding form flips rays grazing a shadow edge).
    let (diff_x, diff_y, diff_z) = (aabb[3] - aabb[0], aabb[4] - aabb[1], aabb[5] - aabb[2]);
    let (off_x, off_z) = (gx + aabb[0], gz + aabb[2]);
    let mut seen = 0_u16;
    let mut total = 0_u16;
    let mut reader = Reader::default();
    // With nothing but air between the points and the centre every ray misses.
    let from_box = [
        [off_x, off_x + diff_x],
        [aabb[1], aabb[1] + diff_y],
        [off_z, off_z + diff_z],
    ];
    if all_air(world, &mut reader, center, from_box) {
        return 1.0;
    }
    let mut fx: f64 = 0.0;
    while fx <= 1.0 {
        let from_x = fx.mul_add(diff_x, off_x);
        let mut fy: f64 = 0.0;
        while fy <= 1.0 {
            let from_y = fy.mul_add(diff_y, aabb[1]);
            let mut fz: f64 = 0.0;
            while fz <= 1.0 {
                let from = Vec3::new(from_x, from_y, fz.mul_add(diff_z, off_z));
                if !collider_hit(world, &mut reader, from, center, context) {
                    seen = seen.saturating_add(1);
                }
                total = total.saturating_add(1);
                fz += sz;
            }
            fy += sy;
        }
        fx += sx;
    }
    if total == 0 {
        return 0.0;
    }
    f32::from(seen) / f32::from(total)
}

/// The most cells [`all_air`] reads before the rays are the cheaper way.
const AIR_BOX_CELLS: i64 = 1_024;

/// Whether every cell a ray of [`seen_percent`] could visit is air: the cells of the box
/// around the ray starts (`from`, the two ends per axis) and the centre, widened as the walk
/// lengthens its segments (1e-7 of each) and by 1e-6 for the rounding of its steps. `false`
/// also for a box too large or not finite: the rays answer then.
fn all_air(world: &dyn BlockWorld, reader: &mut Reader, center: Vec3, from: [[f64; 2]; 3]) -> bool {
    let mut low = [0; 3];
    let mut high = [0; 3];
    let mut cells = 1_i64;
    for (axis, to) in [center.x, center.y, center.z].into_iter().enumerate() {
        let [a, b] = from[axis];
        // Past the horizontal world limit, and no coordinate the walk could overflow on.
        if ![a, b, to].iter().all(|v| v.abs() < 1.0e8) {
            return false;
        }
        let (min, max) = (a.min(b).min(to), a.max(b).max(to));
        let margin = 1.0e-7 * (max - min) + 1.0e-6;
        low[axis] = floor(min - margin);
        high[axis] = floor(max + margin);
        cells = cells.saturating_mul(i64::from(high[axis]) - i64::from(low[axis]) + 1);
    }
    if cells > AIR_BOX_CELLS {
        return false;
    }
    // Bottom up: the ground is what a box most often holds.
    (low[1]..=high[1]).all(|y| {
        (low[2]..=high[2]).all(|z| {
            (low[0]..=high[0])
                .all(|x| plank_data::blocks::is_air(reader.state(world, BlockPos::new(x, y, z))))
        })
    })
}

/// `Level.clip(new ClipContext(from, to, COLLIDER, NONE, entity))` reduced to hit or miss:
/// the cells along the segment (lengthened by 1e-7 of itself at both ends, Moonrise's walk)
/// until one holds a collision box the segment starts inside or enters.
fn collider_hit(
    world: &dyn BlockWorld,
    reader: &mut Reader,
    from: Vec3,
    to: Vec3,
    context: &CollisionContext,
) -> bool {
    const EPSILON: f64 = 1.0e-7;
    let adjust = [
        EPSILON * (from.x - to.x),
        EPSILON * (from.y - to.y),
        EPSILON * (from.z - to.z),
    ];
    if adjust.iter().all(|&a| a == 0.0) {
        return false;
    }
    let start = [from.x + adjust[0], from.y + adjust[1], from.z + adjust[2]];
    let end = [to.x - adjust[0], to.y - adjust[1], to.z - adjust[2]];
    let mut cell = start.map(floor);
    let mut step = [0; 3];
    let mut delta = [f64::MAX; 3];
    let mut next = [0.0; 3];
    for axis in 0..3 {
        let diff = end[axis] - start[axis];
        step[axis] = if diff > 0.0 {
            1
        } else if diff < 0.0 {
            -1
        } else {
            0
        };
        if step[axis] != 0 {
            delta[axis] = f64::from(step[axis]) / diff;
        }
        let frac = fraction(start[axis]);
        next[axis] = delta[axis] * if diff > 0.0 { 1.0 - frac } else { frac };
    }
    loop {
        let pos = BlockPos::new(cell[0], cell[1], cell[2]);
        if cell_hit(world, reader, pos, from, to, context) {
            return true;
        }
        if next[0] > 1.0 && next[1] > 1.0 && next[2] > 1.0 {
            return false;
        }
        let axis = if next[0] < next[1] {
            if next[0] < next[2] { 0 } else { 2 }
        } else if next[1] < next[2] {
            1
        } else {
            2
        };
        cell[axis] += step[axis];
        next[axis] += delta[axis];
    }
}

/// `VoxelShape.clip` of the collision shape at `pos` reduced to hit or miss.
fn cell_hit(
    world: &dyn BlockWorld,
    reader: &mut Reader,
    pos: BlockPos,
    from: Vec3,
    to: Vec3,
    context: &CollisionContext,
) -> bool {
    let state = reader.state(world, pos);
    if plank_data::blocks::is_air(state) {
        return false;
    }
    let shapes = world
        .behaviour()
        .collision_shape_for(world, state, pos, context);
    if shapes.is_empty() {
        return false;
    }
    let diff = Vec3::new(to.x - from.x, to.y - from.y, to.z - from.z);
    if diff.x * diff.x + diff.y * diff.y + diff.z * diff.z < 1.0e-7 {
        return false;
    }
    let (px, py, pz) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    let test = Vec3::new(
        from.x + diff.x * 0.001,
        from.y + diff.y * 0.001,
        from.z + diff.z * 0.001,
    );
    shapes.iter().any(|b| {
        let moved = [
            b[0] + px,
            b[1] + py,
            b[2] + pz,
            b[3] + px,
            b[4] + py,
            b[5] + pz,
        ];
        let inside = (moved[0]..moved[3]).contains(&test.x)
            && (moved[1]..moved[4]).contains(&test.y)
            && (moved[2]..moved[5]).contains(&test.z);
        inside || inside::clip(&moved, from, to).is_some()
    })
}

// =============================================================================================
// Blocks
// =============================================================================================

/// `Util.shuffle(list, random)`: from the end, each slot swaps with `nextInt(j)`.
fn shuffle(list: &mut [BlockPos], random: &mut dyn RandomSource) {
    for j in (2..=list.len()).rev() {
        let bound = i32::try_from(j).unwrap_or(i32::MAX);
        let k = usize::try_from(random.next_int_bounded(bound)).unwrap_or(0);
        list.swap(j - 1, k);
    }
}

/// `ServerExplosion.interactWithBlocks` with Paper's list (step 3 of the module
/// documentation). Returns the processed list.
fn interact_with_blocks(
    world: &mut dyn BlockWorld,
    params: &ExplosionParams,
    mut positions: Vec<BlockPos>,
) -> Vec<BlockPos> {
    shuffle(&mut positions, &mut world.context().random);
    let list: Vec<BlockPos> = positions
        .iter()
        .rev()
        .copied()
        .filter(|&pos| {
            !plank_data::blocks::is_air(world.state(pos))
                && !crate::loot::drops::keeps_locked_stack(world.as_dyn(), pos)
        })
        .collect();
    let mut drops = ExplosionDrops::default();
    let behaviour = world.behaviour();
    for &pos in &list {
        let state = world.state(pos);
        behaviour.on_explosion_hit(world, state, pos, params, &mut drops);
    }
    if world.context_ref().rules.block_drops {
        for (pos, stack) in drops.stacks {
            let spawn = crate::entity::item::pop_resource(pos, &mut world.context().random);
            crate::entity::item::spawn(world, stack, &spawn);
        }
    }
    list
}

/// `ServerExplosion.addOrAppendStack`: `stack` merges into the earlier collectors (up to 16
/// items each, same item and components); what is left starts a collector at `pos`.
pub fn add_or_append(drops: &mut ExplosionDrops, mut stack: ItemStack, pos: BlockPos) {
    for (_, collected) in &mut drops.stacks {
        if crate::entity::item::are_mergeable(collected, &stack) {
            let room = collected.max_stack_size().min(COLLECTOR_CAP) - collected.count();
            let moved = room.min(stack.count()).max(0);
            if moved > 0 {
                *collected = collected.copy_with_count(collected.count() + moved);
                stack.shrink(moved);
            }
        }
        if stack.is_empty() {
            return;
        }
    }
    drops.stacks.push((pos, stack));
}

/// `BlockBehaviour.onExplosionHit`'s base: the block's loot (with `explosion_radius` when the
/// interaction decays) into `drops`, `spawnAfterBreak`, the block set to air with flags 3 and
/// `was_exploded`.
pub fn default_on_explosion_hit(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    explosion: &ExplosionParams,
    drops: &mut ExplosionDrops,
) {
    if plank_data::blocks::is_air(state) || explosion.interaction == BlockInteraction::TriggerBlock
    {
        return;
    }
    let behaviour = world.behaviour();
    if behaviour.drop_from_explosion(state, explosion) {
        // `BlockBehaviour.onExplosionHit`: `spawnAfterBreak` runs before the loot
        // (ore experience only when the indirect source is a player, a silverfish
        // from an infested block), with the empty tool.
        let drop_experience = matches!(
            indirect_source(world.as_dyn(), explosion),
            Some(EntityRef::Player(_))
        );
        let block_drops = world.context_ref().rules.block_drops;
        let mut random = world.context().random.clone();
        crate::loot::drops::spawn_after_break(
            world,
            &mut random,
            pos,
            state,
            &ItemStack::EMPTY,
            drop_experience,
            block_drops,
        );
        world.context().random = random;
        let radius = (explosion.interaction == BlockInteraction::DestroyWithDecay)
            .then_some(explosion.radius);
        for stack in explosion_loot(world, state, pos, explosion, radius) {
            add_or_append(drops, stack, pos);
        }
    }
    world.set_block_default(pos, air(), UpdateFlags::ALL);
    behaviour.was_exploded(world, state, pos, explosion);
}

/// The air state.
fn air() -> u16 {
    static AIR: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
    *AIR.get_or_init(|| plank_data::default_state!("minecraft:air").unwrap_or(0))
}

/// The loot of `state` at `pos` broken by `explosion`: origin the block's centre, the empty
/// tool, its block entity, the direct source as `this_entity`, `radius` when decaying. Drawn
/// from the level random.
fn explosion_loot(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    explosion: &ExplosionParams,
    radius: Option<f32>,
) -> Vec<ItemStack> {
    let block_entity = if crate::blocks::has_block_entity(state) {
        world.block_entity(pos).cloned()
    } else {
        None
    };
    let state = crate::loot::dropping_state(state, block_entity.as_ref());
    let Some(table) = crate::loot::block_table(state) else {
        return Vec::new();
    };
    let mut random = world.context_ref().random.clone();
    let tool = ItemStack::EMPTY;
    let stacks = {
        let ctx = crate::loot::eval::LootContext {
            world: world.as_dyn(),
            pos,
            state,
            block_entity: block_entity.as_ref(),
            tool: Some(&tool),
            entity_present: explosion.source.is_some(),
            luck: 0.0,
            maps: world.exploration_maps(),
            around: None,
        };
        crate::loot::eval::generate_exploded(table, &ctx, radius, &mut random)
    };
    world.context().random = random;
    stacks
}

/// `ServerExplosion.createFire` (step 4 of the module documentation).
fn create_fire(world: &mut dyn BlockWorld, positions: &[BlockPos]) {
    for &pos in positions {
        if world.context().random.next_int_bounded(3) != 0 {
            continue;
        }
        let below = world.state(relative(pos, Direction::Down));
        if plank_data::blocks::is_air(world.state(pos)) && is_solid_render(below) {
            let fire = crate::fire::place::get_state(world.as_dyn(), pos);
            world.set_block_default(pos, fire, UpdateFlags::ALL);
        }
    }
}

/// `BlockState.isSolidRender`.
fn is_solid_render(state: u16) -> bool {
    plank_data::light::properties(state)
        .is_some_and(|p| p.flags & plank_data::light::SOLID_RENDER != 0)
}

#[cfg(test)]
mod floor_tests;
#[cfg(test)]
mod reference_tests;
#[cfg(test)]
mod tests;
