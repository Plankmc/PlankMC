//! The damage pipeline (M10 design D23, DM §1.2 with Paper's form): the gates, the cooldown
//! branch, `actually_hurt` (armor, resistance, enchantment protection, absorption,
//! exhaustion, combat record, health), kill credit, `damage_event`, `mark_hurt`, knockback,
//! `hurt_animation`, the totem, death or the hurt sound.
//!
//! Domain rules hurting a player (explosions, anvils, stalactites) push
//! [`crate::entity::events::EntityEvent::PlayerHurt`]; the application runs [`hurt`] for it
//! during the drain. `/damage` and `/kill` call the same entry.
//!
//! What the pipeline tells the application, in order, through [`LivingEvents`](super::LivingEvents):
//! [`LivingEvent::CombatEnter`] (the first hurt by a living cause),
//! [`LivingEvent::HealthChanged`] at each `setHealth` (Paper's lone `max_health` snapshot,
//! D33), [`LivingEvent::DamageEvent`], [`LivingEvent::MotionChanged`] (`markHurt`),
//! [`LivingEvent::HurtAnimation`], the totem's effect events and entity event 35, then
//! [`LivingEvent::Died`] (Paper plays the death sound inside the death) or the hurt
//! [`LivingEvent::Sound`]. Armor that breaks raises its slot's break entity event.
//!
//! Not here: statistics and advancements (D4), mob kill credit (M11).
//!
//! M10b: the knockback direction of a full hurt is the direct entity's
//! [`SourceEntity::hurt_knockback`] when it has one (projectiles, B16), else the source's
//! position as in M10.
//!
//! Blocking (M10b B40–B42, X2 S5, S7, S14) in Paper's form ([`crate::combat::shield`]): a dry
//! run on the amount clamped at 0 decides whether anything is blocked; the share actually
//! taken off is resolved on the amount after the freezing and helmet factors and the damage
//! cooldown's `lastHurt` (`lastHurt` keeps the amount minus that share); the blocking item's
//! effects (durability, the disable, a partial block's push) run inside `actually_hurt` after
//! the armor's durability. A blocked hit is never marked hurt, gets no `hurt_animation` and
//! is not a success (`success = !blocked`, no `lastDamageSource`); when it took full damage
//! the item's block sound replaces the `damage_event` (unless the item broke on the block),
//! the default knockback runs only when part of it went through, and the hurt sound plays as
//! usual. The damage cooldown is set as for any hit (Paper's default
//! `skip-vanilla-damage-tick-when-shield-blocked` false).

use std::collections::HashMap;

use plank_data::game_data::PerVersion;
use plank_items::components::consume::ConsumeEffect;
use plank_items::components::equippable::EquipmentSlot;
use plank_items::components::potion::EffectDetails;
use plank_items::registry::HolderSet;
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_types::Vec3;

use super::combat_tracker::{CombatEntry, FallLocation, NamedEntity};
use super::effects::{self, MobEffectInstance};
use super::knockback::{guard_far_source, knockback};
use super::{LivingCtx, LivingEvent, LivingState, SourceEntity};
use crate::attribute::definitions::names;
use crate::combat::shield;
use crate::enchant::condition::EntityFacts;
use crate::enchant::{self, EQUIPMENT_ORDER};
use crate::entity::EntityRef;
use crate::inventory::durability::{Durability, hurt_and_break, is_damageable};
use crate::world::events::SoundSource;

/// A damage source (`DamageSource`): its type and the entities and position behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct DamageSource {
    /// The `minecraft:damage_type` key (`minecraft:fall`, `minecraft:player_attack`, ...).
    pub kind: String,
    /// `directEntity` (the arrow, the TNT, the attacker in melee).
    pub direct: Option<EntityRef>,
    /// `causingEntity` (the shooter, the TNT's owner, the attacker).
    pub causing: Option<EntityRef>,
    /// `damageSourcePosition` (explosions without an entity, blocks).
    pub position: Option<Vec3>,
}

impl DamageSource {
    /// A source of `kind` with no entity or position (`damageSources().source(kind)`).
    pub fn of(kind: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            direct: None,
            causing: None,
            position: None,
        }
    }

    /// `generic_kill` (`/kill`).
    pub fn generic_kill() -> Self {
        Self::of("minecraft:generic_kill")
    }

    /// `DamageSource.is(tag)`: the type is in the `minecraft:damage_type` tag `tag` (a full
    /// identifier without `#`).
    pub fn is_tagged(&self, tag: &str) -> bool {
        let Some(id) = plank_items::registry::id_of("minecraft:damage_type", &self.kind) else {
            return false;
        };
        plank_data::tags::registry_tag("minecraft:damage_type", tag).is_some_and(|t| t.contains(id))
    }

    /// Whether an entity stands behind the source (direct or causing).
    pub fn has_entity(&self) -> bool {
        self.direct.is_some() || self.causing.is_some()
    }
}

/// `DamageScaling`: when a damage type scales with the difficulty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DamageScaling {
    /// `never`.
    Never,
    /// `when_caused_by_living_non_player`.
    WhenCausedByLivingNonPlayer,
    /// `always`.
    Always,
}

/// `DamageEffects`: the hurt sound of a damage type for players.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DamageEffects {
    /// `hurt`.
    Hurt,
    /// `thorns`.
    Thorns,
    /// `drowning`.
    Drowning,
    /// `burning`.
    Burning,
    /// `poking`.
    Poking,
    /// `freezing`.
    Freezing,
}

impl DamageEffects {
    /// The sound event key.
    pub const fn sound(self) -> &'static str {
        match self {
            Self::Hurt => "minecraft:entity.player.hurt",
            Self::Thorns => "minecraft:enchant.thorns.hit",
            Self::Drowning => "minecraft:entity.player.hurt_drown",
            Self::Burning => "minecraft:entity.player.hurt_on_fire",
            Self::Poking => "minecraft:entity.player.hurt_sweet_berry_bush",
            Self::Freezing => "minecraft:entity.player.hurt_freeze",
        }
    }
}

/// `DeathMessageType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeathMessageType {
    /// `default`.
    Default,
    /// `fall_variants`.
    FallVariants,
    /// `intentional_game_design`.
    IntentionalGameDesign,
}

/// One `minecraft:damage_type` entry of the registry data.
#[derive(Debug, Clone, PartialEq)]
pub struct DamageType {
    /// `message_id` (`death.attack.<message id>`).
    pub message_id: String,
    /// `scaling`.
    pub scaling: DamageScaling,
    /// `exhaustion`: the food exhaustion a hurt costs.
    pub exhaustion: f32,
    /// `effects` (default `hurt`).
    pub effects: DamageEffects,
    /// `death_message_type` (default `default`).
    pub death_message_type: DeathMessageType,
}

/// The damage type `kind` from the registry data.
pub fn damage_type(kind: &str) -> Option<&'static DamageType> {
    static TYPES: PerVersion<HashMap<&'static str, DamageType>> = PerVersion::new();
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    TYPES
        .get_or_init(|| {
            plank_data::registry::registry_data("minecraft:damage_type")
                .unwrap_or_default()
                .iter()
                .filter_map(|(name, json)| Some((*name, parse_damage_type(json)?)))
                .collect()
        })
        .get(kind)
}

fn parse_damage_type(json: &str) -> Option<DamageType> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let scaling = match value.get("scaling")?.as_str()? {
        "never" => DamageScaling::Never,
        "always" => DamageScaling::Always,
        _ => DamageScaling::WhenCausedByLivingNonPlayer,
    };
    let effects = match value.get("effects").and_then(serde_json::Value::as_str) {
        Some("thorns") => DamageEffects::Thorns,
        Some("drowning") => DamageEffects::Drowning,
        Some("burning") => DamageEffects::Burning,
        Some("poking") => DamageEffects::Poking,
        Some("freezing") => DamageEffects::Freezing,
        _ => DamageEffects::Hurt,
    };
    let death_message_type = match value
        .get("death_message_type")
        .and_then(serde_json::Value::as_str)
    {
        Some("fall_variants") => DeathMessageType::FallVariants,
        Some("intentional_game_design") => DeathMessageType::IntentionalGameDesign,
        _ => DeathMessageType::Default,
    };
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the registry stores a float"
    )]
    let exhaustion = value.get("exhaustion")?.as_f64()? as f32;
    Some(DamageType {
        message_id: value.get("message_id")?.as_str()?.to_owned(),
        scaling,
        exhaustion,
        effects,
        death_message_type,
    })
}

/// What a hurt did (Paper's form of `hurtServer`'s result).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HurtOutcome {
    /// `success = !blocked` (Paper): the hurt went through.
    pub hurt: bool,
    /// The damage dealt to health and absorption after every reduction.
    pub dealt: f32,
    /// The damage a shield blocked (M10b B40).
    pub blocked: f32,
    /// The entity died (the totem did not save it).
    pub died: bool,
}

/// The damage-type tags the pipeline reads.
mod tags {
    pub const BYPASSES_INVULNERABILITY: &str = "minecraft:bypasses_invulnerability";
    pub const BYPASSES_COOLDOWN: &str = "minecraft:bypasses_cooldown";
    pub const BYPASSES_ARMOR: &str = "minecraft:bypasses_armor";
    pub const BYPASSES_EFFECTS: &str = "minecraft:bypasses_effects";
    pub const BYPASSES_RESISTANCE: &str = "minecraft:bypasses_resistance";
    pub const BYPASSES_ENCHANTMENTS: &str = "minecraft:bypasses_enchantments";
    pub const IS_FIRE: &str = "minecraft:is_fire";
    pub const IS_FALL: &str = "minecraft:is_fall";
    pub const IS_DROWNING: &str = "minecraft:is_drowning";
    pub const IS_FREEZING: &str = "minecraft:is_freezing";
    pub const DAMAGES_HELMET: &str = "minecraft:damages_helmet";
    pub const NO_IMPACT: &str = "minecraft:no_impact";
    pub const NO_KNOCKBACK: &str = "minecraft:no_knockback";
}

/// The `minecraft:mob_effect` id of `name`.
fn effect_id(name: &str) -> Option<u32> {
    plank_items::registry::id_of("minecraft:mob_effect", name)
}

/// The `minecraft:sound_event` id of `name`.
fn sound_id(name: &str) -> Option<u32> {
    plank_data::registry::static_registry("minecraft:sound_event")?.id_of(name)
}

/// Whether the entity type `entity_type` is in the `minecraft:entity_type` tag `tag`.
fn entity_type_tagged(entity_type: &str, tag: &str) -> bool {
    let Some(id) = plank_data::entities::entity_type_id(entity_type) else {
        return false;
    };
    plank_data::tags::registry_tag("minecraft:entity_type", tag)
        .is_some_and(|t| t.contains(u32::from(id)))
}

/// The entity behind `ctx` as an [`EntityRef`].
fn self_ref(ctx: &dyn LivingCtx) -> EntityRef {
    if ctx.is_player() {
        EntityRef::Player(ctx.entity_id())
    } else {
        EntityRef::Stored(ctx.entity_id())
    }
}

/// The equipment in [`EQUIPMENT_ORDER`] (the enchantment entry points' slices).
fn equipment(ctx: &dyn LivingCtx) -> Vec<ItemStack> {
    EQUIPMENT_ORDER
        .iter()
        .map(|slot| ctx.equipment(*slot).clone())
        .collect()
}

/// The entities behind a source, looked up once per hurt.
struct SourceEntities {
    causing: Option<SourceEntity>,
    direct: Option<SourceEntity>,
}

impl SourceEntities {
    fn of(ctx: &mut dyn LivingCtx, source: &DamageSource) -> Self {
        let causing = source.causing.and_then(|e| ctx.source_entity(e));
        let direct = match source.direct {
            Some(e) if Some(e) == source.causing => causing.clone(),
            Some(e) => ctx.source_entity(e),
            None => None,
        };
        Self { causing, direct }
    }
}

/// Whether `item` is in the `minecraft:item` tag `tag`.
pub(crate) fn item_tagged(item: plank_items::ItemId, tag: &'static str) -> bool {
    plank_data::tags::static_tag("minecraft:item", tag)
        .is_some_and(|tag| tag.contains(u32::from(item.raw())))
}

/// `LivingEntity.hurtServer(level, source, amount)` (and `ServerPlayer`'s and `Player`'s
/// stages) in Paper's form; see the module documentation for the events.
#[allow(clippy::too_many_lines)] // vanilla's hurt order in one place
pub fn hurt(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    amount: f32,
) -> HurtOutcome {
    let refused = HurtOutcome::default();
    let Some(kind) = damage_type(&source.kind) else {
        return refused;
    };
    let entities = SourceEntities::of(ctx, source);
    // ServerPlayer: invulnerability (base, enchantments, rules, the load window, Paper's
    // cramming), then pvp for a player cause.
    if is_invulnerable_to(state, ctx, source, entities.causing.as_ref()) {
        return refused;
    }
    let amount = if ctx.is_player() {
        match player_stage(state, ctx, source, kind, &entities, amount) {
            Some(amount) => amount,
            None => return refused,
        }
    } else {
        amount
    };
    // LivingEntity.
    if state.is_dead_or_dying() {
        return refused;
    }
    if source.is_tagged(tags::IS_FIRE)
        && effect_id("minecraft:fire_resistance").is_some_and(|id| state.effects.has(id))
    {
        return refused;
    }
    ctx.stop_sleeping();
    // Paper does not filter a zero-damage hit in `Player.hurtServer`: it gets this far and
    // wakes a sleeper, then `LivingEntity.hurtServer` refuses it for a player.
    if ctx.is_player()
        && amount == 0.0
        && plank_data::game_data::current() == plank_data::GameVersion::V26_3
    {
        return refused;
    }
    let mut amount = amount.max(0.0);
    // M10b (B40): Paper's dry run of `applyItemBlocking` on the raw amount decides the
    // outcome; the item in use is read now (`itemInUse`, the block sound's item).
    let raw = amount;
    let source_position = source
        .position
        .or_else(|| entities.direct.as_ref().map(|d| d.position));
    let item_in_use = state.use_state.item.clone();
    let blocked = shield::blocked_damage(
        state,
        ctx,
        source,
        source_position,
        raw,
        entities.direct.as_ref().map(|d| &d.weapon),
    )
    .is_some();
    // Paper 26.3 disables both factors here (`if (false && ...)`): they are modifiers
    // inside its damage event, applied to the cooldown-reduced amount in [`deal`].
    let paper = plank_data::game_data::current() == plank_data::GameVersion::V26_3;
    if !paper
        && source.is_tagged(tags::IS_FREEZING)
        && entity_type_tagged(ctx.entity_type(), "minecraft:freeze_hurts_extra_types")
    {
        amount *= 5.0;
    }
    let before_helmet = amount;
    let helmet =
        source.is_tagged(tags::DAMAGES_HELMET) && !ctx.equipment(EquipmentSlot::Head).is_empty();
    if helmet && !paper {
        amount *= 0.75;
    }
    if !amount.is_finite() {
        amount = f32::MAX;
    }
    let hit = Hit {
        raw,
        amount,
        before_helmet,
        helmet,
        source_position,
    };
    let Some(Applied {
        dealt,
        broke,
        shield_share,
        full,
        absorbed,
        resisted,
        health_damage,
    }) = deal(state, ctx, source, kind, &entities, &hit)
    else {
        return refused;
    };
    // `ENTITY_HURT_PLAYER` and `PLAYER_HURT_ENTITY` with the damage's statistics, at
    // `hurtServer`'s place after `actuallyHurt` (Paper fires them there again after
    // its duplicate inside `actuallyHurt` for a hurt a shield blocked in full).
    hurt_awards(
        ctx,
        source,
        &entities,
        raw,
        dealt,
        shield_share,
        absorbed,
        resisted,
        health_damage,
    );
    let game_time = ctx.world().game_time();
    // `resolveMobResponsibleForDamage`: a living causing entity (not `#no_anger`, nor a
    // wind charge against a wind-charge-immune type) is remembered even when the hit was
    // blocked, before the success check below. The same memory is the mob kill credit
    // (`getKillCredit`'s fallback).
    let wind_immune = source.kind == "minecraft:wind_charge"
        && entity_type_tagged(ctx.entity_type(), "minecraft:no_anger_from_wind_charge");
    if let (Some(cause), Some(causing)) = (source.causing, &entities.causing)
        && causing.living
        && !source.is_tagged("minecraft:no_anger")
        && !wind_immune
    {
        state.last_hurt_by_mob = Some((cause, game_time));
    }
    // Kill credit: a player cause is remembered for 100 ticks.
    if let (Some(cause), Some(causing)) = (source.causing, &entities.causing)
        && causing.player
    {
        state.kill_credit = Some((cause.id(), game_time));
    } else if let Some(wolf_owner) = source
        .causing
        .and_then(|cause| crate::entity::mob::living::tame_wolf_owner(ctx.world(), cause))
    {
        // `resolvePlayerResponsibleForDamage`: a tame wolf's owner is the remembered
        // player; a tame wolf with no owner reference clears the memory.
        match wolf_owner {
            Some(uuid) => {
                if let Some(owner) = ctx.world().players().iter().find(|p| p.uuid == uuid) {
                    state.kill_credit = Some((owner.entity_id, game_time));
                }
            }
            None => state.kill_credit = None,
        }
    }
    if full {
        let blocking = Blocking {
            blocked,
            // `fullyBlocked`: nothing left after the blocking (the stored `lastHurt`:
            // the amount minus the share in vanilla, Paper's computeAmount on 26.3).
            fully: blocked && state.last_hurt <= 0.0,
            // The block sound needs the item read at the start, unless it broke on the block.
            sound_item: (blocked && !broke && shield::blocks_attacks(&item_in_use).is_some())
                .then_some(&item_in_use),
        };
        full_hurt_events(state, ctx, source, &entities, &blocking, raw);
    }
    let mut died = false;
    if state.is_dead_or_dying() {
        if !check_totem(state, ctx, source) {
            died = true;
            // The killer's `killed` statistic and `player_killed_entity` trigger run in the
            // mob's death (Paper's `die` kill-credit step, before the drops are queued); a
            // killed player is handled by the application's death.
            ctx.events().push(LivingEvent::Died {
                source: source.clone(),
                silent: !full,
            });
        }
    } else if full {
        play_hurt_sound(ctx, kind);
        // 26.4 `playSecondaryHurtSound` returns early for a silent entity; 26.3 plays it.
        let silent_skip =
            plank_data::game_data::current() == plank_data::GameVersion::V26_4 && ctx.is_silent();
        if !silent_skip && let Some(sound) = secondary_hurt_sound(source) {
            let source = if ctx.is_player() {
                SoundSource::Players
            } else {
                SoundSource::Hostile
            };
            let pos = ctx.position();
            ctx.events().push(LivingEvent::LevelSound {
                sound,
                source,
                pos,
                volume: 1.0,
                pitch: 1.0,
            });
        }
    }
    // `hurtServer`: a successful hurt (`success = !blocked || damage > 0`) runs every
    // effect's `onMobHurt` (infested lets silverfish out), after the death and the hurt
    // sound.
    if !blocked || amount - shield_share > 0.0 {
        effects::on_hurt(state, ctx, source, amount);
    }
    // Paper: `success = !blocked`; only a success is remembered as the last damage.
    if !blocked {
        state.last_damage = Some((source.clone(), game_time));
    }
    observe_damage(ctx, source, dealt);
    // Paper's `Player.hurtServer`: after a successful hurt, its death included.
    if !blocked && ctx.has_shoulder_entities() {
        ctx.events().push(LivingEvent::ReleaseShoulders);
    }
    HurtOutcome {
        hurt: !blocked,
        dealt,
        blocked: shield_share,
        died,
    }
}

/// `Math.round(amount × 10)` of the damage statistics.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla narrows the rounded damage to int"
)]
fn round10(amount: f32) -> i32 {
    (amount * 10.0).round() as i32
}

/// The equipment slot names of [`EQUIPMENT_ORDER`], in order.
const SLOT_NAMES: [&str; 8] = [
    "mainhand", "offhand", "feet", "legs", "chest", "head", "body", "saddle",
];

/// The non-empty equipment of `ctx` by slot name, for an entity fact.
fn equipment_facts(ctx: &dyn LivingCtx) -> Vec<(String, ItemStack)> {
    EQUIPMENT_ORDER
        .iter()
        .zip(SLOT_NAMES)
        .filter_map(|(&slot, name)| {
            let stack = ctx.equipment(slot);
            (!stack.is_empty()).then(|| (name.to_owned(), stack.clone()))
        })
        .collect()
}

/// The fact of the victim entity.
fn victim_fact(ctx: &mut dyn LivingCtx) -> crate::award::EntityFact {
    if ctx.is_player() {
        crate::award::EntityFact {
            entity_type: "minecraft:player".to_owned(),
            position: Some(ctx.position()),
            equipment: equipment_facts(ctx),
            ..crate::award::EntityFact::default()
        }
    } else if let Some(entity) = {
        let victim_id = ctx.entity_id();
        ctx.world().context_ref().entities.get(victim_id)
    } {
        crate::entity::mob::tame::fact_of(entity)
    } else {
        crate::award::EntityFact {
            entity_type: ctx.entity_type().to_owned(),
            position: Some(ctx.position()),
            equipment: equipment_facts(ctx),
            ..crate::award::EntityFact::default()
        }
    }
}

/// The fact of a damage source's direct (`direct`) or causing entity.
fn source_fact(
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    entities: &SourceEntities,
    direct: bool,
) -> Option<crate::award::EntityFact> {
    let (reference, facts) = if direct {
        (source.direct, entities.direct.as_ref())
    } else {
        (source.causing, entities.causing.as_ref())
    };
    let reference = reference?;
    let facts = facts?;
    let mut weapon =
        (!facts.weapon.is_empty()).then(|| ("mainhand".to_owned(), facts.weapon.clone()));
    let mut fact = match reference {
        EntityRef::Player(_) => crate::award::EntityFact {
            entity_type: "minecraft:player".to_owned(),
            position: Some(facts.position),
            ..crate::award::EntityFact::default()
        },
        EntityRef::Stored(id) => ctx.world().context_ref().entities.get(id).map_or_else(
            || crate::award::EntityFact {
                entity_type: "minecraft:unknown".to_owned(),
                position: Some(facts.position),
                ..crate::award::EntityFact::default()
            },
            crate::entity::mob::tame::fact_of,
        ),
    };
    if fact.equipment("mainhand").is_none()
        && let Some(entry) = weapon.take()
    {
        fact.equipment.push(entry);
    }
    Some(fact)
}

#[cfg(test)]
thread_local! {
    /// How many damage facts [`damage_fact`] built on this test thread.
    static DAMAGE_FACTS_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_damage_fact() {
    DAMAGE_FACTS_BUILT.with(|built| built.set(built.get() + 1));
}

#[cfg(test)]
fn reset_damage_facts_built() {
    DAMAGE_FACTS_BUILT.with(|built| built.set(0));
}

#[cfg(test)]
fn damage_facts_built() -> usize {
    DAMAGE_FACTS_BUILT.with(std::cell::Cell::get)
}

/// The damage fact of one hurt, as the hurt triggers' damage predicate reads it.
#[allow(
    clippy::too_many_arguments,
    reason = "one argument per fact of the hurt"
)]
fn damage_fact(
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    entities: &SourceEntities,
    raw: f32,
    dealt: f32,
    shield_share: f32,
) -> crate::award::DamageFact {
    #[cfg(test)]
    note_damage_fact();
    crate::award::DamageFact {
        damage_type: source.kind.clone(),
        direct: source_fact(ctx, source, entities, true),
        source: source_fact(ctx, source, entities, false),
        is_direct: source.causing == source.direct,
        dealt: raw,
        taken: dealt,
        blocked: shield_share > 0.0,
    }
}

/// The hurt triggers of one applied hurt: `ENTITY_HURT_PLAYER` for a player victim and
/// `PLAYER_HURT_ENTITY` for a player cause, with the damage's facts. Fired at `hurtServer`'s
/// tail place, or inside `actuallyHurt` when a shield blocked the hurt in full (Paper
/// fires its duplicate triggers there, before the block sound).
#[allow(
    clippy::too_many_arguments,
    reason = "one argument per fact of the hurt"
)]
fn fire_hurt_triggers(
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    entities: &SourceEntities,
    raw: f32,
    taken: f32,
    shield_share: f32,
) {
    let victim_is_player = ctx.is_player();
    let victim_id = ctx.entity_id();
    let causing_player = match source.causing {
        Some(EntityRef::Player(id))
            if entities
                .causing
                .as_ref()
                .is_some_and(|causing| causing.player) =>
        {
            Some(id)
        }
        _ => None,
    };
    if victim_is_player {
        let damage = damage_fact(ctx, source, entities, raw, taken, shield_share);
        ctx.world().context().award.trigger_facts(
            victim_id,
            crate::award::trigger::ENTITY_HURT_PLAYER,
            crate::award::TriggerFacts {
                damage: Some(damage),
                ..crate::award::TriggerFacts::default()
            },
        );
    }
    if let Some(attacker) = causing_player {
        let victim = victim_fact(ctx);
        let damage = damage_fact(ctx, source, entities, raw, taken, shield_share);
        ctx.world().context().award.trigger_facts(
            attacker,
            crate::award::trigger::PLAYER_HURT_ENTITY,
            crate::award::TriggerFacts {
                entity: Some(victim),
                damage: Some(damage),
                ..crate::award::TriggerFacts::default()
            },
        );
    }
}

/// The hurt triggers and damage statistics of one applied hurt, at `hurtServer`'s place
/// (also fired inside `actuallyHurt` for a hurt a shield blocked in full: Paper reaches
/// this tail, so both firings and both blocked awards happen, in that order).
#[allow(
    clippy::too_many_arguments,
    reason = "one argument per fact of the hurt"
)]
fn hurt_awards(
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    entities: &SourceEntities,
    raw: f32,
    dealt: f32,
    shield_share: f32,
    absorbed: f32,
    resisted: f32,
    health_damage: f32,
) {
    let victim_is_player = ctx.is_player();
    let victim_id = ctx.entity_id();
    let causing_player = match source.causing {
        Some(EntityRef::Player(id))
            if entities
                .causing
                .as_ref()
                .is_some_and(|causing| causing.player) =>
        {
            Some(id)
        }
        _ => None,
    };
    fire_hurt_triggers(ctx, source, entities, raw, dealt, shield_share);
    let award = &mut ctx.world().context().award;
    if victim_is_player {
        if absorbed > 0.0 {
            award.award_stat(
                victim_id,
                crate::award::stat::DAMAGE_ABSORBED,
                round10(absorbed),
            );
        }
        if health_damage != 0.0 {
            award.award_stat(
                victim_id,
                crate::award::stat::DAMAGE_TAKEN,
                round10(health_damage),
            );
        }
        if resisted > 0.0 {
            award.award_stat(
                victim_id,
                crate::award::stat::DAMAGE_RESISTED,
                round10(resisted),
            );
        }
        if shield_share > 0.0 {
            award.award_stat(
                victim_id,
                crate::award::stat::DAMAGE_BLOCKED_BY_SHIELD,
                round10(shield_share),
            );
        }
    } else if let Some(attacker) = causing_player
        && resisted > 0.0
    {
        award.award_stat(
            attacker,
            crate::award::stat::DAMAGE_DEALT_RESISTED,
            round10(resisted),
        );
    }
    // `actuallyHurt`: the attacker's absorbed award is independent of the victim
    // being a player (only the resisted award is the else-if above).
    if absorbed > 0.0
        && let Some(attacker) = causing_player
    {
        award.award_stat(
            attacker,
            crate::award::stat::DAMAGE_DEALT_ABSORBED,
            round10(absorbed),
        );
    }
}

/// ADR 0022: the `Damaged` post-event of a hurt that went past the gates.
fn observe_damage(ctx: &mut dyn LivingCtx, source: &DamageSource, dealt: f32) {
    let victim = self_ref(ctx);
    ctx.world()
        .context()
        .observe(|| crate::hooks::Observed::Damaged {
            victim,
            cause: source.kind.clone(),
            dealt,
        });
}

/// The amounts of a hurt past the gates.
struct Hit {
    /// The amount clamped at 0 (Paper's `originalDamage` of the blocking).
    raw: f32,
    /// After the freezing and helmet factors.
    amount: f32,
    /// After the freezing factor (the helmet's durability).
    before_helmet: f32,
    /// The helmet takes durability and a quarter off.
    helmet: bool,
    /// `getSourcePosition` (the raw position, else the direct entity's).
    source_position: Option<Vec3>,
}

/// What [`deal`] did.
struct Applied {
    dealt: f32,
    broke: bool,
    shield_share: f32,
    full: bool,
    /// The absorption applied (`absorbedDamage`).
    absorbed: f32,
    /// The damage the resistance effect resisted (`damageResisted`).
    resisted: f32,
    /// The damage that reached health.
    health_damage: f32,
}

/// The damage cooldown's two branches: inside the window only the excess over `lastHurt`
/// (refused when there is none), else the whole amount with a new window and hurt time. The
/// blocking item's share is resolved on that amount and `lastHurt` keeps the amount minus
/// the share (Paper). `None`: refused.
fn deal(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    kind: &DamageType,
    entities: &SourceEntities,
    hit: &Hit,
) -> Option<Applied> {
    // Paper 26.3 gates on the raw amount (its hurtServer disables the freezing and
    // helmet factors before the gate); vanilla gates on the factored amount.
    let paper = plank_data::game_data::current() == plank_data::GameVersion::V26_3;
    let amount = if paper { hit.raw } else { hit.amount };
    let cooldown = state.damage_cooldown > 10 && !source.is_tagged(tags::BYPASSES_COOLDOWN);
    if cooldown && amount <= state.last_hurt {
        return None;
    }
    let previous = if cooldown { state.last_hurt } else { 0.0 };
    let reduced = amount - previous;
    // ADR 0022: `entity.damage`, where Paper fires its `EntityDamageEvent` (past the cooldown
    // gate, before anything of the step is applied); a modified amount replaces this step's.
    let victim = self_ref(ctx);
    let world = ctx.world();
    let context = world.context_ref();
    let decision = context.hooks.ask(|hooks| {
        let event = crate::hooks::Damage {
            victim,
            cause: source.kind.clone(),
            causing: source.causing,
            amount: reduced,
        };
        hooks.damage(context.hook_scope(), &event)
    });
    let (amount, reduced) = match decision {
        crate::hooks::Decision::Allow => (amount, reduced),
        crate::hooks::Decision::Cancel => return None,
        crate::hooks::Decision::Modify(changed) => (previous + changed, changed),
    };
    if paper {
        return Some(deal_paper(
            state, ctx, source, kind, entities, hit, amount, reduced, previous, cooldown,
        ));
    }
    let shield_share = shield::blocked_damage(
        state,
        ctx,
        source,
        hit.source_position,
        reduced,
        entities.direct.as_ref().map(|d| &d.weapon),
    )
    .unwrap_or(0.0);
    let helmet_damage = hit
        .helmet
        .then_some(hit.before_helmet - previous - shield_share);
    let block = Block {
        original: hit.raw,
        blocked: shield_share,
    };
    if !cooldown {
        state.last_hurt = amount - shield_share;
        state.damage_cooldown = 20;
    }
    let (dealt, broke, absorbed, resisted, health_damage) = actually_hurt(
        state,
        ctx,
        source,
        kind,
        entities,
        reduced - shield_share,
        helmet_damage,
        block,
    );
    if cooldown {
        state.last_hurt = amount - shield_share;
    } else {
        state.hurt_time = 10;
    }
    Some(Applied {
        dealt,
        broke,
        shield_share,
        full: !cooldown,
        absorbed,
        resisted,
        health_damage,
    })
}

/// Paper 26.3's event modifiers of one hurt (each a float, as `handleEntityDamage`
/// stores them), the sequential damage after the magic step and the final damage.
struct PaperMods {
    /// `INVULNERABILITY_REDUCTION`: −`lastHurt` in the cooldown branch, else 0.
    invulnerability: f32,
    /// `FREEZING`.
    freezing: f32,
    /// `HARD_HAT`.
    hard_hat: f32,
    /// `BLOCKING`: −the resolved share.
    blocking: f32,
    /// `ARMOR`.
    armor: f32,
    /// `RESISTANCE`.
    resistance: f32,
    /// `MAGIC`.
    magic: f32,
    /// `ABSORPTION`.
    absorption: f32,
    /// The damage after every modifier but absorption, in the sequential chain.
    after_magic: f32,
    /// The final damage (the sequential chain for now; the double sum follows).
    final_damage: f32,
}

/// Paper 26.3's cooldown branches: `handleEntityDamage` on the raw amount — the
/// invulnerability reduction first, then freezing, hard-hat, blocking, armor,
/// resistance, magic and absorption as event modifiers — and `lastHurt` becomes
/// BASE + BLOCKING + FREEZING + `HARD_HAT` (`computeAmountFromEntityDamageEvent`).
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "the pipeline's stages share the hurt's facts; Paper narrows each modifier double to a float; one modifier step per line"
)]
fn deal_paper(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    kind: &DamageType,
    entities: &SourceEntities,
    hit: &Hit,
    base: f32,
    reduced: f32,
    previous: f32,
    cooldown: bool,
) -> Applied {
    let mut d = reduced;
    let freezing = if source.is_tagged(tags::IS_FREEZING)
        && entity_type_tagged(ctx.entity_type(), "minecraft:freeze_hurts_extra_types")
    {
        let modifier = (-(f64::from(d) - f64::from(d) * 5.0)) as f32;
        d += modifier;
        modifier
    } else {
        0.0
    };
    let hard_hat = if hit.helmet {
        let modifier = (-(f64::from(d) - f64::from(d) * 0.75)) as f32;
        d += modifier;
        modifier
    } else {
        0.0
    };
    let shield_share = shield::blocked_damage(
        state,
        ctx,
        source,
        hit.source_position,
        d,
        entities.direct.as_ref().map(|d| &d.weapon),
    )
    .unwrap_or(0.0);
    let blocking = -shield_share;
    d += blocking;
    let armor = if source.is_tagged(tags::BYPASSES_ARMOR) {
        0.0
    } else {
        let after = after_armor(state, ctx, source, entities, d);
        let modifier = (-(f64::from(d) - f64::from(after))) as f32;
        d += modifier;
        modifier
    };
    let (resistance_mod, resisted) = if !source.is_tagged(tags::BYPASSES_EFFECTS)
        && !source.is_tagged(tags::BYPASSES_RESISTANCE)
        && let Some(effect) =
            effect_id("minecraft:resistance").and_then(|id| state.effects.active.get(&id))
    {
        #[allow(
            clippy::cast_precision_loss,
            reason = "a small amplifier as Paper's float product"
        )]
        let absorb = (25 - (effect.amplifier + 1) * 5) as f32;
        let resisted_after = (d * absorb / 25.0).max(0.0);
        let modifier = (-(f64::from(d) - f64::from(resisted_after))) as f32;
        d += modifier;
        (modifier, -modifier)
    } else {
        (0.0, 0.0)
    };
    let mut magic_after = protection_step(ctx, source, d);
    magic_after = crate::entity::mob::kinds::damage_after_magic(&*ctx, source, magic_after);
    let magic = (-(f64::from(d) - f64::from(magic_after))) as f32;
    d += magic;
    let after_magic = d;
    let absorption = {
        let dd = f64::from(d);
        let absorbed = (dd - (dd - f64::from(state.absorption)).max(0.0)).max(0.0);
        (-absorbed) as f32
    };
    let invulnerability = if previous == 0.0 { 0.0 } else { -previous };
    let mut mods = PaperMods {
        invulnerability,
        freezing,
        hard_hat,
        blocking,
        armor,
        resistance: resistance_mod,
        magic,
        absorption,
        after_magic,
        final_damage: 0.0,
    };
    // `(float) event.getFinalDamage()`: the double sum of the float modifiers in
    // `DamageModifier` enum order (BASE, INVULNERABILITY_REDUCTION, FREEZING,
    // HARD_HAT, BLOCKING, ARMOR, RESISTANCE, MAGIC, ABSORPTION).
    let final_sum = f64::from(base)
        + f64::from(mods.invulnerability)
        + f64::from(mods.freezing)
        + f64::from(mods.hard_hat)
        + f64::from(mods.blocking)
        + f64::from(mods.armor)
        + f64::from(mods.resistance)
        + f64::from(mods.magic)
        + f64::from(mods.absorption);
    mods.final_damage = final_sum as f32;
    let (dealt, broke, absorbed, health_damage) =
        actually_hurt_paper(state, ctx, source, kind, entities, hit, base, &mods);
    // `computeAmountFromEntityDamageEvent`: BASE, BLOCKING, FREEZING, HARD_HAT.
    let mut last_hurt = base;
    last_hurt += blocking;
    last_hurt += freezing;
    last_hurt += hard_hat;
    state.last_hurt = last_hurt;
    if !cooldown {
        state.damage_cooldown = 20;
        state.hurt_time = 10;
    }
    Applied {
        dealt,
        broke,
        shield_share,
        full: !cooldown,
        absorbed,
        resisted,
        health_damage,
    }
}

/// Paper's `actuallyHurt(level, source, (float) event.getFinalDamage(), event)`: the
/// helmet's and armor's durability from the event's partial sums, the blocking item's
/// effects, then absorption, the health branch (`dmg > 0 || !human`) and, for a player
/// it left at zero, the duplicate blocked triggers. Returns the damage after the magic
/// step, whether the blocking item broke, the absorbed share and the health damage.
#[allow(
    clippy::too_many_arguments,
    reason = "the pipeline's stages share the hurt's facts"
)]
fn actually_hurt_paper(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    kind: &DamageType,
    entities: &SourceEntities,
    hit: &Hit,
    base: f32,
    mods: &PaperMods,
) -> (f32, bool, f32, f32) {
    if hit.helmet {
        // `originalDamage + INVULNERABILITY_REDUCTION + BLOCKING + FREEZING`.
        let mut helmet_damage = base;
        helmet_damage += mods.invulnerability;
        helmet_damage += mods.blocking;
        helmet_damage += mods.freezing;
        hurt_equipment(ctx, source, helmet_damage, &[EquipmentSlot::Head]);
    }
    let armor = !source.is_tagged(tags::BYPASSES_ARMOR);
    if armor {
        // `originalDamage + INVULNERABILITY_REDUCTION + BLOCKING + FREEZING + HARD_HAT`.
        let mut armor_damage = base;
        armor_damage += mods.invulnerability;
        armor_damage += mods.blocking;
        armor_damage += mods.freezing;
        armor_damage += mods.hard_hat;
        let slots: &[EquipmentSlot] = if ctx.entity_type() == "minecraft:horse" {
            &crate::entity::mob::kinds::horse::HURT_ARMOR_SLOTS
        } else {
            &[
                EquipmentSlot::Feet,
                EquipmentSlot::Legs,
                EquipmentSlot::Chest,
                EquipmentSlot::Head,
            ]
        };
        hurt_equipment(ctx, source, armor_damage, slots);
    }
    let broke = mods.blocking < 0.0
        && shield::blocking_item_effects(
            state,
            ctx,
            source,
            entities.direct.as_ref(),
            base,
            -mods.blocking,
        );
    let player = ctx.is_player();
    let victim = ctx.entity_id();
    if !player
        && crate::entity::mob::kinds::wolf::absorbs_hurt(
            ctx.world(),
            victim,
            source,
            mods.after_magic,
        )
    {
        return (0.0, broke, 0.0, 0.0);
    }
    let absorbed = -mods.absorption;
    state.set_absorption(state.absorption - absorbed);
    let dmg = mods.final_damage;
    let enter = dmg > 0.0 || !player;
    if enter {
        if player && !ctx.abilities().invulnerable {
            state.food.add_exhaustion(kind.exhaustion);
        }
        record_damage(state, ctx, source, entities, dmg);
        let health = state.health - dmg;
        set_health(state, ctx, health);
        let reference = self_ref(ctx);
        crate::world::game_event::post_entity_game_event(
            ctx.world(),
            crate::world::game_event::GameEvent::ENTITY_DAMAGE,
            reference,
            crate::world::game_event::GameEventContext::of(reference),
        );
    }
    if !enter && player && mods.blocking < 0.0 {
        fire_hurt_triggers(
            ctx,
            source,
            entities,
            base,
            mods.after_magic,
            -mods.blocking,
        );
        ctx.world().context().award.award_stat(
            victim,
            crate::award::stat::DAMAGE_BLOCKED_BY_SHIELD,
            round10(-mods.blocking),
        );
        ctx.events().push(LivingEvent::FlushAwards);
    }
    (mods.after_magic, broke, absorbed, dmg)
}

/// The blocking a hurt's `actually_hurt` applies: the hit's amount before the blocking and
/// the share taken off (0: nothing blocked, no item effects).
#[derive(Clone, Copy)]
struct Block {
    original: f32,
    blocked: f32,
}

/// What the tail of a full hurt knows about the blocking.
struct Blocking<'a> {
    /// Paper's dry run blocked something: no `markHurt`, no `hurt_animation`.
    blocked: bool,
    /// Nothing went through: no knockback.
    fully: bool,
    /// The item whose block sound replaces the `damage_event` (`None`: the `damage_event`).
    sound_item: Option<&'a ItemStack>,
}

/// `ServerPlayer`'s pvp gate and `Player`'s stage (abilities, dead, difficulty scaling): the
/// amount to go on with, `None` when refused (a zero amount refuses).
fn player_stage(
    state: &LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    kind: &DamageType,
    entities: &SourceEntities,
    amount: f32,
) -> Option<f32> {
    if entities.causing.as_ref().is_some_and(|c| c.player) && !ctx.world().context_ref().rules.pvp {
        return None;
    }
    // A team's friendly-fire rule: allies that may not hurt each other are refused even with
    // pvp on.
    if let Some(causing) = entities.causing.as_ref().filter(|c| c.player) {
        let victim = ctx.scoreboard_name().map(str::to_owned);
        if let Some(victim) = victim {
            let attacker = causing.name.to_plain_string();
            if !ctx.world().context_ref().teams.can_hurt(&attacker, &victim) {
                return None;
            }
        }
    }
    if ctx.abilities().invulnerable && !source.is_tagged(tags::BYPASSES_INVULNERABILITY) {
        return None;
    }
    if state.is_dead_or_dying() {
        return None;
    }
    let paper = plank_data::game_data::current() == plank_data::GameVersion::V26_3;
    let amount = if scales_with_difficulty(kind, entities.causing.as_ref()) {
        let difficulty = ctx.world().context_ref().environment.difficulty;
        // Paper returns here on peaceful, before anything wakes a sleeper.
        if paper && difficulty == 0 {
            return None;
        }
        scale_for_difficulty(amount, difficulty)
    } else {
        amount
    };
    // `Player.hurtServer`: a zero-damage hit is refused unless the weapon is in
    // `#knocks_back_players_even_with_zero_damage` (26.4; a snowball still knocks back).
    // Paper 26.3 lets it through to the wake ([`hurt`]) and refuses it there.
    if amount == 0.0 && !paper {
        let knocks_back = plank_data::game_data::current() == plank_data::GameVersion::V26_4
            && entities.direct.as_ref().is_some_and(|direct| {
                item_tagged(
                    direct.weapon.item(),
                    "minecraft:knocks_back_players_even_with_zero_damage",
                )
            });
        if !knocks_back {
            return None;
        }
    }
    Some(amount)
}

/// The tail of a full hurt: `damage_event` (a blocked hit: the item's block sound instead),
/// `markHurt` unless `no_impact` or blocked, then, for a source without `no_knockback`,
/// unless fully blocked, the default knockback (0.4 away from the source's position, in a
/// random direction for a source with no position) and, when nothing was blocked, the
/// player's `hurt_animation`.
fn full_hurt_events(
    state: &LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    entities: &SourceEntities,
    blocking: &Blocking<'_>,
    damage: f32,
) {
    let player = ctx.is_player();
    if let Some(item) = blocking.sound_item {
        shield::on_blocked(ctx, item);
    } else {
        ctx.events().push(LivingEvent::DamageEvent {
            source: source.clone(),
        });
    }
    let impact = !source.is_tagged(tags::NO_IMPACT);
    if impact && !blocking.blocked {
        ctx.events().push(LivingEvent::MotionChanged);
    }
    // M10b FX2: a source without an entity is pushed too: towards its position, or in the
    // entity random's direction without one (vanilla's zero direction).
    if !source.is_tagged(tags::NO_KNOCKBACK) && !blocking.fully {
        let at = ctx.position();
        // M10b (B16): a projectile's own direction first, then the source's position.
        let (x, z) = match entities.direct.as_ref().and_then(|d| d.hurt_knockback) {
            Some(direction) => direction,
            None => source
                .position
                .or(entities.direct.as_ref().map(|d| d.position))
                .map_or((0.0, 0.0), |from| (from.x - at.x, from.z - at.z)),
        };
        // Paper's far-source guard: a component past 200 blocks is randomized before the
        // knockback (and the hurt animation's direction) reads it. Paper draws with
        // `Math.random()` (the JVM's static random), so the draws come from the level's
        // stand-in for it, never from the entity random the rest of the hurt reads.
        let (x, z) = guard_far_source(x, z, &mut ctx.world().context().jvm_shuffle_random);
        let resistance = state.attributes.value(names::KNOCKBACK_RESISTANCE);
        let motion = ctx.motion();
        let on_ground = ctx.on_ground();
        // DE: a sitting dragon refuses knockback (`EnderDragon.knockback`'s override): the
        // motion is left as it is, without the random direction draw.
        let hurt_id = ctx.entity_id();
        let custom =
            if crate::entity::mob::kinds::ender_dragon::refuses_knockback(ctx.world(), hurt_id) {
                Some(motion)
            } else {
                // CU: a sulfur cube with a body item overrides the knockback.
                crate::entity::mob::kinds::sulfur_cube::hurt_knockback(ctx, source, x, z, damage)
            };
        let pushed = custom.unwrap_or_else(|| {
            let random = &mut ctx.world().context().entity_random;
            knockback(motion, on_ground, 0.4, x, z, resistance, random)
        });
        if pushed != motion {
            ctx.set_motion(pushed);
            if !impact && !blocking.blocked {
                ctx.events().push(LivingEvent::MotionChanged);
            }
        }
        if player && !blocking.blocked {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "vanilla narrows the yaw to float"
            )]
            // `ServerPlayer.indicateDamage`: `Mth.atan2` in degrees through the float π.
            let yaw = (crate::util::mth::atan2(z, x) * 180.0 / f64::from(std::f32::consts::PI)
                - f64::from(ctx.yaw())) as f32;
            ctx.events().push(LivingEvent::HurtAnimation { yaw });
        }
    }
}

/// `ServerPlayer.isInvulnerableTo` (with `Player`'s rules and `Entity`'s base gate) and the
/// equipped `damage_immunity` effects.
fn is_invulnerable_to(
    state: &LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    causing: Option<&SourceEntity>,
) -> bool {
    let entity_type = ctx.entity_type();
    let invulnerable = ctx.invulnerable() || state.invulnerable_time > 0;
    if invulnerable
        && !source.is_tagged(tags::BYPASSES_INVULNERABILITY)
        && !causing.is_some_and(|c| c.creative)
    {
        return true;
    }
    // M11c1 NF: a fireball a player reflected reaches a ghast through its fire immunity.
    if source.is_tagged(tags::IS_FIRE)
        && plank_data::entities::entity_type_named(entity_type).is_some_and(|t| t.fire_immune)
        && !crate::entity::mob::kinds::ghast::reflected_against(
            ctx.world().as_dyn(),
            entity_type,
            source,
        )
    {
        return true;
    }
    if source.is_tagged(tags::IS_FALL)
        && entity_type_tagged(entity_type, "minecraft:fall_damage_immune")
    {
        return true;
    }
    if enchant::is_immune_to_damage(&equipment(ctx), source) {
        return true;
    }
    if !ctx.is_player() {
        return false;
    }
    let rules = &ctx.world().context_ref().rules;
    let refused_by_rule = if source.is_tagged(tags::IS_DROWNING) {
        !rules.drowning_damage
    } else if source.is_tagged(tags::IS_FALL) {
        !rules.fall_damage
    } else if source.is_tagged(tags::IS_FIRE) {
        !rules.fire_damage
    } else if source.is_tagged(tags::IS_FREEZING) {
        !rules.freeze_damage
    } else {
        false
    };
    // Paper: players take no cramming damage (`allow-player-cramming-damage` false).
    refused_by_rule || !ctx.client_loaded() || source.kind == "minecraft:cramming"
}

/// `DamageSource.scalesWithDifficulty`.
fn scales_with_difficulty(kind: &DamageType, causing: Option<&SourceEntity>) -> bool {
    match kind.scaling {
        DamageScaling::Never => false,
        DamageScaling::Always => true,
        DamageScaling::WhenCausedByLivingNonPlayer => {
            causing.is_some_and(|c| c.living && !c.player)
        }
    }
}

/// `Player.hurtServer`'s difficulty scaling: peaceful 0, easy `min(d / 2 + 1, d)`, normal `d`,
/// hard `d × 3 / 2`.
pub fn scale_for_difficulty(amount: f32, difficulty: i32) -> f32 {
    match difficulty {
        0 => 0.0,
        1 => (amount / 2.0 + 1.0).min(amount),
        3 => amount * 3.0 / 2.0,
        _ => amount,
    }
}

/// `actuallyHurt` in Paper's form (the helmet's durability from the cooldown-reduced amount
/// before the ×0.75, the armor's durability, the blocking item's effects when something was
/// blocked (M10b B40), then armor, resistance, enchantment protection, absorption; exhaustion,
/// the combat record and the health when damage is left). When a player victim's blocking
/// item took it all (the final damage is 0), the hurt triggers and the blocked statistic
/// fire here, at Paper's duplicate trigger point, before the hurt's tail plays the block
/// sound (the tail fires them again). Returns the damage after the reductions (health
/// and absorption) and whether the blocking item broke.
#[allow(
    clippy::too_many_arguments,
    reason = "the pipeline's stages share the hurt's facts"
)]
fn actually_hurt(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    kind: &DamageType,
    entities: &SourceEntities,
    damage: f32,
    helmet_damage: Option<f32>,
    block: Block,
) -> (f32, bool, f32, f32, f32) {
    if let Some(helmet) = helmet_damage {
        hurt_equipment(ctx, source, helmet, &[EquipmentSlot::Head]);
    }
    let mut damage = damage;
    let armor = !source.is_tagged(tags::BYPASSES_ARMOR);
    if armor {
        // The horse's `hurtArmor` hurts only its body armour; every other mob keeps the
        // player-like list (the wolf's body armour is damaged by its own absorption).
        let slots: &[EquipmentSlot] = if ctx.entity_type() == "minecraft:horse" {
            &crate::entity::mob::kinds::horse::HURT_ARMOR_SLOTS
        } else {
            &[
                EquipmentSlot::Feet,
                EquipmentSlot::Legs,
                EquipmentSlot::Chest,
                EquipmentSlot::Head,
            ]
        };
        hurt_equipment(ctx, source, damage, slots);
    }
    let broke = block.blocked > 0.0
        && shield::blocking_item_effects(
            state,
            ctx,
            source,
            entities.direct.as_ref(),
            block.original,
            block.blocked,
        );
    if armor {
        damage = after_armor(state, ctx, source, entities, damage);
    }
    let (mut damage, resisted) = after_magic(state, ctx, source, damage);
    // The species' override of `getDamageAfterMagicAbsorb` (the witch's resistance, M11b).
    damage = crate::entity::mob::kinds::damage_after_magic(&*ctx, source, damage);
    let reduced = damage;
    // M11d WF: `Wolf.actuallyHurt`: the wolf armor takes the hit instead of the wolf.
    let victim = ctx.entity_id();
    let player = ctx.is_player();
    if !player
        && crate::entity::mob::kinds::wolf::absorbs_hurt(ctx.world(), victim, source, reduced)
    {
        return (0.0, broke, 0.0, 0.0, 0.0);
    }
    let left = (damage - state.absorption).max(0.0);
    state.set_absorption(state.absorption - (reduced - left));
    // Paper 26.3's health branch runs for a non-player even at zero damage
    // (`dmg > 0 || !human`): the combat record, the (unchanged) health and the
    // `entity_damage` game event all happen; vanilla 26.4 and players keep `dmg != 0`.
    let paper_zero_branch =
        !player && plank_data::game_data::current() == plank_data::GameVersion::V26_3;
    if left != 0.0 || paper_zero_branch {
        if ctx.is_player() && !ctx.abilities().invulnerable {
            state.food.add_exhaustion(kind.exhaustion);
        }
        record_damage(state, ctx, source, entities, left);
        let health = state.health - left;
        set_health(state, ctx, health);
        // `this.gameEvent(GameEvent.ENTITY_DAMAGE)`: the hurt entity is the source.
        let reference = if ctx.is_player() {
            crate::entity::EntityRef::Player(ctx.entity_id())
        } else {
            crate::entity::EntityRef::Stored(ctx.entity_id())
        };
        crate::world::game_event::post_entity_game_event(
            ctx.world(),
            crate::world::game_event::GameEvent::ENTITY_DAMAGE,
            reference,
            crate::world::game_event::GameEventContext::of(reference),
        );
    }
    // Paper's blocked branch of `actuallyHurt`: a player whose blocking item took off
    // a positive share and whose final damage is 0 fires the hurt triggers (and the
    // blocked statistic) here, before the hurt's tail plays the block sound; the flush
    // marker puts the awards queued so far on the wire at this point.
    let duplicate_triggers = left == 0.0 && player && block.blocked > 0.0;
    if duplicate_triggers {
        fire_hurt_triggers(
            ctx,
            source,
            entities,
            block.original,
            reduced,
            block.blocked,
        );
        ctx.world().context().award.award_stat(
            victim,
            crate::award::stat::DAMAGE_BLOCKED_BY_SHIELD,
            round10(block.blocked),
        );
        ctx.events().push(LivingEvent::FlushAwards);
    }
    (reduced, broke, reduced - left, resisted, left)
}

/// `CombatRules.getDamageAfterAbsorb` with the entity's armor (floored) and toughness and the
/// weapon's `armor_effectiveness` (Breach).
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla computes armor in float"
)]
fn after_armor(
    state: &LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    entities: &SourceEntities,
    damage: f32,
) -> f32 {
    let armor = state.attributes.value(names::ARMOR).floor() as f32;
    let toughness = state.attributes.value(names::ARMOR_TOUGHNESS) as f32;
    let mut fraction = armor_fraction(damage, armor, toughness);
    if let Some(weapon) = entities.direct.as_ref().map(|d| &d.weapon)
        && !weapon.is_empty()
    {
        let target = Some(self_ref(ctx));
        let random = &mut ctx.world().context().entity_random;
        fraction = enchant::modify_armor_effectiveness(weapon, target, source, fraction, random)
            .clamp(0.0, 1.0);
    }
    damage * (1.0 - fraction)
}

/// The armor fraction of `CombatRules.getDamageAfterAbsorb`:
/// `clamp(armor − damage / (2 + toughness / 4), armor × 0.2, 20) / 25`.
pub fn armor_fraction(damage: f32, armor: f32, toughness: f32) -> f32 {
    let toughness_factor = 2.0 + toughness / 4.0;
    let real = java_clamp(armor - damage / toughness_factor, armor * 0.2, 20.0);
    real / 25.0
}

/// `Mth.clamp`: `min` when below, else at most `max` (never panics).
fn java_clamp(value: f32, min: f32, max: f32) -> f32 {
    if value < min { min } else { value.min(max) }
}

/// `getDamageAfterMagicAbsorb`: resistance (`× (25 − 5 (amplifier + 1)) / 25`, at least 0),
/// then the equipment's enchantment protection capped at 20.
fn after_magic(
    state: &LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    damage: f32,
) -> (f32, f32) {
    if source.is_tagged(tags::BYPASSES_EFFECTS) {
        return (damage, 0.0);
    }
    let mut damage = damage;
    let mut resisted = 0.0;
    if !source.is_tagged(tags::BYPASSES_RESISTANCE)
        && let Some(resistance) =
            effect_id("minecraft:resistance").and_then(|id| state.effects.active.get(&id))
    {
        #[allow(
            clippy::cast_precision_loss,
            reason = "a small amplifier as vanilla's float product"
        )]
        let offset = (25 - (resistance.amplifier + 1) * 5) as f32;
        let before = damage;
        damage = (damage * offset / 25.0).max(0.0);
        resisted = before - damage;
    }
    if damage <= 0.0 {
        return (0.0, resisted);
    }
    (protection_step(ctx, source, damage), resisted)
}

/// The enchantment-protection half of `getDamageAfterMagicAbsorb` (Paper's magic
/// modifier applies it on its own): nothing for `#bypasses_effects`, nothing at or
/// below zero, nothing for `#bypasses_enchantments`; else the equipment's protection
/// capped at 20.
fn protection_step(ctx: &mut dyn LivingCtx, source: &DamageSource, damage: f32) -> f32 {
    if source.is_tagged(tags::BYPASSES_EFFECTS) {
        return damage;
    }
    if damage <= 0.0 {
        return 0.0;
    }
    if source.is_tagged(tags::BYPASSES_ENCHANTMENTS) {
        return damage;
    }
    let equipment = equipment(ctx);
    let victim = EntityFacts::of_ref(self_ref(ctx));
    let random = &mut ctx.world().context().entity_random;
    let protection = enchant::damage_protection_for(&equipment, Some(&victim), source, random);
    if protection > 0.0 {
        return damage * (1.0 - protection.clamp(0.0, 20.0) / 25.0);
    }
    damage
}

/// `doHurtEquipment`: each slot's equippable, damage-on-hurt, damageable item the source can
/// hurt loses `max(1, ⌊damage / 4⌋)` durability (Unbreaking on the level random, creative
/// spared); a broken piece raises its slot's break entity event.
fn hurt_equipment(
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    damage: f32,
    slots: &[EquipmentSlot],
) {
    if damage <= 0.0 {
        return;
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's int cast of a positive float"
    )]
    let points = (damage / 4.0).max(1.0) as i32;
    let infinite = ctx.abilities().instabuild;
    for slot in slots {
        let stack = ctx.equipment(*slot);
        let damage_on_hurt = matches!(
            stack.get(ComponentType::EQUIPPABLE),
            Some(ComponentValue::Equippable(equippable)) if equippable.damage_on_hurt
        );
        if !damage_on_hurt || !is_damageable(stack) || !can_be_hurt_by(stack, source) {
            continue;
        }
        let mut stack = stack.clone();
        let before = stack.clone();
        let random = &mut ctx.world().context().random;
        let outcome = hurt_and_break(&mut stack, points, infinite, random);
        if outcome == Durability::Unchanged {
            continue;
        }
        ctx.set_equipment(*slot, stack);
        if outcome == Durability::Broke {
            ctx.events()
                .push(LivingEvent::EntityEvent(break_event(*slot)));
            // `ServerPlayer.onEquippedItemBroken` after the entity event: the broken item's
            // statistic (the armour paths had only the event).
            if ctx.is_player() {
                let player = ctx.entity_id();
                ctx.world().context().award.award(
                    player,
                    crate::stat::StatKind::Broken,
                    before.item().name(),
                    1,
                );
            }
        }
    }
}

/// `ItemStack.canBeHurtBy`: not when its `damage_resistant` types hold the source.
fn can_be_hurt_by(stack: &ItemStack, source: &DamageSource) -> bool {
    let Some(ComponentValue::DamageResistant(resistant)) =
        stack.get(ComponentType::DAMAGE_RESISTANT)
    else {
        return true;
    };
    match &resistant.types {
        HolderSet::Tag(tag) => !source.is_tagged(tag.as_str()),
        HolderSet::Direct(_) => {
            !plank_items::registry::id_of("minecraft:damage_type", &source.kind)
                .is_some_and(|id| resistant.types.contains_direct(id))
        }
    }
}

/// `LivingEntity.entityEventForEquipmentBreak`.
pub const fn break_event(slot: EquipmentSlot) -> i8 {
    match slot {
        EquipmentSlot::Mainhand => 47,
        EquipmentSlot::Offhand => 48,
        EquipmentSlot::Head => 49,
        EquipmentSlot::Chest => 50,
        EquipmentSlot::Legs => 51,
        EquipmentSlot::Feet => 52,
        EquipmentSlot::Body => 65,
        EquipmentSlot::Saddle => 68,
    }
}

/// `CombatTracker.recordDamage`: the status recheck, the entry (with the fall location, the
/// fall distance and the names a death message needs), then combat entry.
fn record_damage(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    entities: &SourceEntities,
    damage: f32,
) {
    let game_time = ctx.world().game_time();
    if let Some(duration) = state.combat.recheck_status(game_time) {
        ctx.events().push(LivingEvent::CombatEnd { duration });
    }
    let named = |entity: &SourceEntity| NamedEntity {
        name: entity.name.clone(),
        held_item_name: entity.held_item_name.clone().filter(|_| entity.living),
    };
    let mut entry = CombatEntry::new(source.clone(), damage, state.fall_distance);
    entry.fall_location = fall_location(state, ctx);
    entry.causing = entities.causing.as_ref().map(named);
    entry.direct = entities.direct.as_ref().map(named);
    // `getKillCredit`: while the player memory lasts it names that player or nobody,
    // otherwise `lastHurtByMob`; either is resolved in the level at this moment.
    entry.kill_credit = match state.kill_credit_at(game_time) {
        Some(id) => ctx.source_entity(EntityRef::Player(id)),
        None => state
            .last_hurt_by_mob
            .filter(|(_, stamp)| game_time - stamp <= crate::living::state::KILL_CREDIT_TICKS)
            .and_then(|(entity, _)| ctx.source_entity(entity)),
    }
    .map(|killer| killer.name);
    state.combat.record(entry, game_time);
    let living_cause = entities.causing.as_ref().is_some_and(|c| c.living);
    let alive = !state.is_dead_or_dying();
    if state.combat.enter_combat(living_cause, alive, game_time) {
        ctx.events().push(LivingEvent::CombatEnter);
    }
}

/// `CombatTracker.getCurrentFallLocation`: the last climbable block's location, else water.
fn fall_location(state: &LivingState, ctx: &mut dyn LivingCtx) -> Option<FallLocation> {
    if let Some(pos) = state.last_climbable_pos {
        let block_state = ctx.world().state(pos);
        let block = plank_data::blocks::block_of_state(block_state);
        let name = block.map_or("minecraft:air", |b| b.name);
        let trapdoor = plank_data::blocks::block_index(block_state)
            .and_then(|index| u32::try_from(index).ok())
            .is_some_and(|id| {
                plank_data::tags::registry_tag("minecraft:block", "minecraft:trapdoors")
                    .is_some_and(|t| t.contains(id))
            });
        return Some(FallLocation::of_block(name, trapdoor));
    }
    ctx.in_water().then_some(FallLocation::Water)
}

/// `LivingEntity.setHealth`: clamped to `0..=max_health` (NaN becomes the maximum, Paper);
/// raises [`LivingEvent::HealthChanged`] on every call (Paper's lone `max_health` snapshot,
/// D33).
pub fn set_health(state: &mut LivingState, ctx: &mut dyn LivingCtx, health: f32) {
    let max = state.max_health();
    state.health = if health.is_nan() {
        max
    } else {
        java_clamp(health, 0.0, max)
    };
    ctx.events().push(LivingEvent::HealthChanged);
}

/// `LivingEntity.heal(amount)`: health raised up to the maximum while alive (also at full
/// health: the change is raised, D33).
pub fn heal(state: &mut LivingState, ctx: &mut dyn LivingCtx, amount: f32) {
    if state.health > 0.0 {
        let health = state.health + amount;
        set_health(state, ctx, health);
    }
}

/// The hurt sound: the damage type's `effects` sound for players (the player itself does not
/// hear it), `entity.generic.hurt` otherwise; volume 1, pitch `1 + (r1 − r2) × 0.2` from the
/// entity random (`getVoicePitch`, which a player fixes at 1 without drawing).
fn play_hurt_sound(ctx: &mut dyn LivingCtx, kind: &DamageType) {
    let player = ctx.is_player();
    let name = if player {
        kind.effects.sound()
    } else {
        "minecraft:entity.generic.hurt"
    };
    let Some(sound) = sound_id(name) else {
        return;
    };
    let pitch = if player {
        1.0
    } else {
        let random = &mut ctx.world().context().entity_random;
        (random.next_float() - random.next_float()) * 0.2 + 1.0
    };
    ctx.events().push(LivingEvent::Sound {
        sound,
        volume: 1.0,
        pitch,
        exclude_self: player,
    });
}

/// `playSecondaryHurtSound`: the sound a full hurt by `source` plays on top of the hurt or the
/// death sound, for everybody near and at volume and pitch 1. Only Thorns has one.
pub fn secondary_hurt_sound(source: &DamageSource) -> Option<u32> {
    (source.kind == "minecraft:thorns")
        .then(|| sound_id("minecraft:enchant.thorns.hit"))
        .flatten()
}

/// `checkTotemDeathProtection`: unless the source bypasses invulnerability, the first hand
/// (main, then off) holding a `death_protection` item uses one: health 1, its death effects,
/// entity event 35.
fn check_totem(state: &mut LivingState, ctx: &mut dyn LivingCtx, source: &DamageSource) -> bool {
    if source.is_tagged(tags::BYPASSES_INVULNERABILITY) {
        return false;
    }
    for slot in [EquipmentSlot::Mainhand, EquipmentSlot::Offhand] {
        let stack = ctx.equipment(slot);
        let Some(ComponentValue::DeathProtection(protection)) =
            stack.get(ComponentType::DEATH_PROTECTION)
        else {
            continue;
        };
        let protection = protection.clone();
        let mut stack = stack.clone();
        let protection_item = stack.clone();
        stack.shrink(1);
        ctx.set_equipment(slot, stack);
        if ctx.is_player() {
            let player = ctx.entity_id();
            let award = &mut ctx.world().context().award;
            award.award(
                player,
                crate::stat::StatKind::Used,
                protection_item.item().name(),
                1,
            );
            award.trigger_item(player, crate::award::trigger::USED_TOTEM, &protection_item);
        }
        if ctx.is_player() {
            // `protectionItem.causeUseVibration` on the pre-shrink copy (vanilla copies
            // it before shrinking, so even the last totem vibrates), with the player's
            // sneaking flag.
            let reference = EntityRef::Player(ctx.entity_id());
            let (pos, spectator, sneaking) = (ctx.position(), ctx.is_spectator(), ctx.sneaking());
            crate::inventory::use_state::cause_use_vibration(
                ctx.world(),
                reference,
                pos,
                spectator,
                sneaking,
                &protection_item,
                crate::world::game_event::GameEvent::ITEM_INTERACT_FINISH,
            );
        }
        set_health(state, ctx, 1.0);
        for effect in &protection.death_effects {
            apply_death_effect(state, ctx, effect);
        }
        ctx.events().push(LivingEvent::EntityEvent(35));
        return true;
    }
    false
}

/// One `death_effects` entry (`ConsumeEffect.apply` for the effect kinds a death protection
/// uses; teleports and sounds are the consumables' (FO)), through the effects' own add and
/// remove paths: an added effect's single `update_mob_effect` carries the blend bit (S14).
fn apply_death_effect(state: &mut LivingState, ctx: &mut dyn LivingCtx, effect: &ConsumeEffect) {
    match effect {
        ConsumeEffect::ClearAllEffects => {
            effects::remove_all_effects(state, ctx);
        }
        ConsumeEffect::RemoveEffects(set) => {
            let active: Vec<u32> = state.effects.iter().map(|e| e.effect).collect();
            for id in active {
                let inside = match set {
                    HolderSet::Tag(tag) => {
                        plank_data::tags::registry_tag("minecraft:mob_effect", tag.as_str())
                            .is_some_and(|t| t.contains(id))
                    }
                    HolderSet::Direct(_) => set.contains_direct(id),
                };
                if inside {
                    effects::remove_effect(state, ctx, id);
                }
            }
        }
        ConsumeEffect::ApplyEffects {
            effects,
            probability,
        } => {
            let roll = ctx.world().context().entity_random.next_float();
            if roll >= *probability {
                return;
            }
            for effect in effects {
                let instance = instance_of(effect.effect.id(), &effect.details);
                self::effects::add_effect(state, ctx, instance);
            }
        }
        ConsumeEffect::TeleportRandomly { .. } | ConsumeEffect::PlaySound(_) => {}
    }
}

/// An item component's effect as a living instance.
fn instance_of(effect: u32, details: &EffectDetails) -> MobEffectInstance {
    MobEffectInstance {
        effect,
        duration: details.duration,
        amplifier: details.amplifier,
        ambient: details.ambient,
        visible: details.show_particles,
        show_icon: details.show_icon,
        // The copy constructor keeps only the details: no hidden chain.
        hidden: None,
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "exact values from the spikes")]
mod tests {
    use std::sync::Arc;

    use plank_items::ItemId;
    use plank_items::components::consume::DeathProtection;
    use plank_types::TextComponent;

    use super::*;
    use crate::attribute::equipment::apply_change;
    use crate::entity::events::EntityEvent;
    use crate::living::{Abilities, LivingEvents};
    use crate::loot::tests::tool;
    use crate::world::memory::MemoryWorld;
    use crate::world::{BlockWorld, PlayerFacts};

    const VICTIM: i32 = 1;
    const ATTACKER: i32 = 2;
    const STAND: i32 = 3;

    /// A living entity in a [`MemoryWorld`] with settable equipment, abilities and motion.
    #[allow(
        clippy::struct_excessive_bools,
        reason = "the context mirrors independent entity flags"
    )]
    struct TestCtx {
        world: MemoryWorld,
        events: LivingEvents,
        equipment: Vec<ItemStack>,
        abilities: Abilities,
        player: bool,
        loaded: bool,
        invulnerable: bool,
        position: Vec3,
        motion: Vec3,
        sources: Vec<(EntityRef, SourceEntity)>,
        scoreboard_name: Option<&'static str>,
        silent: bool,
    }

    impl TestCtx {
        fn new() -> Self {
            let mut world = MemoryWorld::new();
            world.context().environment.difficulty = 2;
            Self {
                world,
                events: LivingEvents::new(),
                equipment: vec![ItemStack::EMPTY; EQUIPMENT_ORDER.len()],
                abilities: Abilities::default(),
                player: true,
                loaded: true,
                invulnerable: false,
                position: Vec3::new(0.5, 64.0, 0.5),
                motion: Vec3::new(0.0, -0.0784, 0.0),
                scoreboard_name: None,
                silent: false,
                sources: vec![
                    (
                        EntityRef::Player(ATTACKER),
                        source_entity("Bravo", true, true),
                    ),
                    (
                        EntityRef::Stored(STAND),
                        source_entity("Armor Stand", true, false),
                    ),
                ],
            }
        }

        fn wear(&mut self, slot: EquipmentSlot, stack: ItemStack, state: &mut LivingState) {
            let index = EQUIPMENT_ORDER.iter().position(|s| *s == slot).unwrap();
            apply_change(&mut state.attributes, slot, &self.equipment[index], &stack);
            self.equipment[index] = stack;
        }

        fn slot(&self, slot: EquipmentSlot) -> &ItemStack {
            &self.equipment[EQUIPMENT_ORDER.iter().position(|s| *s == slot).unwrap()]
        }

        fn take(&mut self) -> Vec<LivingEvent> {
            self.events.take()
        }
    }

    fn source_entity(name: &str, living: bool, player: bool) -> SourceEntity {
        SourceEntity {
            position: Vec3::new(-0.5, 64.0, 0.5),
            living,
            player,
            creative: false,
            name: TextComponent::text(name),
            held_item_name: None,
            weapon: ItemStack::EMPTY,
            hurt_knockback: None,
            using_other_item: false,
        }
    }

    impl LivingCtx for TestCtx {
        fn entity_id(&self) -> i32 {
            VICTIM
        }
        fn scoreboard_name(&self) -> Option<&str> {
            self.scoreboard_name
        }
        fn world(&mut self) -> &mut dyn BlockWorld {
            &mut self.world
        }
        fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
            self.slot(slot)
        }
        fn abilities(&self) -> Abilities {
            self.abilities
        }
        fn events(&mut self) -> &mut LivingEvents {
            &mut self.events
        }
        fn is_player(&self) -> bool {
            self.player
        }
        fn is_silent(&self) -> bool {
            self.silent
        }
        fn position(&self) -> Vec3 {
            self.position
        }
        fn yaw(&self) -> f32 {
            90.0
        }
        fn motion(&self) -> Vec3 {
            self.motion
        }
        fn set_motion(&mut self, motion: Vec3) {
            self.motion = motion;
        }
        fn invulnerable(&self) -> bool {
            self.invulnerable
        }
        fn client_loaded(&self) -> bool {
            self.loaded
        }
        fn set_equipment(&mut self, slot: EquipmentSlot, stack: ItemStack) {
            let index = EQUIPMENT_ORDER.iter().position(|s| *s == slot).unwrap();
            self.equipment[index] = stack;
        }
        fn source_entity(&mut self, entity: EntityRef) -> Option<SourceEntity> {
            self.sources
                .iter()
                .find(|(e, _)| *e == entity)
                .map(|(_, facts)| facts.clone())
        }
    }

    fn by(kind: &str, entity: EntityRef) -> DamageSource {
        DamageSource {
            kind: kind.to_owned(),
            direct: Some(entity),
            causing: Some(entity),
            position: None,
        }
    }

    fn melee() -> DamageSource {
        by("minecraft:player_attack", EntityRef::Player(ATTACKER))
    }

    fn item(name: &str) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).unwrap(), 1)
    }

    fn effect(name: &str, amplifier: i32) -> (u32, MobEffectInstance) {
        let id = effect_id(name).unwrap();
        (id, MobEffectInstance::new(id, 600, amplifier))
    }

    fn with_effect(state: &mut LivingState, name: &str, amplifier: i32) {
        let (id, instance) = effect(name, amplifier);
        state.effects.active.insert(id, instance);
    }

    fn sound(name: &str) -> u32 {
        sound_id(name).unwrap()
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    /// One hurt on a fresh state: the outcome, the state and the events.
    fn fresh(
        ctx: &mut TestCtx,
        source: &DamageSource,
        amount: f32,
    ) -> (HurtOutcome, LivingState, Vec<LivingEvent>) {
        let mut state = LivingState::new_player();
        let outcome = hurt(&mut state, ctx, source, amount);
        (outcome, state, ctx.take())
    }

    fn refused(ctx: &mut TestCtx, source: &DamageSource) -> bool {
        let (outcome, state, events) = fresh(ctx, source, 4.0);
        let nothing = !outcome.hurt && events.is_empty() && state.health == 20.0;
        assert_eq!(
            nothing,
            state.damage_cooldown == 0,
            "a refusal leaves no trace"
        );
        nothing
    }

    #[test]
    fn damage_types_follow_both_version_data_sets() {
        use plank_data::{GameVersion, game_data};
        plank_mojang::testing::install_registries().expect("official server jar");

        let all = |version| {
            game_data::with_version(version, || {
                plank_data::registry::registry_data("minecraft:damage_type")
                    .unwrap()
                    .iter()
                    .map(|(name, _)| ((*name).to_owned(), damage_type(name).cloned()))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(all(GameVersion::V26_3), all(GameVersion::V26_4));
        assert!(damage_type("minecraft:generic").is_some());
    }

    /// MV-B2: 26.4 lets a zero-damage hit through when the weapon is in
    /// `#knocks_back_players_even_with_zero_damage` (the snowball), so the knockback still
    /// runs; 26.3 refuses every zero-damage player hit.
    #[test]
    fn mv_b2_zero_damage_weapon_knockback_in_26_4() {
        use plank_data::{GameVersion, game_data};

        let source = melee();
        let mut ctx = TestCtx::new();
        ctx.sources[0].1.weapon = item("minecraft:snowball");
        let (outcome, _, events) = fresh(&mut ctx, &source, 0.0);
        assert!(!outcome.hurt, "26.3 refuses");
        assert!(events.is_empty());

        game_data::with_version(GameVersion::V26_4, || {
            let mut ctx = TestCtx::new();
            ctx.sources[0].1.weapon = item("minecraft:snowball");
            let (outcome, _, _) = fresh(&mut ctx, &source, 0.0);
            assert!(outcome.hurt, "26.4 knocks back");
            // Any other weapon still refuses.
            let mut ctx = TestCtx::new();
            ctx.sources[0].1.weapon = item("minecraft:stick");
            let (outcome, _, events) = fresh(&mut ctx, &source, 0.0);
            assert!(!outcome.hurt);
            assert!(events.is_empty());
        });
    }

    /// A harming potion of another player is `indirect_magic` with that player as the cause:
    /// pvp off refuses it, pvp on hurts and the source is the owner's.
    #[test]
    fn an_instant_harm_of_another_player_obeys_pvp() {
        use crate::living::effects::behaviour::apply_instant_from;
        let harm = effect_id("minecraft:instant_damage").unwrap();
        let source = DamageSource {
            kind: "minecraft:indirect_magic".to_owned(),
            direct: Some(EntityRef::Stored(STAND)),
            causing: Some(EntityRef::Player(ATTACKER)),
            position: None,
        };
        let mut ctx = TestCtx::new();
        let mut state = LivingState::new_player();
        ctx.world.context().rules.pvp = false;
        apply_instant_from(&mut state, &mut ctx, harm, 0, 1.0, Some(&source));
        assert_eq!(state.health, 20.0);
        ctx.world.context().rules.pvp = true;
        apply_instant_from(&mut state, &mut ctx, harm, 0, 1.0, Some(&source));
        assert_eq!(state.health, 14.0);
        // The same team, pvp on, each case on a fresh victim (a second hit inside the damage
        // cooldown is refused whatever the gates say): refused without friendly fire,
        // allowed with it.
        ctx.world.context().rules.pvp = true;
        ctx.scoreboard_name = Some("Victim");
        for (friendly_fire, health) in [(false, 20.0), (true, 14.0)] {
            let mut board = crate::scoreboard::Scoreboard::new();
            let mut team = crate::scoreboard::Team::new("red");
            team.friendly_fire = friendly_fire;
            board.add_team(team);
            board.join_team("Bravo", "red");
            board.join_team("Victim", "red");
            ctx.world.context().teams = crate::scoreboard::TeamRules::from_scoreboard(&board);
            let mut victim = LivingState::new_player();
            apply_instant_from(&mut victim, &mut ctx, harm, 0, 1.0, Some(&source));
            assert_eq!(victim.health, health, "friendly fire {friendly_fire}");
        }
        ctx.scoreboard_name = None;
        // Without a source the harm stays plain `magic`, which no gate of the cause touches.
        let mut other = LivingState::new_player();
        ctx.world.context().rules.pvp = false;
        apply_instant_from(&mut other, &mut ctx, harm, 0, 1.0, None);
        assert_eq!(other.health, 14.0);
    }

    /// `LivingEntity.hurtServer` runs every effect's `onMobHurt` after a successful hurt:
    /// an infested victim lets silverfish out on about one hurt in ten. The draws before the
    /// roll depend on the pipeline (a player's hurt sound draws none), so the seed is
    /// searched over a wide window.
    #[test]
    fn an_infested_victim_spawns_silverfish_through_the_pipeline() {
        let silverfish = crate::entity::types::type_id("minecraft:silverfish").unwrap();
        let mut spawned = false;
        for seed in 0..20_000_i64 {
            let mut ctx = TestCtx::new();
            ctx.world.context().entity_random.set_seed(seed);
            let mut state = LivingState::new_player();
            with_effect(&mut state, "minecraft:infested", 0);
            let outcome = hurt(
                &mut state,
                &mut ctx,
                &DamageSource::of("minecraft:generic"),
                1.0,
            );
            assert!(outcome.hurt, "seed {seed}");
            let count = ctx
                .world
                .context_ref()
                .entities
                .iter()
                .filter(|e| e.base.type_id == silverfish)
                .count();
            if count > 0 {
                spawned = true;
                break;
            }
        }
        assert!(spawned, "some seed's hurt lets silverfish out");
    }

    /// D23: every gate refuses with no event and no state change, in vanilla's stages: the
    /// invulnerability gates (bypassed by `bypasses_invulnerability` and creative causes), the
    /// equipped immunity, the load window, Paper's cramming, pvp, the abilities, the dead
    /// check, fire resistance.
    #[test]
    fn gates_in_order() {
        let mut ctx = TestCtx::new();
        assert!(!refused(&mut ctx, &DamageSource::of("minecraft:generic")));

        ctx.invulnerable = true;
        assert!(refused(&mut ctx, &DamageSource::of("minecraft:generic")));
        assert!(!refused(
            &mut ctx,
            &DamageSource::of("minecraft:out_of_world")
        ));
        ctx.sources[0].1.creative = true;
        assert!(!refused(&mut ctx, &melee()));
        ctx.sources[0].1.creative = false;
        ctx.invulnerable = false;

        // The temporary invulnerability.
        let mut state = LivingState::new_player();
        state.invulnerable_time = 5;
        assert!(
            !hurt(
                &mut state,
                &mut ctx,
                &DamageSource::of("minecraft:generic"),
                2.0
            )
            .hurt
        );
        assert!(hurt(&mut state, &mut ctx, &DamageSource::generic_kill(), 2.0).hurt);
        ctx.take();

        // Frost Walker is immune to `burn_from_stepping`.
        let mut state = LivingState::new_player();
        ctx.wear(
            EquipmentSlot::Feet,
            tool("minecraft:diamond_boots", &[("minecraft:frost_walker", 1)]),
            &mut state,
        );
        assert!(refused(&mut ctx, &DamageSource::of("minecraft:hot_floor")));
        assert!(!refused(&mut ctx, &DamageSource::of("minecraft:cactus")));
        ctx.wear(EquipmentSlot::Feet, ItemStack::EMPTY, &mut state);

        ctx.loaded = false;
        assert!(refused(&mut ctx, &DamageSource::generic_kill()));
        ctx.loaded = true;

        assert!(refused(&mut ctx, &DamageSource::of("minecraft:cramming")));

        ctx.world.context().rules.pvp = false;
        assert!(refused(&mut ctx, &melee()));
        assert!(!refused(
            &mut ctx,
            &by("minecraft:mob_attack", EntityRef::Stored(STAND))
        ));
        ctx.world.context().rules.pvp = true;
        assert!(!refused(&mut ctx, &melee()));

        // Creative: the void still hurts (S12).
        ctx.abilities.invulnerable = true;
        assert!(refused(&mut ctx, &DamageSource::of("minecraft:generic")));
        assert!(!refused(
            &mut ctx,
            &DamageSource::of("minecraft:out_of_world")
        ));
        ctx.abilities.invulnerable = false;

        // Dead: nothing, not even through `bypasses_invulnerability`.
        let mut state = LivingState::new_player();
        state.health = 0.0;
        assert!(!hurt(&mut state, &mut ctx, &DamageSource::generic_kill(), 2.0).hurt);
        assert!(ctx.take().is_empty());

        let mut state = LivingState::new_player();
        with_effect(&mut state, "minecraft:fire_resistance", 0);
        assert!(
            !hurt(
                &mut state,
                &mut ctx,
                &DamageSource::of("minecraft:lava"),
                4.0
            )
            .hurt
        );
        assert!(
            hurt(
                &mut state,
                &mut ctx,
                &DamageSource::of("minecraft:cactus"),
                1.0
            )
            .hurt
        );
    }

    /// D23: `fall_damage`, `fire_damage`, `drowning_damage` and `freeze_damage` refuse every
    /// type of their tag.
    #[test]
    fn damage_type_game_rules() {
        type SetRule = fn(&mut crate::world::Rules, bool);
        let mut ctx = TestCtx::new();
        let cases: [(&str, &[&str], SetRule); 4] = [
            (
                "fall",
                &[
                    "minecraft:fall",
                    "minecraft:stalagmite",
                    "minecraft:ender_pearl",
                ],
                |r, v| r.fall_damage = v,
            ),
            (
                "fire",
                &[
                    "minecraft:in_fire",
                    "minecraft:on_fire",
                    "minecraft:lava",
                    "minecraft:hot_floor",
                ],
                |r, v| r.fire_damage = v,
            ),
            ("drowning", &["minecraft:drown"], |r, v| {
                r.drowning_damage = v;
            }),
            ("freeze", &["minecraft:freeze"], |r, v| r.freeze_damage = v),
        ];
        for (name, kinds, set) in cases {
            for kind in kinds {
                let source = DamageSource::of(kind);
                assert!(!refused(&mut ctx, &source), "{name}: {kind} hurts");
                set(&mut ctx.world.context().rules, false);
                assert!(refused(&mut ctx, &source), "{name}: {kind} refused");
                assert!(!refused(&mut ctx, &DamageSource::of("minecraft:cactus")));
                set(&mut ctx.world.context().rules, true);
            }
        }
    }

    /// D23 (S21): the scaling table; `mob_attack` by a living non-player scales (6 / 10 / 15,
    /// refused at peaceful), a player's does not, `explosion` always does.
    #[test]
    fn difficulty_scaling_table() {
        assert_eq!(scale_for_difficulty(10.0, 0), 0.0);
        assert_eq!(scale_for_difficulty(10.0, 1), 6.0);
        assert_eq!(scale_for_difficulty(1.0, 1), 1.0);
        assert_eq!(scale_for_difficulty(1.5, 1), 1.5);
        assert_eq!(scale_for_difficulty(10.0, 2), 10.0);
        assert_eq!(scale_for_difficulty(10.0, 3), 15.0);

        let mut ctx = TestCtx::new();
        let mob = by("minecraft:mob_attack", EntityRef::Stored(STAND));
        for (difficulty, health) in [(1, 14.0), (2, 10.0), (3, 5.0)] {
            ctx.world.context().environment.difficulty = difficulty;
            let (outcome, state, _) = fresh(&mut ctx, &mob, 10.0);
            assert!(outcome.hurt);
            assert_eq!(state.health, health, "difficulty {difficulty}");
            let (_, state, _) = fresh(&mut ctx, &melee(), 10.0);
            assert_eq!(state.health, 10.0, "players do not scale");
        }
        ctx.world.context().environment.difficulty = 0;
        assert!(refused(&mut ctx, &mob));
        assert!(refused(&mut ctx, &DamageSource::of("minecraft:explosion")));
        assert!(!refused(&mut ctx, &DamageSource::of("minecraft:generic")));
        ctx.world.context().environment.difficulty = 3;
        let (_, state, _) = fresh(&mut ctx, &DamageSource::of("minecraft:explosion"), 2.0);
        assert_eq!(state.health, 17.0);
        // A zero amount is refused at any difficulty.
        ctx.world.context().environment.difficulty = 2;
        let mut state = LivingState::new_player();
        assert!(
            !hurt(
                &mut state,
                &mut ctx,
                &DamageSource::of("minecraft:generic"),
                0.0
            )
            .hurt
        );
    }

    /// D23 (S21): 5, 5, 7 in one burst: one full hurt with its events, a refused one with
    /// none, a partial one (2) with only the health change; the window ends at 10.
    #[test]
    fn cooldown_branch_5_5_7() {
        let mut ctx = TestCtx::new();
        let mut state = LivingState::new_player();
        let generic = DamageSource::of("minecraft:generic");
        let first = hurt(&mut state, &mut ctx, &generic, 5.0);
        assert!(first.hurt);
        assert_eq!(
            (state.health, state.damage_cooldown, state.hurt_time),
            (15.0, 20, 10)
        );
        let events = ctx.take();
        assert_eq!(events[0], LivingEvent::HealthChanged);
        assert_eq!(
            events[1],
            LivingEvent::DamageEvent {
                source: generic.clone()
            }
        );
        assert_eq!(events[2], LivingEvent::MotionChanged);
        assert!(matches!(events[3], LivingEvent::Sound { .. }));
        assert_eq!(events.len(), 4);

        assert!(!hurt(&mut state, &mut ctx, &generic, 5.0).hurt);
        assert!(ctx.take().is_empty());

        let third = hurt(&mut state, &mut ctx, &generic, 7.0);
        assert!(third.hurt);
        assert_eq!(third.dealt, 2.0);
        assert_eq!(state.health, 13.0);
        assert_eq!(state.last_hurt, 7.0);
        assert_eq!(ctx.take(), [LivingEvent::HealthChanged]);

        // Down to 10 the window is over: a smaller hurt is full again.
        state.damage_cooldown = 11;
        assert!(!hurt(&mut state, &mut ctx, &generic, 3.0).hurt);
        state.damage_cooldown = 10;
        assert!(hurt(&mut state, &mut ctx, &generic, 3.0).hurt);
        assert_eq!(state.health, 10.0);
        assert_eq!(state.damage_cooldown, 20);
    }

    /// D23 (S21): `d × (1 − clamp(a − d / (2 + t/4), 0.2a, 20) / 25)` over the grid, and
    /// through the pipeline with armor from attributes.
    #[test]
    fn armor_toughness_grid() {
        for armor in [0.0_f32, 5.0, 10.0, 20.0, 30.0] {
            for toughness in [0.0_f32, 4.0, 8.0, 12.0] {
                for damage in [4.0_f32, 10.0, 16.0] {
                    let fraction = armor_fraction(damage, armor, toughness);
                    let effective = (armor - damage / (2.0 + toughness / 4.0))
                        .max(armor * 0.2)
                        .min(20.0);
                    assert!(close(fraction, effective / 25.0));
                    assert!(fraction >= armor * 0.2 / 25.0 - 1e-6 && fraction <= 0.8 + 1e-6);
                }
            }
        }
        assert!(close(10.0 * (1.0 - armor_fraction(10.0, 20.0, 0.0)), 4.0));
        assert!(close(4.0 * (1.0 - armor_fraction(4.0, 30.0, 0.0)), 0.8));
        assert!(close(16.0 * (1.0 - armor_fraction(16.0, 5.0, 0.0)), 15.36));
        assert!(close(16.0 * (1.0 - armor_fraction(16.0, 10.0, 8.0)), 12.16));
        assert!(close(16.0 * (1.0 - armor_fraction(16.0, 30.0, 12.0)), 3.2));

        let mut ctx = TestCtx::new();
        let mut state = LivingState::new_player();
        state.attributes.set_base(names::ARMOR, 20.0);
        hurt(&mut state, &mut ctx, &melee(), 10.0);
        assert!(close(state.health, 16.0));
        // `generic` bypasses armor.
        let mut state = LivingState::new_player();
        state.attributes.set_base(names::ARMOR, 20.0);
        hurt(
            &mut state,
            &mut ctx,
            &DamageSource::of("minecraft:generic"),
            10.0,
        );
        assert_eq!(state.health, 10.0);
    }

    /// D23: each worn piece loses `max(1, ⌊d / 4⌋)` (feet, legs, chest, head); armor-bypassing
    /// types and creative players spare it; a broken piece raises its break event.
    #[test]
    fn armor_durability_quarter() {
        let pieces = [
            (EquipmentSlot::Feet, "minecraft:iron_boots"),
            (EquipmentSlot::Legs, "minecraft:iron_leggings"),
            (EquipmentSlot::Chest, "minecraft:iron_chestplate"),
            (EquipmentSlot::Head, "minecraft:iron_helmet"),
        ];
        let dress = |ctx: &mut TestCtx, state: &mut LivingState| {
            for (slot, name) in pieces {
                ctx.wear(slot, item(name), state);
            }
        };
        for (amount, points) in [(10.0, 2), (3.0, 1), (17.0, 4)] {
            let mut ctx = TestCtx::new();
            let mut state = LivingState::new_player();
            dress(&mut ctx, &mut state);
            hurt(&mut state, &mut ctx, &melee(), amount);
            for (slot, _) in pieces {
                assert_eq!(ctx.slot(slot).damage(), points, "{amount}: {slot:?}");
            }
        }
        let mut ctx = TestCtx::new();
        let mut state = LivingState::new_player();
        dress(&mut ctx, &mut state);
        hurt(
            &mut state,
            &mut ctx,
            &DamageSource::of("minecraft:generic"),
            10.0,
        );
        assert!(pieces.iter().all(|(slot, _)| ctx.slot(*slot).damage() == 0));
        let mut ctx = TestCtx::new();
        ctx.abilities.instabuild = true;
        let mut state = LivingState::new_player();
        dress(&mut ctx, &mut state);
        hurt(&mut state, &mut ctx, &melee(), 10.0);
        assert!(pieces.iter().all(|(slot, _)| ctx.slot(*slot).damage() == 0));
        // A worn-out helmet breaks.
        let mut ctx = TestCtx::new();
        let mut state = LivingState::new_player();
        let mut helmet = item("minecraft:iron_helmet");
        let max = helmet.max_damage().unwrap();
        helmet.set(ComponentType::DAMAGE, ComponentValue::Int(max - 1));
        ctx.wear(EquipmentSlot::Head, helmet, &mut state);
        hurt(&mut state, &mut ctx, &melee(), 4.0);
        assert!(ctx.slot(EquipmentSlot::Head).is_empty());
        assert!(ctx.take().contains(&LivingEvent::EntityEvent(49)));
    }

    /// D23 (Paper): the helmet's own durability is taken inside `actually_hurt` from the
    /// amount before the ×0.75 less the cooldown's last hurt, so a refused hit in the window
    /// spares it.
    #[test]
    fn helmet_durability_inside_actually_hurt() {
        let mut ctx = TestCtx::new();
        let mut state = LivingState::new_player();
        ctx.wear(
            EquipmentSlot::Head,
            item("minecraft:leather_helmet"),
            &mut state,
        );
        let falling = DamageSource::of("minecraft:falling_block");
        hurt(&mut state, &mut ctx, &falling, 8.0);
        // The helmet hurt from 8 (2) and the armor hurt from 6 (1).
        assert_eq!(ctx.slot(EquipmentSlot::Head).damage(), 3);
        assert_eq!(state.last_hurt, 6.0);
        // 4 × 0.75 = 3 ≤ 6: refused, the helmet untouched.
        assert!(!hurt(&mut state, &mut ctx, &falling, 4.0).hurt);
        assert_eq!(ctx.slot(EquipmentSlot::Head).damage(), 3);
        // 16 × 0.75 = 12 > 6: the helmet from 16 − 6 = 10 (2), the armor from 6 (1).
        assert!(hurt(&mut state, &mut ctx, &falling, 16.0).hurt);
        assert_eq!(ctx.slot(EquipmentSlot::Head).damage(), 6);
        // Without a helmet, no ×0.75.
        let mut ctx = TestCtx::new();
        let (_, state, _) = fresh(&mut ctx, &falling, 8.0);
        assert_eq!(state.health, 12.0);
    }

    /// Paper 26.3: the cooldown compares and subtracts the raw amount, and the freezing
    /// and helmet factors apply to the reduced amount: a generic 2, then an anvil's 10
    /// inside the window deals (10 − 2) × 0.75 = 6 and stores lastHurt 8. Vanilla 26.4
    /// applies the factors first: 10 × 0.75 − 2 = 5.5, lastHurt 7.5.
    #[test]
    fn paper_cooldown_subtracts_before_the_helmet_factor() {
        fn run(version: plank_data::GameVersion) -> (f32, f32) {
            plank_data::game_data::with_version(version, || {
                let mut ctx = TestCtx::new();
                let mut state = LivingState::new_player();
                // A carved pumpkin: the head slot is filled (the helmet factor applies)
                // with no armor of its own.
                ctx.wear(
                    EquipmentSlot::Head,
                    item("minecraft:carved_pumpkin"),
                    &mut state,
                );
                hurt(&mut state, &mut ctx, &melee(), 2.0);
                let anvil = DamageSource::of("minecraft:falling_block");
                hurt(&mut state, &mut ctx, &anvil, 10.0);
                (state.health, state.last_hurt)
            })
        }
        assert_eq!(
            run(plank_data::GameVersion::V26_3),
            (12.0, 8.0),
            "Paper: (10 - 2) x 0.75"
        );
        assert_eq!(
            run(plank_data::GameVersion::V26_4),
            (12.5, 7.5),
            "vanilla: 10 x 0.75 - 2"
        );
    }

    /// Paper 26.3's float order: `actuallyHurt` uses `(float) event.getFinalDamage()`,
    /// a double sum of the float modifiers in enum order, which can differ from the
    /// sequential float chain by one ulp when several modifiers apply. This hurt
    /// (helmet factor, 28 armor / 11 toughness, Resistance III, Protection IV on four
    /// sticks) leaves health bits `0x419cc992` on 26.4 and `0x419cc993` on 26.3.
    #[test]
    fn paper_final_damage_is_the_double_sum_of_the_modifiers() {
        fn health_bits(version: plank_data::GameVersion) -> u32 {
            plank_data::game_data::with_version(version, || {
                let mut ctx = TestCtx::new();
                let mut state = LivingState::new_player();
                let protection =
                    plank_items::registry::id_of("minecraft:enchantment", "minecraft:protection")
                        .unwrap();
                for slot in [
                    EquipmentSlot::Head,
                    EquipmentSlot::Chest,
                    EquipmentSlot::Legs,
                    EquipmentSlot::Feet,
                ] {
                    let mut stick = item("minecraft:stick");
                    crate::menu::workstation::set_enchantments(&mut stick, &[(protection, 4)]);
                    ctx.wear(slot, stick, &mut state);
                }
                state.attributes.set_base(names::ARMOR, 28.0);
                state.attributes.set_base(names::ARMOR_TOUGHNESS, 11.0);
                with_effect(&mut state, "minecraft:resistance", 3);
                let falling = DamageSource::of("minecraft:falling_block");
                hurt(&mut state, &mut ctx, &falling, 37.183_018);
                state.health.to_bits()
            })
        }
        assert_eq!(health_bits(plank_data::GameVersion::V26_4), 0x419c_c992);
        assert_eq!(health_bits(plank_data::GameVersion::V26_3), 0x419c_c993);
    }

    /// D23 (S21): resistance I–IV leave 8, 6, 4, 2 of 10; V leaves 0 and still counts as a
    /// hurt (events, knockback) without a health change.
    #[test]
    fn resistance_levels() {
        let mut ctx = TestCtx::new();
        for (amplifier, left) in [(0, 8.0), (1, 6.0), (2, 4.0), (3, 2.0)] {
            let mut state = LivingState::new_player();
            with_effect(&mut state, "minecraft:resistance", amplifier);
            hurt(&mut state, &mut ctx, &melee(), 10.0);
            assert!(close(20.0 - state.health, left), "resistance {amplifier}");
            ctx.take();
        }
        ctx.motion = Vec3::new(0.0, -0.0784, 0.0);
        let mut state = LivingState::new_player();
        with_effect(&mut state, "minecraft:resistance", 4);
        let outcome = hurt(&mut state, &mut ctx, &melee(), 10.0);
        assert!(outcome.hurt);
        assert_eq!(outcome.dealt, 0.0);
        assert_eq!(state.health, 20.0);
        let events = ctx.take();
        assert!(!events.contains(&LivingEvent::HealthChanged));
        assert!(events.contains(&LivingEvent::DamageEvent { source: melee() }));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, LivingEvent::HurtAnimation { .. }))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, LivingEvent::Sound { .. }))
        );
        assert!((ctx.motion.x - 0.4).abs() < 1e-9, "knocked back");
        // `generic_kill` bypasses resistance.
        let mut state = LivingState::new_player();
        with_effect(&mut state, "minecraft:resistance", 4);
        hurt(&mut state, &mut ctx, &DamageSource::generic_kill(), 3.0);
        assert_eq!(state.health, 17.0);
    }

    /// D23, D34 (S21): Protection IV on four diamond pieces leaves 1.08 of a 10 melee hit.
    #[test]
    fn epf_from_enchant() {
        let mut ctx = TestCtx::new();
        let mut state = LivingState::new_player();
        for (slot, name) in [
            (EquipmentSlot::Feet, "minecraft:diamond_boots"),
            (EquipmentSlot::Legs, "minecraft:diamond_leggings"),
            (EquipmentSlot::Chest, "minecraft:diamond_chestplate"),
            (EquipmentSlot::Head, "minecraft:diamond_helmet"),
        ] {
            ctx.wear(slot, tool(name, &[("minecraft:protection", 4)]), &mut state);
        }
        assert_eq!(state.attributes.value(names::ARMOR), 20.0);
        let outcome = hurt(&mut state, &mut ctx, &melee(), 10.0);
        assert!(close(outcome.dealt, 1.08));
        assert!(close(state.health, 18.92));
        // `bypasses_enchantments` (sonic boom) ignores it; the cap is 20.
        let mut state = LivingState::new_player();
        hurt(
            &mut state,
            &mut ctx,
            &DamageSource::of("minecraft:sonic_boom"),
            10.0,
        );
        assert_eq!(state.health, 10.0);
    }

    /// D23 (S21): absorption is capped by `max_absorption`, consumed first with no health
    /// change, then the rest reaches the health.
    #[test]
    fn absorption_capped() {
        let mut state = LivingState::new_player();
        state.set_absorption(10.0);
        assert_eq!(state.absorption, 0.0);
        state.attributes.set_base(names::MAX_ABSORPTION, 8.0);
        state.set_absorption(10.0);
        assert_eq!(state.absorption, 8.0);

        let mut ctx = TestCtx::new();
        let generic = DamageSource::of("minecraft:generic");
        let outcome = hurt(&mut state, &mut ctx, &generic, 6.0);
        assert_eq!(outcome.dealt, 6.0);
        assert_eq!((state.absorption, state.health), (2.0, 20.0));
        assert!(!ctx.take().contains(&LivingEvent::HealthChanged));
        state.damage_cooldown = 0;
        hurt(&mut state, &mut ctx, &generic, 10.0);
        assert_eq!((state.absorption, state.health), (0.0, 12.0));
    }

    /// `DamageSource.getLocalizedDeathMessage` names `getKillCredit`, whose mob half
    /// (`lastHurtByMob`) is a recent ordinary mob, not only a player.
    #[test]
    fn a_recent_mob_attacker_names_the_death_message() {
        let mut ctx = TestCtx::new();
        ctx.sources
            .push((EntityRef::Stored(9), source_entity("Zombie", true, false)));
        let mut state = LivingState::new_player();
        hurt(
            &mut state,
            &mut ctx,
            &by("minecraft:mob_attack", EntityRef::Stored(9)),
            4.0,
        );
        state.damage_cooldown = 0;
        // The fatal hit has no entity of its own (a cactus).
        hurt(
            &mut state,
            &mut ctx,
            &DamageSource::of("minecraft:cactus"),
            4.0,
        );
        let last = state.combat.entries.last().expect("the cactus entry");
        assert_eq!(last.kill_credit, Some(TextComponent::text("Zombie")));

        // A remembered player who is gone leaves no credit, not the zombie's.
        state.kill_credit = Some((999, 0));
        state.damage_cooldown = 0;
        hurt(
            &mut state,
            &mut ctx,
            &DamageSource::of("minecraft:cactus"),
            4.0,
        );
        let last = state
            .combat
            .entries
            .last()
            .expect("the second cactus entry");
        assert_eq!(last.kill_credit, None);
    }

    /// D23: the food exhaustion of a hurt comes from the damage type.
    #[test]
    fn exhaustion_by_type() {
        let exhaustion = |kind: &str| damage_type(kind).unwrap().exhaustion;
        assert!(close(exhaustion("minecraft:player_attack"), 0.1));
        assert!(close(exhaustion("minecraft:in_fire"), 0.1));
        assert_eq!(exhaustion("minecraft:fall"), 0.0);
        assert_eq!(exhaustion("minecraft:starve"), 0.0);
        assert_eq!(exhaustion("minecraft:generic"), 0.0);
        assert_eq!(
            damage_type("minecraft:player_attack").unwrap().message_id,
            "player"
        );
        assert_eq!(
            damage_type("minecraft:fall").unwrap().death_message_type,
            DeathMessageType::FallVariants
        );
        // The pipeline pays it through `FoodData::add_exhaustion` (FO fills the food rules;
        // until then the food is unchanged); creative players pay none.
        let mut ctx = TestCtx::new();
        let (_, state, _) = fresh(&mut ctx, &melee(), 2.0);
        assert!(state.food.exhaustion == 0.0 || close(state.food.exhaustion, 0.1));
    }

    /// D23: `damage_event`, `markHurt`, knockback, `hurt_animation` and the sound only for a
    /// full hurt; `hurt_animation` and knockback only without `no_knockback` (M10b FX2: a source
    /// with no entity included); `drown` (`no_impact`) marks nothing.
    #[test]
    fn damage_event_only_full() {
        let mut ctx = TestCtx::new();
        let mut state = LivingState::new_player();
        hurt(&mut state, &mut ctx, &melee(), 4.0);
        let events = ctx.take();
        assert_eq!(events[0], LivingEvent::CombatEnter);
        assert_eq!(events[1], LivingEvent::HealthChanged);
        assert_eq!(events[2], LivingEvent::DamageEvent { source: melee() });
        assert_eq!(events[3], LivingEvent::MotionChanged);
        let LivingEvent::HurtAnimation { yaw } = events[4] else {
            panic!("{events:?}");
        };
        // Struck from the west, facing 90: vanilla's table `atan2` through the float π gives
        // Paper's 89.99999, not 90.
        assert_eq!(yaw.to_string(), "89.99999", "{yaw}");
        assert!(matches!(events[5], LivingEvent::Sound { .. }));
        assert!((ctx.motion.x - 0.4).abs() < 1e-9);
        assert!((ctx.motion.y - 0.3608).abs() < 1e-9);
        assert_eq!(state.kill_credit, Some((ATTACKER, 0)));
        // The partial hurt in the window: the health only.
        hurt(&mut state, &mut ctx, &melee(), 6.0);
        assert_eq!(ctx.take(), [LivingEvent::HealthChanged]);

        // `no_knockback` (an explosion): no knockback, no animation, the hurt still marked.
        let mut ctx = TestCtx::new();
        let positioned = DamageSource {
            position: Some(Vec3::new(3.5, 64.0, 0.5)),
            ..DamageSource::of("minecraft:player_explosion")
        };
        let (_, _, events) = fresh(&mut ctx, &positioned, 2.0);
        assert!(events.contains(&LivingEvent::MotionChanged));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, LivingEvent::HurtAnimation { .. }))
        );
        assert_eq!(ctx.motion, Vec3::new(0.0, -0.0784, 0.0));
        let (_, _, events) = fresh(&mut ctx, &DamageSource::of("minecraft:drown"), 2.0);
        assert!(!events.contains(&LivingEvent::MotionChanged));
    }

    /// M10b FX2 (A2): a source with no entity is pushed away from its position (`/damage ...
    /// at`), or in a random direction without one, and the player's damage is indicated.
    #[test]
    fn entityless_source_knockback() {
        let mut ctx = TestCtx::new();
        let positioned = DamageSource {
            position: Some(Vec3::new(-0.5, 64.0, 0.5)),
            ..DamageSource::of("minecraft:mob_attack")
        };
        let (_, _, events) = fresh(&mut ctx, &positioned, 2.0);
        assert!(events.contains(&LivingEvent::MotionChanged));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, LivingEvent::HurtAnimation { .. })),
            "{events:?}"
        );
        // Pushed away from the source, west of the player: towards +x.
        assert!((ctx.motion.x - 0.4).abs() < 1e-9, "{:?}", ctx.motion);
        assert!(ctx.motion.z.abs() < 1e-9, "{:?}", ctx.motion);
        assert!((ctx.motion.y - 0.3608).abs() < 1e-9);

        let mut ctx = TestCtx::new();
        let (_, _, events) = fresh(&mut ctx, &DamageSource::of("minecraft:mob_attack"), 2.0);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, LivingEvent::HurtAnimation { .. }))
        );
        let lateral = ctx.motion.x.hypot(ctx.motion.z);
        assert!((lateral - 0.4).abs() < 1e-9, "{:?}", ctx.motion);
    }

    /// 26.4 `playSecondaryHurtSound` returns early for a silent entity; 26.3 plays it.
    #[test]
    fn thorns_secondary_sound_skips_a_silent_hurt_on_26_4() {
        use plank_data::{GameVersion, game_data};

        for (version, heard) in [(GameVersion::V26_3, true), (GameVersion::V26_4, false)] {
            game_data::with_version(version, || {
                let mut ctx = TestCtx::new();
                ctx.silent = true;
                let (_, _, events) = fresh(&mut ctx, &DamageSource::of("minecraft:thorns"), 1.0);
                let thorns = sound("minecraft:enchant.thorns.hit");
                assert_eq!(
                    events.iter().any(|event| matches!(
                        event,
                        LivingEvent::LevelSound { sound, .. } if *sound == thorns
                    )),
                    heard,
                    "{version:?}"
                );
            });
        }
    }

    /// A source more than 200 blocks away on an axis does not push straight away from it:
    /// that component is replaced by a small random difference first (Paper's distance
    /// guard in `dealDefaultKnockback`), so a far diagonal source does not push along the
    /// exact diagonal. The push strength is unchanged, and the guard's draws come from
    /// the JVM-random stand-in: a far hurt and a near hurt (the same hurt otherwise)
    /// leave the entity random in the same state.
    #[test]
    fn a_far_source_does_not_push_straight() {
        let source_at = |x: f64, z: f64| DamageSource {
            position: Some(Vec3::new(x, 64.0, z)),
            ..DamageSource::of("minecraft:mob_attack")
        };
        let hurt_at = |at: Vec3| {
            let mut ctx = TestCtx::new();
            let mut state = LivingState::new_player();
            hurt(&mut state, &mut ctx, &source_at(at.x, at.z), 2.0);
            ctx
        };
        // Near (east): the straight push, no guard draws anywhere.
        let mut near = hurt_at(Vec3::new(3.5, 64.0, 0.5));
        assert!((near.motion.x + 0.4).abs() < 1e-9, "{:?}", near.motion);
        assert!(near.motion.z.abs() < 1e-9, "{:?}", near.motion);
        // Far on both axes: randomized direction, same strength.
        let mut far_ctx = hurt_at(Vec3::new(500.5, 64.0, 500.5));
        let lateral = far_ctx.motion.x.hypot(far_ctx.motion.z);
        assert!((lateral - 0.4).abs() < 1e-9, "{:?}", far_ctx.motion);
        assert!(
            (far_ctx.motion.x - far_ctx.motion.z).abs() > 1e-9,
            "not the straight diagonal push: {:?}",
            far_ctx.motion
        );
        assert!((far_ctx.motion.y - 0.3608).abs() < 1e-9);
        assert_eq!(
            near.world.context().entity_random.next_long(),
            far_ctx.world.context().entity_random.next_long(),
            "the guard did not advance the entity random"
        );
        assert_ne!(
            near.world.context().jvm_shuffle_random.next_double(),
            far_ctx.world.context().jvm_shuffle_random.next_double(),
            "the guard drew from the JVM-random stand-in"
        );
    }

    /// D23: the hurt sound of a player is its damage type's, unheard by the player; pitch
    /// `1 ± 0.2` from the entity random; non-players use the generic hurt sound.
    #[test]
    fn hurt_sound_excludes_player() {
        for (kind, name) in [
            ("minecraft:player_attack", "minecraft:entity.player.hurt"),
            ("minecraft:drown", "minecraft:entity.player.hurt_drown"),
            ("minecraft:on_fire", "minecraft:entity.player.hurt_on_fire"),
            (
                "minecraft:sweet_berry_bush",
                "minecraft:entity.player.hurt_sweet_berry_bush",
            ),
            ("minecraft:freeze", "minecraft:entity.player.hurt_freeze"),
            ("minecraft:thorns", "minecraft:enchant.thorns.hit"),
        ] {
            let mut ctx = TestCtx::new();
            let (_, _, events) = fresh(&mut ctx, &DamageSource::of(kind), 1.0);
            let Some(LivingEvent::Sound {
                sound: id,
                volume,
                pitch,
                exclude_self,
            }) = events
                .iter()
                .find(|event| matches!(event, LivingEvent::Sound { .. }))
                .cloned()
            else {
                panic!("{kind}: {events:?}");
            };
            assert_eq!(id, sound(name), "{kind}");
            assert_eq!(volume, 1.0);
            // `Player.getVoicePitch` is fixed at one (no draw), unlike another living.
            assert_eq!(pitch, 1.0, "{kind}");
            assert!(exclude_self);
        }
        let mut ctx = TestCtx::new();
        ctx.player = false;
        let (_, _, events) = fresh(&mut ctx, &DamageSource::of("minecraft:cactus"), 1.0);
        assert!(matches!(
            events.last(),
            Some(LivingEvent::Sound { sound: id, exclude_self: false, .. })
                if *id == sound("minecraft:entity.generic.hurt")
        ));
        // A lethal hurt plays no hurt sound; the death (D31) plays its own.
        let mut ctx = TestCtx::new();
        let (outcome, _, events) = fresh(&mut ctx, &DamageSource::of("minecraft:cactus"), 30.0);
        assert!(outcome.died);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, LivingEvent::Sound { .. }))
        );
        assert_eq!(
            events.last(),
            Some(&LivingEvent::Died {
                source: DamageSource::of("minecraft:cactus"),
                silent: false
            })
        );
    }

    /// A hurt fires both hurt triggers with the damage facts and awards the damage
    /// statistics (taken, resisted, absorbed) the vanilla pipeline awards there.
    #[test]
    fn hurt_awards_hurt_triggers_and_damage_statistics() {
        // Player attacker, player victim, no armor: taken 4, both triggers fire.
        let mut ctx = TestCtx::new();
        let awards = crate::award::RecordingAwards::default();
        ctx.world.context().award = Box::new(awards.clone());
        let mut state = LivingState::new_player();
        let outcome = hurt(&mut state, &mut ctx, &melee(), 4.0);
        assert!(outcome.hurt);
        assert_eq!(state.health, 16.0);
        let facts = awards.facts.lock().unwrap().clone();
        assert_eq!(facts.len(), 2, "both hurt triggers fired: {facts:?}");
        let (victim_player, trigger, damage) = &facts[0];
        assert_eq!(
            (*victim_player, *trigger),
            (VICTIM, "minecraft:entity_hurt_player")
        );
        let damage = damage.damage.as_ref().unwrap();
        assert_eq!(damage.damage_type, "minecraft:player_attack");
        assert_eq!(damage.dealt, 4.0);
        assert_eq!(damage.taken, 4.0);
        assert!(!damage.blocked && damage.is_direct);
        assert_eq!(
            damage.direct.as_ref().unwrap().entity_type,
            "minecraft:player"
        );
        let (attacker_player, trigger, damage) = &facts[1];
        assert_eq!(
            (*attacker_player, *trigger),
            (ATTACKER, "minecraft:player_hurt_entity")
        );
        let damage = damage.damage.as_ref().unwrap();
        assert_eq!(
            damage.source.as_ref().unwrap().entity_type,
            "minecraft:player"
        );
        let log = awards.log.lock().unwrap().clone();
        assert!(
            log.contains(&format!(
                "stat:{VICTIM}:{}:40",
                crate::award::stat::DAMAGE_TAKEN
            )),
            "{log:?}"
        );

        // Resistance 0 reduces 10 to 8: resisted 20 to the victim player.
        let mut ctx = TestCtx::new();
        let awards = crate::award::RecordingAwards::default();
        ctx.world.context().award = Box::new(awards.clone());
        let mut state = LivingState::new_player();
        with_effect(&mut state, "minecraft:resistance", 0);
        hurt(&mut state, &mut ctx, &melee(), 10.0);
        assert_eq!(state.health, 12.0);
        let log = awards.log.lock().unwrap().clone();
        assert!(
            log.contains(&format!(
                "stat:{VICTIM}:{}:20",
                crate::award::stat::DAMAGE_RESISTED
            )),
            "{log:?}"
        );
        assert!(
            log.contains(&format!(
                "stat:{VICTIM}:{}:80",
                crate::award::stat::DAMAGE_TAKEN
            )),
            "{log:?}"
        );

        // Absorption 2 of 10 unarmored: absorbed 20, taken 80.
        let mut ctx = TestCtx::new();
        let awards = crate::award::RecordingAwards::default();
        ctx.world.context().award = Box::new(awards.clone());
        let mut state = LivingState::new_player();
        state.absorption = 2.0;
        hurt(&mut state, &mut ctx, &melee(), 10.0);
        assert_eq!(state.health, 12.0);
        let log = awards.log.lock().unwrap().clone();
        assert!(
            log.contains(&format!(
                "stat:{VICTIM}:{}:20",
                crate::award::stat::DAMAGE_ABSORBED
            )),
            "{log:?}"
        );
        // `actuallyHurt`'s absorbed award for a player cause is independent of the
        // victim being a player (unlike the resisted else-if).
        assert!(
            log.contains(&format!(
                "stat:{ATTACKER}:{}:20",
                crate::award::stat::DAMAGE_DEALT_ABSORBED
            )),
            "{log:?}"
        );
    }

    /// A mob-on-mob hurt builds no damage fact: the official code only creates the hurt
    /// trigger facts when the victim or the causing entity is a player, and neither trigger
    /// fires here.
    #[test]
    fn mob_on_mob_hurt_builds_no_damage_facts() {
        let mut ctx = TestCtx::new();
        ctx.player = false;
        let awards = crate::award::RecordingAwards::default();
        ctx.world.context().award = Box::new(awards.clone());
        reset_damage_facts_built();
        let source = by("minecraft:mob_attack", EntityRef::Stored(STAND));
        let mut state = LivingState::new_player();
        let outcome = hurt(&mut state, &mut ctx, &source, 4.0);
        assert!(outcome.hurt);
        assert_eq!(damage_facts_built(), 0, "no fact for a mob-on-mob hurt");
        assert!(awards.facts.lock().unwrap().is_empty());
        assert!(awards.log.lock().unwrap().is_empty());
    }

    /// The totem's save awards the used statistic and fires `used_totem` for the player.
    #[test]
    fn totem_awards_used_totem_and_the_used_statistic() {
        let mut ctx = TestCtx::new();
        let awards = crate::award::RecordingAwards::default();
        ctx.world.context().award = Box::new(awards.clone());
        let mut state = LivingState::new_player();
        ctx.wear(
            EquipmentSlot::Offhand,
            item("minecraft:totem_of_undying"),
            &mut state,
        );
        let outcome = hurt(&mut state, &mut ctx, &melee(), 100.0);
        assert!(outcome.hurt && !outcome.died);
        assert_eq!(
            *awards.items.lock().unwrap(),
            [(
                VICTIM,
                "minecraft:used_totem",
                "minecraft:totem_of_undying".to_owned()
            )]
        );
        let log = awards.log.lock().unwrap().clone();
        assert!(
            log.iter()
                .any(|line| line == &format!("award:{VICTIM}:Used:minecraft:totem_of_undying:1")),
            "{log:?}"
        );
    }

    /// Paper 26.3: a zero-damage hurt of a mob still posts `entity_damage` (a snowball on
    /// a cow reaches a sculk sensor 3 blocks away); 26.4 vanilla does not.
    #[test]
    fn zero_damage_mob_hurt_posts_entity_damage_only_on_paper() {
        use crate::world::memory::MemoryWorld;
        fn sensor_phase(version: plank_data::GameVersion) -> Option<String> {
            plank_data::game_data::with_version(version, || {
                let mut world = MemoryWorld::new();
                let pos = plank_types::BlockPos::new(0, 0, 0);
                let sensor = plank_data::blocks::default_state("minecraft:sculk_sensor").unwrap();
                world.put(pos, sensor);
                let kind = plank_items::registry::id_of(
                    "minecraft:block_entity_type",
                    "minecraft:sculk_sensor",
                )
                .unwrap();
                world.put_block_entity(
                    pos,
                    plank_world::BlockEntity::new_at(kind, pos.x, pos.y, pos.z).unwrap(),
                );
                assert!(crate::block_entity::ensure(&mut world, pos).is_some());
                let cow = world.add_mob("minecraft:cow", Vec3::new(3.5, 0.5, 0.5));
                let source = DamageSource::of("minecraft:thrown");
                crate::entity::mob::living::hurt_stored(&mut world, cow, &source, 0.0);
                for _ in 0..8 {
                    let now = world.game_time() + 1;
                    world.set_game_time(now);
                    crate::block_entity::sculk::ticker(&mut world, pos);
                }
                crate::blocks::families::state::get(world.state(pos), "sculk_sensor_phase")
                    .map(str::to_owned)
            })
        }
        assert_eq!(
            sensor_phase(plank_data::GameVersion::V26_3).as_deref(),
            Some("active")
        );
        assert_ne!(
            sensor_phase(plank_data::GameVersion::V26_4).as_deref(),
            Some("active")
        );
    }

    /// `checkTotemDeathProtection`: a player's totem pop posts `item_interact_finish`.
    /// A calibrated sensor at its back signal of 3 rejects the killing blow's
    /// `entity_damage` (frequency 7) and hears only the totem's finish vibration
    /// (frequency 3).
    #[test]
    fn totem_pop_posts_item_interact_finish() {
        let mut ctx = TestCtx::new();
        let mut state = LivingState::new_player();
        ctx.wear(
            EquipmentSlot::Offhand,
            item("minecraft:totem_of_undying"),
            &mut state,
        );
        let pos = plank_types::BlockPos::new(0, 0, 0);
        let sensor =
            plank_data::blocks::default_state("minecraft:calibrated_sculk_sensor").unwrap();
        ctx.world.put(pos, sensor);
        let kind = plank_items::registry::id_of(
            "minecraft:block_entity_type",
            "minecraft:calibrated_sculk_sensor",
        )
        .unwrap();
        ctx.world.put_block_entity(
            pos,
            plank_world::BlockEntity::new_at(kind, pos.x, pos.y, pos.z).unwrap(),
        );
        assert!(crate::block_entity::ensure(&mut ctx.world, pos).is_some());
        // The back signal: the block behind the sensor (opposite its facing) is redstone
        // dust at strength 3.
        let dust = plank_data::blocks::default_state("minecraft:redstone_wire").unwrap();
        let dust = crate::blocks::families::state::with(dust, "power", "3");
        let facing = crate::blocks::families::state::get_dir(sensor, "facing").unwrap();
        let back = crate::blocks::sculk::relative(pos, facing.opposite());
        ctx.world.put(back, dust);
        ctx.world.add_player(crate::world::PlayerFacts::standing(
            VICTIM,
            Vec3::new(3.5, 0.5, 0.5),
        ));
        ctx.position = Vec3::new(3.5, 0.5, 0.5);
        assert_eq!(
            crate::blocks::sculk::sensor::back_signal(&ctx.world, pos, sensor),
            3,
            "the dust behind the sensor is at strength 3"
        );
        let outcome = hurt(&mut state, &mut ctx, &melee(), 100.0);
        assert!(outcome.hurt && !outcome.died, "the totem saved the player");
        for _ in 0..8 {
            let now = ctx.world.game_time() + 1;
            ctx.world.set_game_time(now);
            crate::block_entity::sculk::ticker(&mut ctx.world, pos);
        }
        assert_eq!(
            crate::blocks::families::state::get(ctx.world.state(pos), "sculk_sensor_phase"),
            Some("active")
        );
        let last_frequency = ctx
            .world
            .block_entity_quiet_mut(pos)
            .and_then(|entity| entity.nbt.int("last_vibration_frequency"));
        assert_eq!(last_frequency, Some(3), "the totem's finish vibration");
    }

    /// 26.4 `playSecondaryHurtSound` returns early for a silent entity (26.3 does not):
    /// a silent cow hurt (not killed) by thorns plays the thorns sound on 26.3 only.
    /// Killed while silent it plays on neither (Paper's death-sound block; 26.4's checks).
    #[test]
    fn thorns_secondary_sound_skips_silent_mobs_on_26_4() {
        use crate::entity::events::EntityEvent;
        use crate::world::memory::MemoryWorld;
        fn thorns_sound_heard(version: plank_data::GameVersion, lethal: bool) -> bool {
            plank_data::game_data::with_version(version, || {
                let mut world = MemoryWorld::new();
                let cow = world.add_mob("minecraft:cow", Vec3::new(0.5, 64.0, 0.5));
                world.context().entities.get_mut(cow).unwrap().base.silent = true;
                let source = DamageSource::of("minecraft:thorns");
                crate::entity::mob::living::hurt_stored(
                    &mut world,
                    cow,
                    &source,
                    if lethal { 100.0 } else { 1.0 },
                );
                let thorns = sound_id("minecraft:enchant.thorns.hit").unwrap();
                world.context().events.entities.take().iter().any(
                    |event| matches!(event, EntityEvent::Sound { sound, .. } if *sound == thorns),
                )
            })
        }
        assert!(thorns_sound_heard(plank_data::GameVersion::V26_3, false));
        assert!(!thorns_sound_heard(plank_data::GameVersion::V26_4, false));
        assert!(!thorns_sound_heard(plank_data::GameVersion::V26_3, true));
        assert!(!thorns_sound_heard(plank_data::GameVersion::V26_4, true));
    }

    /// D23, D31 (S21): a lethal hurt uses the main hand's totem first, then the off hand's;
    /// health 1, entity event 35 after the effects, no death.
    #[test]
    fn totem_main_then_off_hand() {
        let totem = item("minecraft:totem_of_undying");
        assert!(totem.get(ComponentType::DEATH_PROTECTION).is_some());
        let mut ctx = TestCtx::new();
        let mut state = LivingState::new_player();
        ctx.wear(EquipmentSlot::Mainhand, totem.clone(), &mut state);
        ctx.wear(EquipmentSlot::Offhand, totem.clone(), &mut state);
        with_effect(&mut state, "minecraft:speed", 0);
        let outcome = hurt(&mut state, &mut ctx, &melee(), 100.0);
        assert!(outcome.hurt && !outcome.died);
        assert_eq!(state.health, 1.0);
        assert!(ctx.slot(EquipmentSlot::Mainhand).is_empty());
        assert_eq!(ctx.slot(EquipmentSlot::Offhand).count(), 1);
        let events = ctx.take();
        let speed = effect_id("minecraft:speed").unwrap();
        let removed = events
            .iter()
            .position(|e| *e == LivingEvent::EffectRemoved { effect: speed })
            .expect("the effects are cleared");
        let totem_event = events
            .iter()
            .position(|e| *e == LivingEvent::EntityEvent(35))
            .unwrap();
        assert!(removed < totem_event);
        assert_eq!(events.last(), Some(&LivingEvent::EntityEvent(35)));
        assert!(!events.iter().any(|e| matches!(e, LivingEvent::Died { .. })));

        state.damage_cooldown = 0;
        hurt(&mut state, &mut ctx, &melee(), 100.0);
        assert_eq!(state.health, 1.0);
        assert!(ctx.slot(EquipmentSlot::Offhand).is_empty());
        state.damage_cooldown = 0;
        ctx.take();
        assert!(hurt(&mut state, &mut ctx, &melee(), 100.0).died);

        // A custom death protection's effects run in order (clear, then apply).
        let mut ctx = TestCtx::new();
        let mut state = LivingState::new_player();
        let mut custom = item("minecraft:stick");
        custom.set(
            ComponentType::DEATH_PROTECTION,
            ComponentValue::DeathProtection(Arc::new(DeathProtection {
                death_effects: vec![ConsumeEffect::ClearAllEffects],
            })),
        );
        ctx.wear(EquipmentSlot::Offhand, custom, &mut state);
        assert!(!hurt(&mut state, &mut ctx, &melee(), 100.0).died);
    }

    /// D31 (S21): `/kill` (`bypasses_invulnerability`) ignores the totem.
    #[test]
    fn kill_bypasses_totem() {
        let mut ctx = TestCtx::new();
        let mut state = LivingState::new_player();
        ctx.wear(
            EquipmentSlot::Mainhand,
            item("minecraft:totem_of_undying"),
            &mut state,
        );
        let outcome = hurt(
            &mut state,
            &mut ctx,
            &DamageSource::generic_kill(),
            f32::MAX,
        );
        assert!(outcome.died);
        assert_eq!(state.health, 0.0);
        assert_eq!(ctx.slot(EquipmentSlot::Mainhand).count(), 1);
        let events = ctx.take();
        assert_eq!(
            events.last(),
            Some(&LivingEvent::Died {
                source: DamageSource::generic_kill(),
                silent: false
            })
        );
        assert!(!events.contains(&LivingEvent::EntityEvent(35)));
    }

    /// D23: the entity outbox's player hurts run through the pipeline in event order (the
    /// memory world's drain).
    #[test]
    fn player_hurt_request_in_order() {
        let mut world = MemoryWorld::new();
        world.add_player(PlayerFacts::standing(7, Vec3::new(0.5, 64.0, 0.5)));
        let entities = &mut world.context().events.entities;
        entities.push(EntityEvent::PlayerHurt {
            target: 7,
            source: DamageSource::of("minecraft:generic"),
            amount: 2.0,
        });
        entities.push(EntityEvent::PlayerHurt {
            target: 7,
            source: DamageSource::of("minecraft:cactus"),
            amount: 3.0,
        });
        world.step(1);
        let state = world.living(7).unwrap();
        assert_eq!(state.health, 17.0);
        assert_eq!(state.last_hurt, 3.0);
        let events = world.take_living_events(7);
        let health_changes = events
            .iter()
            .filter(|e| **e == LivingEvent::HealthChanged)
            .count();
        assert_eq!(health_changes, 2);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, LivingEvent::DamageEvent { .. }))
                .collect::<Vec<_>>(),
            [&LivingEvent::DamageEvent {
                source: DamageSource::of("minecraft:generic")
            }]
        );
    }

    /// D33: `setHealth` and `heal` raise the change on every call, also at full health; a dead
    /// entity does not heal.
    #[test]
    fn heal_raises_the_change() {
        let mut ctx = TestCtx::new();
        let mut state = LivingState::new_player();
        heal(&mut state, &mut ctx, 4.0);
        assert_eq!(state.health, 20.0);
        assert_eq!(ctx.take(), [LivingEvent::HealthChanged]);
        state.health = 5.0;
        heal(&mut state, &mut ctx, 4.0);
        assert_eq!(state.health, 9.0);
        state.health = 0.0;
        ctx.take();
        heal(&mut state, &mut ctx, 4.0);
        assert!(ctx.take().is_empty());
        set_health(&mut state, &mut ctx, f32::NAN);
        assert_eq!(state.health, 20.0);
    }

    /// ADR 0022: `entity.damage` past the cooldown gate; a cancel leaves no trace, a
    /// modification replaces the step's amount.
    #[test]
    fn damage_hook_cancels_and_modifies() {
        use crate::hooks::recording::{Answer, Call, RecordingHooks};
        use crate::hooks::{Damage, HookId, Observed, Scope};

        let hooks = Arc::new(RecordingHooks::new());
        let mut ctx = TestCtx::new();
        ctx.world.context().hooks = hooks.clone();
        let generic = DamageSource::of("minecraft:generic");

        let (outcome, state, _) = fresh(&mut ctx, &generic, 4.0);
        assert!(outcome.hurt);
        assert_eq!(state.health, 16.0);
        assert_eq!(
            hooks.calls(),
            [Call::Damage(
                Scope::level("minecraft:overworld"),
                Damage {
                    victim: EntityRef::Player(VICTIM),
                    cause: "minecraft:generic".to_owned(),
                    causing: None,
                    amount: 4.0,
                }
            )]
        );
        assert_eq!(
            std::mem::take(&mut ctx.world.context().events.observed),
            [Observed::Damaged {
                victim: EntityRef::Player(VICTIM),
                cause: "minecraft:generic".to_owned(),
                dealt: 4.0,
            }]
        );

        hooks.answer(HookId::Damage, Answer::Cancel);
        assert!(refused(&mut ctx, &generic));
        assert!(ctx.world.context().events.observed.is_empty());

        hooks.answer(HookId::Damage, Answer::Amount(1.5));
        let (outcome, state, _) = fresh(&mut ctx, &generic, 4.0);
        assert!(outcome.hurt);
        assert_eq!(outcome.dealt, 1.5);
        assert_eq!(state.health, 18.5);
        assert_eq!(state.last_hurt, 1.5);
    }
}
