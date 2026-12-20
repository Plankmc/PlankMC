//! `NeutralMob` (M11c1 ZF): the persistent anger of the enderman and the zombified piglin (and
//! later neutral mobs).
//!
//! **State** ([`NeutralAnger`]): the anger end time (`anger_end_time`, a game time; 0 on a
//! fresh mob, −1 when not angry) and the persistent anger target (`angry_at`, a UUID). A
//! legacy `AngerTime` (relative ticks) is read as vanilla does, `game time + AngerTime`; the
//! game time is the one of the mob's first tick after the load ([`tick_initial`]), where
//! Paper's `tickInitialPersistentAnger` also sets a loaded anger target as the target.
//!
//! **Anger** ([`update_persistent_anger`], `updatePersistentAnger`): a raw target that is a
//! dying mob matching the anger target ends the anger; otherwise a new target becomes the anger
//! target and (re)starts the timer ([`start_persistent_anger`]: 20 to 39 seconds,
//! `E.nextInt(381) + 400`), so does the same target when `stay` is set; the anger ends when its
//! time ran out (unless a valid player target keeps it with `stay`), and when the anger target
//! is a creative or spectator player or the level is peaceful. [`is_angry_at`]: the mob can
//! attack it, and either it is a valid player while the mob is angry at every player (the
//! `universal_anger` rule, angry without an anger target) or it is the anger target.
//!
//! **Universal anger** ([`ResetUniversalAngerGoal`]): with `universal_anger`, a hurt by a player
//! newer than the last one seen makes the mob (and, for the zombified piglin, every mob of its
//! type within the follow range, ±10 vertically) forget its target and restart the timer
//! without an anger target.
//!
//! **Forgiveness** ([`tell_player_died`]): with `forgive_dead_players`, a dying player's neutral
//! mobs within (±32, ±10, ±32) of its block stop being angry when it is their anger target.
//!
//! Known difference: Paper's `PigZombieAngerEvent` (fired when a zombified piglin's timer
//! starts) has no hook.

use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::species::Species;
use super::{Mob, MobCtx};
use crate::entity::ai::goal::Flags;
use crate::entity::ai::goal::target::inflate;
use crate::entity::ai::{AiCx, LivingFacts};
use crate::entity::players::NoPlayers;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::TargetReason;
use crate::world::BlockWorld;

/// `PERSISTENT_ANGER_TIME`'s lower bound: 20 seconds.
const ANGER_MIN: i32 = 400;
/// `PERSISTENT_ANGER_TIME`'s upper bound: 39 seconds.
const ANGER_MAX: i32 = 780;

/// `NeutralMob`'s fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NeutralAnger {
    /// `persistentAngerEndTime` (`anger_end_time`).
    pub end_time: i64,
    /// `persistentAngerTarget` (`angry_at`), by UUID.
    pub angry_at: Option<u128>,
    /// Paper's `tickInitialPersistentAnger`: a loaded anger target is set on the first tick.
    pub initial_pending: bool,
    /// A legacy `AngerTime` read but not resolved yet (relative to the first tick's time).
    pub legacy_time: Option<i32>,
}

impl NeutralAnger {
    /// `readPersistentAngerSaveData`: `anger_end_time`, else the legacy relative `AngerTime`,
    /// else −1; then `angry_at`.
    pub fn load(&mut self, nbt: &Compound) {
        self.legacy_time = None;
        if let Some(end) = nbt.long("anger_end_time") {
            self.end_time = end;
        } else if let Some(time) = nbt.int("AngerTime") {
            self.end_time = -1;
            self.legacy_time = Some(time);
        } else {
            self.end_time = -1;
        }
        self.angry_at = match nbt.int_array("angry_at") {
            Some([a, b, c, d]) => Some(uuid_from_ints([*a, *b, *c, *d])),
            _ => None,
        };
        self.initial_pending = self.angry_at.is_some() || self.legacy_time.is_some();
    }

    /// `addPersistentAngerSaveData`.
    pub fn save(&self, out: &mut Compound) {
        out.insert("anger_end_time", Tag::Long(self.end_time));
        if let Some(uuid) = self.angry_at {
            out.insert("angry_at", Tag::IntArray(uuid_to_ints(uuid).to_vec()));
        }
    }
}

/// The keys [`NeutralAnger`] owns (the legacy `AngerTime` is read, never written).
pub const KEYS: &[&str] = &["anger_end_time", "angry_at", "AngerTime"];

/// A UUID from its four big-endian ints.
pub(crate) fn uuid_from_ints(ints: [i32; 4]) -> u128 {
    ints.iter()
        .fold(0u128, |acc, i| (acc << 32) | u128::from(i.cast_unsigned()))
}

/// A UUID as its four big-endian ints.
#[allow(clippy::cast_possible_truncation, reason = "the 32-bit quarters")]
pub(crate) fn uuid_to_ints(uuid: u128) -> [i32; 4] {
    [
        ((uuid >> 96) as u32).cast_signed(),
        ((uuid >> 64) as u32).cast_signed(),
        ((uuid >> 32) as u32).cast_signed(),
        (uuid as u32).cast_signed(),
    ]
}

/// The anger of a neutral mob's record.
pub fn anger(mob: &Mob) -> Option<&NeutralAnger> {
    match &mob.species {
        Species::Enderman(data) => Some(&data.anger),
        Species::ZombifiedPiglin(data) => Some(&data.anger),
        // M11d WF: the wolf is a neutral mob too.
        Species::Wolf(data) => Some(&data.anger),
        // M11d GT: the polar bear is a neutral mob.
        Species::PolarBear(data) => Some(&data.anger),
        // M11d IG: the iron golem is a neutral mob.
        Species::IronGolem(data) => Some(&data.anger),
        // M11d BE: the bee.
        Species::Bee(data) => Some(&data.anger),
        _ => None,
    }
}

/// The anger of a neutral mob's record, mutable.
pub fn anger_mut(mob: &mut Mob) -> Option<&mut NeutralAnger> {
    match &mut mob.species {
        Species::Enderman(data) => Some(&mut data.anger),
        Species::ZombifiedPiglin(data) => Some(&mut data.anger),
        Species::Wolf(data) => Some(&mut data.anger),
        // M11d GT: the polar bear is a neutral mob.
        Species::PolarBear(data) => Some(&mut data.anger),
        Species::IronGolem(data) => Some(&mut data.anger),
        Species::Bee(data) => Some(&mut data.anger),
        _ => None,
    }
}

fn with_anger(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut NeutralAnger)) {
    if cx.entity().is_some()
        && let Some(anger) = anger_mut(cx.mob_mut())
    {
        f(anger);
    }
}

fn angry_at(cx: &MobCtx<'_>) -> Option<u128> {
    cx.entity()?;
    anger(cx.mob()).and_then(|anger| anger.angry_at)
}

/// The UUID of a living entity (`EntityReference.matches`).
pub(crate) fn uuid_of(cx: &MobCtx<'_>, entity: EntityRef) -> Option<u128> {
    match entity {
        EntityRef::Player(id) => cx.players.living(id).map(|living| living.uuid).or_else(|| {
            cx.world
                .players()
                .iter()
                .find(|player| player.entity_id == id)
                .map(|player| player.uuid)
        }),
        EntityRef::Stored(id) => cx
            .world
            .context_ref()
            .entities
            .get(id)
            .map(|entity| entity.base.uuid),
    }
}

/// `EntityReference.getLivingEntity`: the living entity with `uuid` (players first).
pub(crate) fn resolve(cx: &MobCtx<'_>, uuid: u128) -> Option<EntityRef> {
    if let Some(player) = cx.world.players().iter().find(|player| {
        player.uuid == uuid
            || cx
                .players
                .living(player.entity_id)
                .is_some_and(|l| l.uuid == uuid)
    }) {
        return Some(EntityRef::Player(player.entity_id));
    }
    cx.world
        .context_ref()
        .entities
        .iter()
        .find(|entity| entity.base.uuid == uuid && matches!(entity.kind, EntityKind::Mob(_)))
        .map(|entity| EntityRef::Stored(entity.base.id))
}

/// `NeutralMob.isAngry`: an end time in the future.
pub fn is_angry(cx: &MobCtx<'_>) -> bool {
    if cx.entity().is_none() {
        return false;
    }
    let end = anger(cx.mob()).map_or(0, |anger| anger.end_time);
    end > 0 && end - cx.game_time() > 0
}

/// `NeutralMob.isValidPlayerTarget`: a player neither creative nor spectator, not in peaceful.
fn valid_player_target(cx: &MobCtx<'_>, target: EntityRef) -> bool {
    target.is_player()
        && cx.environment().difficulty != 0
        && cx
            .living(target)
            .is_some_and(|facts| !facts.creative && !facts.spectator)
}

/// `startPersistentAngerTimer`: 20 to 39 seconds from now (`E.nextInt(381) + 400`).
pub fn start_persistent_anger(cx: &mut MobCtx<'_>) {
    let ticks = cx.e().next_int(ANGER_MAX - ANGER_MIN + 1) + ANGER_MIN;
    let end = cx.game_time() + i64::from(ticks);
    with_anger(cx, |anger| anger.end_time = end);
}

/// `NeutralMob.stopBeingAngry` (Paper: the target is forgotten with `FORGOT_TARGET`).
pub fn stop_being_angry(cx: &mut MobCtx<'_>) {
    if cx.entity().is_none() {
        return;
    }
    cx.mob_mut().mob.last_hurt_by_mob = None;
    with_anger(cx, |anger| anger.angry_at = None);
    cx.set_target(None, TargetReason::ForgotTarget);
    with_anger(cx, |anger| anger.end_time = -1);
}

/// `forgetCurrentTargetAndRefreshUniversalAnger`.
pub fn forget_and_refresh(cx: &mut MobCtx<'_>) {
    stop_being_angry(cx);
    start_persistent_anger(cx);
}

/// Paper's `tickInitialPersistentAnger` on the mob's first tick after a load (with vanilla's
/// legacy `AngerTime`, relative to this tick's game time): the loaded anger target becomes
/// the target.
pub fn tick_initial(cx: &mut MobCtx<'_>) {
    if cx.entity().is_none() {
        return;
    }
    let Some(anger) = anger_mut(cx.mob_mut()) else {
        return;
    };
    if !std::mem::take(&mut anger.initial_pending) {
        return;
    }
    if let Some(time) = anger.legacy_time.take() {
        let end = cx.game_time() + i64::from(time);
        with_anger(cx, |anger| anger.end_time = end);
    }
    if let Some(target) = angry_at(cx).and_then(|uuid| resolve(cx, uuid)) {
        cx.set_target(Some(target), TargetReason::Unknown);
    }
}

/// `NeutralMob.updatePersistentAnger(level, stayAngryIfTargetPresent)`.
pub fn update_persistent_anger(cx: &mut MobCtx<'_>, stay: bool) {
    if cx.entity().is_none() {
        return;
    }
    let previous = cx.mob().mob.target;
    let anger = angry_at(cx);
    if let (Some(EntityRef::Stored(prev)), Some(uuid)) = (previous, anger) {
        let dying_mob =
            cx.world
                .context_ref()
                .entities
                .get(prev)
                .is_some_and(|entity| match &entity.kind {
                    EntityKind::Mob(mob) => mob.living.is_dead_or_dying(),
                    _ => false,
                });
        if dying_mob && uuid_of(cx, EntityRef::Stored(prev)) == Some(uuid) {
            stop_being_angry(cx);
            return;
        }
    }
    let target = cx.target();
    if let Some(target) = target {
        let target_uuid = uuid_of(cx, target);
        let new_target = anger.is_none() || target_uuid != anger;
        if new_target {
            with_anger(cx, |anger| anger.angry_at = target_uuid);
        }
        if new_target || stay {
            start_persistent_anger(cx);
        }
    }
    if anger.is_some()
        && !is_angry(cx)
        && (target.is_none_or(|target| !valid_player_target(cx, target)) || !stay)
    {
        stop_being_angry(cx);
    }
    if let Some(uuid) = anger
        && let Some(EntityRef::Player(player)) = resolve(cx, uuid)
    {
        let facts = cx.living(EntityRef::Player(player));
        if facts.is_some_and(|f| f.creative || f.spectator) || cx.environment().difficulty == 0 {
            stop_being_angry(cx);
        }
    }
}

/// `NeutralMob.isAngryAtAllPlayers`: `universal_anger`, angry, and no anger target.
pub fn is_angry_at_all_players(cx: &MobCtx<'_>) -> bool {
    cx.rules().universal_anger && is_angry(cx) && angry_at(cx).is_none()
}

/// `NeutralMob.isAngryAt(entity)`: whether this mob's anger covers `facts`.
/// The can-attack guard answers first; then the standing valid-player check and
/// the angry-at-everyone state, in that order; the stored target is compared last.
pub fn is_angry_at(cx: &MobCtx<'_>, facts: &LivingFacts) -> bool {
    let attackable = super::kinds::can_attack(cx, facts);
    if !attackable {
        return false;
    }
    let valid_player =
        facts.is_player && !facts.creative && !facts.spectator && cx.environment().difficulty != 0;
    if valid_player && is_angry_at_all_players(cx) {
        return true;
    }
    match angry_at(cx) {
        Some(target) => uuid_of(cx, facts.entity) == Some(target),
        None => false,
    }
}

/// The stored mobs of exactly type `type_id` in the follow range box (±10 vertically) around
/// the unit cube at the mob, not spectators, the mob itself left out.
pub(crate) fn same_type_nearby(cx: &MobCtx<'_>, type_id: i32) -> Vec<i32> {
    let within = cx.attribute("minecraft:follow_range");
    let pos = cx.base().pos;
    let cube = [pos.x, pos.y, pos.z, pos.x + 1.0, pos.y + 1.0, pos.z + 1.0];
    let area = inflate(cube, within, 10.0, within);
    let me = cx.id;
    cx.living_in_of(
        &area,
        &|ty, is_player| !is_player && ty == type_id,
        &mut |facts| facts.entity != EntityRef::Stored(me) && !facts.spectator,
    )
    .into_iter()
    .filter_map(|facts| match facts.entity {
        EntityRef::Stored(id) => Some(id),
        EntityRef::Player(_) => None,
    })
    .collect()
}

/// `ServerPlayer.tellNeutralMobsThatIDied` with `forgive_dead_players`: every neutral mob whose
/// box meets the player's block inflated by (32, 10, 32) and whose anger target is the player
/// (`uuid`) stops being angry (`NeutralMob.playerDied`).
pub fn tell_player_died(world: &mut dyn BlockWorld, uuid: u128, feet: Vec3) {
    if !world.context_ref().rules.forgive_dead_players {
        return;
    }
    let (x, y, z) = (feet.x.floor(), feet.y.floor(), feet.z.floor());
    let area = [
        x - 32.0,
        y - 10.0,
        z - 32.0,
        x + 1.0 + 32.0,
        y + 1.0 + 10.0,
        z + 1.0 + 32.0,
    ];
    let entities = &world.context_ref().entities;
    let ids: Vec<i32> = entities
        .query(&area, |_| true)
        .into_iter()
        .filter_map(|entry| match entry {
            crate::entity::index::IndexEntry::Entity(id) => Some(id),
            crate::entity::index::IndexEntry::Player(_) => None,
        })
        .filter(|id| {
            entities.get(*id).is_some_and(|entity| match &entity.kind {
                EntityKind::Mob(mob) => anger(mob).is_some_and(|a| a.angry_at == Some(uuid)),
                _ => false,
            })
        })
        .collect();
    for id in ids {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut *world,
            players: &mut players,
            id,
        };
        stop_being_angry(&mut cx);
    }
}

/// `ResetUniversalAngerTargetGoal`: see the module documentation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResetUniversalAngerGoal {
    /// `alertOthersOfSameType`.
    pub alert_others: bool,
    /// `lastHurtByPlayerTimestamp`.
    pub last_hurt_by_player_timestamp: i32,
}

impl ResetUniversalAngerGoal {
    /// `new ResetUniversalAngerTargetGoal(mob, alertOthersOfSameType)`.
    pub const fn new(alert_others: bool) -> Self {
        Self {
            alert_others,
            last_hurt_by_player_timestamp: 0,
        }
    }

    /// The goal's flags (none).
    pub fn flags(&self) -> Flags {
        0
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "ResetUniversalAngerTargetGoal"
    }

    /// `canUse`: `universal_anger` and a hurt by a player newer than the last one seen.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !cx.mob.rules().universal_anger {
            return false;
        }
        let state = &cx.mob.mob().mob;
        matches!(state.last_hurt_by_mob, Some((EntityRef::Player(_), _)))
            && state.last_hurt_by_mob_stamp > self.last_hurt_by_player_timestamp
    }

    /// `start`: the mob (and the others of its type when alerting) forget their targets and
    /// restart their timers.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.last_hurt_by_player_timestamp = cx.mob.mob().mob.last_hurt_by_mob_stamp;
        forget_and_refresh(cx.mob);
        if self.alert_others {
            let type_id = cx.mob.type_id();
            for id in same_type_nearby(cx.mob, type_id) {
                let mut other = MobCtx {
                    world: &mut *cx.mob.world,
                    players: &mut *cx.mob.players,
                    id,
                };
                if anger(other.mob()).is_some() {
                    forget_and_refresh(&mut other);
                }
            }
        }
    }

    /// `canContinueToUse`: the target goal's default, the use check again.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `stop`: nothing.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: nothing.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}
