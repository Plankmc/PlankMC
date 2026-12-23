//! Raid membership and raider rules (M11e SK-W, RV): the raiders of a raid by UUID and wave,
//! their leaders, and the rules that join, drop, buff and celebrate them.
//!
//! A raid owns ids and UUID sets, never entity references (design §1), so a membership
//! survives an unload and reload of its raiders: the entity that loads with one of these
//! UUIDs joins the raid again. [`RaidMembership`] is the source's `groupRaiderMap` and
//! `groupToLeaderMap`: raiders by wave and one leader per wave.
//!
//! The rules RV fills from `Raider`, `Raids` and the raider kinds:
//!
//! * [`RaiderState`]: one raider's raid association, wave, `canJoinRaid` and
//!   `ticksOutsideRaid`, with the join, death and persistence rules;
//! * [`RaidRaiders`]: the raider cleanup (`Raid.updateRaiders`) and health sum behind
//!   [`super::raid::RaidHost`], over a [`RaiderLookup`] of the level's entities;
//! * [`apply_raid_buffs`]: the one `nextFloat` of a pillager or vindicator and the
//!   enchantment provider it selects;
//! * [`celebrate_sound`]: each raider kind's celebration sound.

use std::collections::{BTreeMap, BTreeSet};

use plank_types::{BlockPos, SectionPos};

use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

use super::raid::{MAX_NO_ACTION_TIME, OUTSIDE_RAID_BOUNDS_TIMEOUT, RaidData, RaiderLoss};
use super::raid_waves::RaiderKind;

/// The raiders of one raid: their UUIDs, each one's wave, and the leader of each wave.
///
/// The source keeps a set of `Raider` objects per wave and a leader map; Plank keeps the
/// UUIDs (never entities) and treats UUID order as canonical (the source's sets are hash
/// sets). The flat [`Self::leader`] accessor is the lowest wave's leader, kept for the SK
/// seam's callers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RaidMembership {
    raiders: BTreeSet<u128>,
    waves: BTreeMap<u128, i32>,
    leaders: BTreeMap<i32, u128>,
}

impl RaidMembership {
    /// An empty membership.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether no raider is a member.
    pub fn is_empty(&self) -> bool {
        self.raiders.is_empty()
    }

    /// The number of members (`Raid.getTotalRaidersAlive` for one raid).
    pub fn len(&self) -> usize {
        self.raiders.len()
    }

    /// Whether `uuid` is a member.
    pub fn contains(&self, uuid: u128) -> bool {
        self.raiders.contains(&uuid)
    }

    /// The members, in UUID order.
    pub fn raiders(&self) -> impl Iterator<Item = u128> + '_ {
        self.raiders.iter().copied()
    }

    /// The wave `uuid` joined (`None` when it is not a member).
    pub fn wave_of(&self, uuid: u128) -> Option<i32> {
        self.waves.get(&uuid).copied()
    }

    /// The members of `wave`, in UUID order.
    pub fn raiders_of_wave(&self, wave: i32) -> impl Iterator<Item = u128> + '_ {
        self.waves
            .iter()
            .filter(move |(_, member_wave)| **member_wave == wave)
            .map(|(uuid, _)| *uuid)
    }

    /// The leader of the lowest wave that has one (the SK seam's single leader).
    pub fn leader(&self) -> Option<u128> {
        self.leaders.values().next().copied()
    }

    /// The leader of `wave`.
    pub fn leader_of_wave(&self, wave: i32) -> Option<u128> {
        self.leaders.get(&wave).copied()
    }

    /// Joins `uuid` to wave 0 (the SK seam's call), `false` when it already was a member.
    pub fn join(&mut self, uuid: u128, as_leader: bool) -> bool {
        self.join_in_wave(uuid, 0, as_leader)
    }

    /// Joins `uuid` to `wave` (`Raid.addWaveMob` plus `Raider.setWave`), making it the wave's
    /// leader when `as_leader` (`Raid.setLeader`). Returns whether it was a new member; an
    /// existing member moves to `wave`.
    pub fn join_in_wave(&mut self, uuid: u128, wave: i32, as_leader: bool) -> bool {
        let inserted = self.raiders.insert(uuid);
        if let Some(old) = self.waves.insert(uuid, wave)
            && old != wave
        {
            // A moved member no longer leads the wave it left.
            self.leaders
                .retain(|left, leader| *leader != uuid || *left == wave);
        }
        if as_leader {
            self.leaders.insert(wave, uuid);
        }
        inserted
    }

    /// Joins a raider that loaded from its saved record (`Raider.readAdditionalSaveData`): its
    /// saved wave, and the leader map when it is a patrol leader.
    pub fn join_loaded(&mut self, raider: &super::raid::LoadedRaider) -> bool {
        self.join_in_wave(raider.uuid, raider.wave, raider.patrol_leader)
    }

    /// Makes `uuid` the leader of `wave` (`Raid.setLeader`), returning the previous one.
    pub fn set_leader(&mut self, wave: i32, uuid: u128) -> Option<u128> {
        self.leaders.insert(wave, uuid)
    }

    /// Removes `wave`'s leader (`Raid.removeLeader`).
    pub fn remove_leader(&mut self, wave: i32) -> Option<u128> {
        self.leaders.remove(&wave)
    }

    /// Removes `uuid` (`Raid.removeFromRaid`; a leader leaves without a leader), `false` when
    /// it was no member.
    pub fn leave(&mut self, uuid: u128) -> bool {
        self.waves.remove(&uuid);
        self.leaders.retain(|_, leader| *leader != uuid);
        self.raiders.remove(&uuid)
    }
}

/// `Raids.canJoinRaid`: a raider may join while alive, allowed to, and not stuck for too long.
pub const fn can_join_raid(alive: bool, can_join_raid: bool, no_action_time: i32) -> bool {
    alive && can_join_raid && no_action_time <= MAX_NO_ACTION_TIME
}

/// One raider's raid association (`Raider`'s fields and saved keys).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RaiderState {
    /// The raid it belongs to (`raid`, saved as `RaidId` only while set).
    pub raid: Option<i32>,
    /// `Wave` (default 0).
    pub wave: i32,
    /// `CanJoinRaid` (default false).
    pub can_join_raid: bool,
    /// `PatrolLeader`: this raider may lead its wave (the banner carrier).
    pub patrol_leader: bool,
    /// `ticksOutsideRaid` (not saved).
    pub ticks_outside_raid: i32,
    /// `IS_CELEBRATING` (not saved).
    pub celebrating: bool,
}

/// What one raider's death asks of its raid (`Raider.die`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RaiderDeath {
    /// Whether the killer was a player and becomes a hero of the village.
    pub credit_hero: bool,
    /// The wave whose leader map loses this raider (a patrol leader).
    pub remove_leader_wave: Option<i32>,
    /// Whether the raid's total health is reduced (the source passes false on death).
    pub remove_from_total_health: bool,
}

impl RaiderState {
    /// Joins `raid` as wave `wave` (`Raid.joinRaid`'s fields): the raid is current, the wave
    /// set, joining is allowed and the outside counter resets.
    pub fn join(&mut self, raid: i32, wave: i32) {
        self.raid = Some(raid);
        self.wave = wave;
        self.can_join_raid = true;
        self.ticks_outside_raid = 0;
    }

    /// Leaves the raid (`setCurrentRaid(null)`); the other fields stay as the source leaves
    /// them.
    pub fn leave(&mut self) {
        self.raid = None;
    }

    /// `hasRaid`: a current raid or one nearby.
    pub fn has_raid(&self, nearby_raid: Option<i32>) -> bool {
        self.raid.is_some() || nearby_raid.is_some()
    }

    /// `hasActiveRaid`: a current raid that is active.
    pub fn has_active_raid(&self, active: bool) -> bool {
        self.raid.is_some() && active
    }

    /// `Raider.aiStep`'s join: every 20th game tick a raider that can join and has no raid
    /// joins the nearby one, returning its id.
    pub fn nearby_raid_to_join(
        &self,
        game_time: i64,
        nearby_raid: Option<i32>,
        alive: bool,
        no_action_time: i32,
    ) -> Option<i32> {
        if game_time % 20 != 0 || self.raid.is_some() {
            return None;
        }
        let raid = nearby_raid?;
        can_join_raid(alive, self.can_join_raid, no_action_time).then_some(raid)
    }

    /// `Raider.aiStep`'s other branch: a raider in a raid that can join resets its no-action
    /// time while targeting a player or an iron golem.
    pub fn target_resets_no_action(&self, target_is_player_or_golem: bool) -> bool {
        self.can_join_raid && self.raid.is_some() && target_is_player_or_golem
    }

    /// `Raider.die`: a player killer is credited as a hero, a patrol leader leaves its
    /// wave's leader map, and the raid drops it without touching total health.
    pub fn die(&self, killer_is_player: bool) -> RaiderDeath {
        RaiderDeath {
            credit_hero: killer_is_player,
            remove_leader_wave: self.wave_leaving(),
            remove_from_total_health: false,
        }
    }

    /// The wave whose leader this raider is when it leaves (`removeLeader` is called for a
    /// patrol leader); `None` otherwise. The membership drops the leader by UUID anyway.
    fn wave_leaving(&self) -> Option<i32> {
        self.patrol_leader.then_some(self.wave)
    }

    /// `removeWhenFarAway`: never in a raid.
    pub fn remove_when_far_away(&self, base: bool) -> bool {
        self.raid.is_none() && base
    }

    /// `requiresCustomPersistence`: always in a raid.
    pub fn requires_custom_persistence(&self, base: bool) -> bool {
        base || self.raid.is_some()
    }

    /// `Raider.finalizeSpawn`'s `setCanJoinRaid`: a naturally spawned witch cannot join.
    pub fn can_join_from_spawn(is_witch: bool, natural_spawn: bool) -> bool {
        !is_witch || !natural_spawn
    }
}

/// The raid buffs one raider gets from `applyRaidBuffs`: whether its weapon was enchanted and
/// the enchantment provider it was rolled from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RaidBuff {
    /// Whether the enchant check passed.
    pub enchant: bool,
    /// The provider's key (`minecraft:raid/...`), when a provider applies.
    pub provider: Option<&'static str>,
}

/// The enchantment provider of the pillager's crossbow after the normal wave count.
pub const RAID_PILLAGER_POST_WAVE_5: &str = "minecraft:raid/pillager_post_wave_5";
/// The provider of the pillager's crossbow after the easy wave count.
pub const RAID_PILLAGER_POST_WAVE_3: &str = "minecraft:raid/pillager_post_wave_3";
/// The provider of the vindicator's axe after the normal wave count.
pub const RAID_VINDICATOR_POST_WAVE_5: &str = "minecraft:raid/vindicator_post_wave_5";
/// The provider of the vindicator's axe.
pub const RAID_VINDICATOR: &str = "minecraft:raid/vindicator";

/// `applyRaidBuffs` of one raider kind: a pillager and a vindicator draw one `nextFloat` and
/// compare it to the raid's enchant odds (RA's [`super::raid_waves::enchant_odds`]); the
/// evoker, ravager and witch draw nothing. `wave` is the wave the raider joined.
pub fn apply_raid_buffs(
    kind: RaiderKind,
    wave: i32,
    omen_level: i32,
    random: &mut dyn RandomSource,
) -> RaidBuff {
    let odds = super::raid_waves::enchant_odds(omen_level);
    match kind {
        RaiderKind::Pillager => {
            let enchant = random.next_float() <= odds;
            let provider = if !enchant {
                None
            } else if wave > super::raid::num_groups(2) {
                Some(RAID_PILLAGER_POST_WAVE_5)
            } else if wave > super::raid::num_groups(1) {
                Some(RAID_PILLAGER_POST_WAVE_3)
            } else {
                None
            };
            RaidBuff { enchant, provider }
        }
        RaiderKind::Vindicator => {
            let enchant = random.next_float() <= odds;
            let provider = enchant.then_some(if wave > super::raid::num_groups(2) {
                RAID_VINDICATOR_POST_WAVE_5
            } else {
                RAID_VINDICATOR
            });
            RaidBuff { enchant, provider }
        }
        RaiderKind::Evoker | RaiderKind::Ravager | RaiderKind::Witch => RaidBuff {
            enchant: false,
            provider: None,
        },
    }
}

/// Applies a raider's [`RaidBuff`] to its equipment (`Pillager`/`Vindicator.applyRaidBuffs`):
/// a vindicator always wields a fresh iron axe, and a pillager whose roll passed with a
/// provider gets a new crossbow; when the roll passed, the provider enchants the weapon
/// through [`crate::enchant::provider`]. The provider entries are `single` ones, so no
/// random draw happens here (the roll was the one `nextFloat`).
pub fn apply_raid_buff_to_mob(
    mob: &mut crate::entity::mob::Mob,
    kind: RaiderKind,
    buff: RaidBuff,
    random: &mut dyn RandomSource,
) {
    use plank_items::components::equippable::EquipmentSlot;

    fn weapon(name: &str) -> plank_items::ItemStack {
        plank_items::ItemId::from_name(name).map_or_else(plank_items::ItemStack::default, |id| {
            plank_items::ItemStack::of(id, 1)
        })
    }

    /// Enchants `stack` from the provider, if any.
    fn enchant(
        stack: &mut plank_items::ItemStack,
        provider: Option<&str>,
        random: &mut dyn RandomSource,
    ) {
        if let Some(provider) = provider {
            let _ = crate::enchant::provider::apply(stack, provider, random);
        }
    }

    match kind {
        RaiderKind::Vindicator => {
            let mut axe = weapon("minecraft:iron_axe");
            if buff.enchant {
                enchant(&mut axe, buff.provider, random);
            }
            mob.mob.equipment.set(EquipmentSlot::Mainhand, axe);
        }
        RaiderKind::Pillager if buff.enchant && buff.provider.is_some() => {
            let mut crossbow = weapon("minecraft:crossbow");
            enchant(&mut crossbow, buff.provider, random);
            mob.mob.equipment.set(EquipmentSlot::Mainhand, crossbow);
        }
        _ => {}
    }
}

/// `Raider.getCelebrateSound` of a raider kind.
pub const fn celebrate_sound(kind: RaiderKind) -> &'static str {
    match kind {
        RaiderKind::Pillager => "minecraft:entity.pillager.celebrate",
        RaiderKind::Vindicator => "minecraft:entity.vindicator.celebrate",
        RaiderKind::Evoker => "minecraft:entity.evoker.celebrate",
        RaiderKind::Ravager => "minecraft:entity.ravager.celebrate",
        RaiderKind::Witch => "minecraft:entity.witch.celebrate",
    }
}

/// What the raid code reports about a raider (M11e SK-W). The neutral implementation does
/// nothing; RV implements the rules behind it.
pub trait RaiderHooks {
    /// Whether raider `raider` may join raid `raid`.
    fn can_join(&mut self, raid: i32, raider: i32) -> bool {
        let _ = (raid, raider);
        true
    }

    /// `raider` joined `raid`.
    fn joined(&mut self, raid: i32, raider: i32) {
        let _ = (raid, raider);
    }

    /// `raider` left `raid` (death, conversion, despawn or unload).
    fn left(&mut self, raid: i32, raider: i32) {
        let _ = (raid, raider);
    }
}

/// The neutral raider hooks: every join is allowed and nothing is reported.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoRaiderHooks;

impl RaiderHooks for NoRaiderHooks {}

/// Facts about one raider the raid cleanup needs, from the level's entity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RaiderFacts {
    /// The raider's entity id.
    pub entity: i32,
    /// Its health.
    pub health: f32,
    /// `isRemoved`.
    pub removed: bool,
    /// The level key of the raider's dimension (`minecraft:overworld`).
    pub dimension: &'static str,
    /// `center.distSqr(raider.blockPosition())`, squared blocks as a double.
    pub distance_to_center_sqr: f64,
    /// `tickCount`.
    pub tick_count: i32,
    /// Whether the level still has the entity of this UUID.
    pub entity_in_level: bool,
    /// `getNoActionTime`.
    pub no_action_time: i32,
    /// Whether the raider stands in a village (`ServerLevel.isVillage`).
    pub in_village: bool,
}

/// The level's raider facts (`ServerLevel`'s entity lookup and village check).
pub trait RaiderLookup {
    /// The level's key.
    fn level_key(&self) -> &'static str {
        "minecraft:overworld"
    }

    /// The facts of raider `uuid`, `None` when the level has no such entity.
    fn raider(&self, uuid: u128) -> Option<RaiderFacts>;
}

/// The neutral lookup: no raider is known.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoRaiders;

impl RaiderLookup for NoRaiders {
    fn raider(&self, _uuid: u128) -> Option<RaiderFacts> {
        None
    }
}

/// What one raid keeps beside its saved record for the raider rules: the entities that joined,
/// the ticks each has been outside a raid, and who is celebrating.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RaidAux {
    joined: BTreeSet<i32>,
    ticks_outside: BTreeMap<u128, i32>,
    celebrating: BTreeSet<u128>,
}

impl RaidAux {
    /// The raiders that joined by entity id, in id order.
    pub fn joined(&self) -> impl Iterator<Item = i32> + '_ {
        self.joined.iter().copied()
    }

    /// `ticksOutsideRaid` of `uuid`.
    pub fn ticks_outside_raid(&self, uuid: u128) -> i32 {
        self.ticks_outside.get(&uuid).copied().unwrap_or(0)
    }

    /// Whether `uuid` is celebrating.
    pub fn is_celebrating(&self, uuid: u128) -> bool {
        self.celebrating.contains(&uuid)
    }
}

/// The RV raider book: the per-raid aux state behind [`RaiderHooks`] and the cleanup and
/// health sum behind [`super::raid::RaidHost`], over a [`RaiderLookup`].
///
/// It holds no entity references: the joined entity ids and UUID-keyed counters only.
#[derive(Debug, Clone, Default)]
pub struct RaidRaiders<L: RaiderLookup> {
    lookup: L,
    raids: BTreeMap<i32, RaidAux>,
}

impl<L: RaiderLookup> RaidRaiders<L> {
    /// A book over `lookup`.
    pub fn new(lookup: L) -> Self {
        Self {
            lookup,
            raids: BTreeMap::new(),
        }
    }

    /// The level's raider facts.
    pub const fn lookup(&self) -> &L {
        &self.lookup
    }

    /// The aux state of `raid`.
    pub fn aux(&self, raid: i32) -> Option<&RaidAux> {
        self.raids.get(&raid)
    }

    /// The book's part of `Raid.joinRaid`: the raider's ticks outside a raid start over.
    pub fn rejoined(&mut self, raid: i32, uuid: u128, entity: i32) {
        let aux = self.raids.entry(raid).or_default();
        aux.ticks_outside.remove(&uuid);
        aux.joined.insert(entity);
    }

    /// Sets whether `uuid` of `raid` is celebrating (`Raider.setCelebrating`).
    pub fn set_celebrating(&mut self, raid: i32, uuid: u128, celebrating: bool) {
        let aux = self.raids.entry(raid).or_default();
        if celebrating {
            aux.celebrating.insert(uuid);
        } else {
            aux.celebrating.remove(&uuid);
        }
    }

    /// Whether `uuid` of `raid` is celebrating.
    pub fn is_celebrating(&self, raid: i32, uuid: u128) -> bool {
        self.raids
            .get(&raid)
            .is_some_and(|aux| aux.is_celebrating(uuid))
    }

    /// Forgets the raiders of `raid` (the raid was removed).
    pub fn remove_raid(&mut self, raid: i32) -> Option<RaidAux> {
        self.raids.remove(&raid)
    }

    /// The cleanup of `Raid.updateRaiders`: the raiders of `membership` the level says must
    /// leave, with the source's conditions in order, counting the ticks each spends outside
    /// the raid bounds. Leader removal is the membership's (`leave` drops a wave's leader).
    pub fn cleanup(&mut self, raid: i32, membership: &RaidMembership) -> Vec<RaiderLoss> {
        let lookup = &self.lookup;
        Self::cleanup_in(&mut self.raids, lookup, raid, membership)
    }

    /// [`Self::cleanup`] over a lookup the caller supplies for this call (one that borrows the
    /// level, which a stored lookup cannot), keeping this book's per-raid state.
    pub fn cleanup_with(
        &mut self,
        lookup: &dyn RaiderLookup,
        raid: i32,
        membership: &RaidMembership,
    ) -> Vec<RaiderLoss> {
        Self::cleanup_in(&mut self.raids, lookup, raid, membership)
    }

    fn cleanup_in(
        raids: &mut BTreeMap<i32, RaidAux>,
        lookup: &dyn RaiderLookup,
        raid: i32,
        membership: &RaidMembership,
    ) -> Vec<RaiderLoss> {
        let level = lookup.level_key();
        let aux = raids.entry(raid).or_default();
        let mut losses = Vec::new();
        for uuid in membership.raiders() {
            let Some(facts) = lookup.raider(uuid) else {
                continue;
            };
            let mut remove = facts.removed
                || facts.dimension != level
                || facts.distance_to_center_sqr
                    >= f64::from(super::raid::RAID_REMOVAL_THRESHOLD_SQR);
            if !remove && facts.tick_count > 600 {
                if !facts.entity_in_level {
                    remove = true;
                }
                if !remove && !facts.in_village && facts.no_action_time > MAX_NO_ACTION_TIME {
                    let ticks = aux.ticks_outside.entry(uuid).or_insert(0);
                    *ticks += 1;
                }
                if !remove && aux.ticks_outside_raid(uuid) >= OUTSIDE_RAID_BOUNDS_TIMEOUT {
                    remove = true;
                }
            }
            if remove {
                aux.ticks_outside.remove(&uuid);
                aux.joined.remove(&facts.entity);
                aux.celebrating.remove(&uuid);
                losses.push(RaiderLoss {
                    uuid,
                    entity: facts.entity,
                    health: facts.health,
                    patrol_leader: false,
                });
            }
        }
        losses
    }
}

impl<L: RaiderLookup> RaiderHooks for RaidRaiders<L> {
    fn joined(&mut self, raid: i32, raider: i32) {
        self.raids.entry(raid).or_default().joined.insert(raider);
    }

    fn left(&mut self, raid: i32, raider: i32) {
        if let Some(aux) = self.raids.get_mut(&raid) {
            aux.joined.remove(&raider);
        }
    }
}

impl<L: RaiderLookup> super::raid_rewards::RaidRewardHooks for RaidRaiders<L> {}

impl<L: RaiderLookup> super::raid::RaidHost for RaidRaiders<L> {
    fn update_raiders(
        &mut self,
        raid: i32,
        _center: BlockPos,
        membership: &RaidMembership,
    ) -> Vec<RaiderLoss> {
        self.cleanup(raid, membership)
    }

    fn living_health(&mut self, _raid: i32, membership: &RaidMembership) -> f32 {
        membership
            .raiders()
            .filter_map(|uuid| self.lookup.raider(uuid))
            .map(|facts| facts.health)
            .sum()
    }
}

// ---------------------------------------------------------------------------------------------
// The raider goals' view of a raid
// ---------------------------------------------------------------------------------------------

/// `ServerLevel.getRaidAt`'s search radius, squared (`Raid.VALID_RAID_RADIUS_SQR`).
pub const RAID_SEARCH_RADIUS_SQR: i32 = super::raid::VALID_RAID_RADIUS_SQR;

/// One raid as a raider goal sees it: the `Raid` queries its goals use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the source's independent raid queries"
)]
pub struct GoalRaid {
    /// The raid id.
    pub id: i32,
    /// `isActive`.
    pub active: bool,
    /// `isStarted`.
    pub started: bool,
    /// `isOver` (victory or loss).
    pub over: bool,
    /// `isLoss`.
    pub loss: bool,
    /// `isVictory`.
    pub victory: bool,
    /// The raid centre.
    pub center: BlockPos,
    /// `getGroupsSpawned`.
    pub groups_spawned: i32,
    /// `getRaidOmenLevel`.
    pub omen_level: i32,
}

impl GoalRaid {
    /// The view of one stored raid.
    pub fn of(data: &RaidData) -> Self {
        Self {
            id: data.id,
            active: data.active,
            started: data.started,
            over: data.is_over(),
            loss: data.is_loss(),
            victory: data.is_victory(),
            center: data.center,
            groups_spawned: data.groups_spawned,
            omen_level: data.raid_omen_level,
        }
    }

    /// `hasActiveRaid` and `!isOver`, the condition of the goals that follow a raid.
    pub const fn is_active_and_not_over(&self) -> bool {
        self.active && !self.over
    }

    /// The bottom centre of the raid (`Vec3.atBottomCenterOf(center)`), the point the
    /// pathfinding goal walks towards.
    pub fn bottom_center(&self) -> plank_types::Vec3 {
        plank_types::Vec3::new(
            f64::from(self.center.x) + 0.5,
            f64::from(self.center.y),
            f64::from(self.center.z) + 0.5,
        )
    }
}

/// A raider's current raid and wave (`getCurrentRaid` and `getWave`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CurrentRaid {
    /// The wave it joined.
    pub wave: i32,
    /// The raid.
    pub raid: GoalRaid,
}

/// The raid `id` of the level's saved data, if it is loaded.
pub fn raid_of(world: &mut dyn BlockWorld, id: i32) -> Option<GoalRaid> {
    world.raid_level()?.raids()?.get(id).map(GoalRaid::of)
}

/// The nearest active raid around `pos` (`ServerLevel.getRaidAt`).
pub fn nearby_active_raid(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<i32> {
    world
        .raid_level()?
        .raids()?
        .get_nearby_raid(pos, RAID_SEARCH_RADIUS_SQR)
}

/// `ServerLevel.isVillage(pos)`: within one section of a village centre.
pub fn is_village(world: &mut dyn BlockWorld, pos: BlockPos) -> bool {
    let section = SectionPos::new(pos.x >> 4, pos.y >> 4, pos.z >> 4);
    world.poi_sections_to_village(section) <= 1
}

/// The raid and wave `uuid` is a member of, if any (`getCurrentRaid`).
pub fn current_raid(world: &mut dyn BlockWorld, uuid: u128) -> Option<CurrentRaid> {
    let (id, wave) = world.context().raids.raider_raid(uuid)?;
    Some(CurrentRaid {
        wave,
        raid: raid_of(world, id)?,
    })
}

/// `Raider.hasActiveRaid`: the raider is a member of a raid whose stored record is active.
/// Read-only, so a goal holding a shared level view can ask it.
pub fn has_active_raid(world: &dyn BlockWorld, uuid: u128) -> bool {
    let Some((id, _)) = world.context_ref().raids.raider_raid(uuid) else {
        return false;
    };
    world
        .raid_store()
        .and_then(|store| store.get(id))
        .is_some_and(|raid| raid.active)
}

/// The leader of `wave` of `raid`, when one was elected.
pub fn wave_leader(world: &mut dyn BlockWorld, raid: i32, wave: i32) -> Option<u128> {
    world
        .context()
        .raids
        .get(raid)?
        .membership()
        .leader_of_wave(wave)
}

/// Makes `uuid` the leader of `wave` (`Raid.setLeader`), returning the previous one.
pub fn set_wave_leader(
    world: &mut dyn BlockWorld,
    raid: i32,
    wave: i32,
    uuid: u128,
) -> Option<u128> {
    world
        .context()
        .raids
        .get_mut(raid)?
        .membership_mut()
        .set_leader(wave, uuid)
}

/// Removes `wave`'s leader (`Raid.removeLeader`).
pub fn remove_wave_leader(world: &mut dyn BlockWorld, raid: i32, wave: i32) -> Option<u128> {
    world
        .context()
        .raids
        .get_mut(raid)?
        .membership_mut()
        .remove_leader(wave)
}

/// Joins raider `uuid` to `raid` as `wave` (`Raid.joinRaid`'s bookkeeping without the entity
/// placement): the runtime membership and the saved data's dirty flag. Returns whether the
/// raid exists and the raider was a new member.
pub fn join_raid(
    world: &mut dyn BlockWorld,
    raid: i32,
    wave: i32,
    uuid: u128,
    as_leader: bool,
) -> bool {
    if raid_of(world, raid).is_none() {
        return false;
    }
    if let Some(level) = world.raid_level() {
        level.mark_raids_dirty();
    }
    world
        .context()
        .raids
        .entry(raid, || i64::from(raid))
        .membership_mut()
        .join_in_wave(uuid, wave, as_leader)
}

/// Leaves `raid` (`Raid.removeFromRaid`), returning whether it was a member.
pub fn leave_raid(world: &mut dyn BlockWorld, raid: i32, uuid: u128) -> bool {
    let left = world
        .context()
        .raids
        .get_mut(raid)
        .is_some_and(|runtime| runtime.membership_mut().leave(uuid));
    if left && let Some(level) = world.raid_level() {
        level.mark_raids_dirty();
    }
    left
}

/// `PathfindToRaidGoal.canUse`'s raid part: no target, no controlling passenger, an active
/// raid that is not over, and outside a village.
pub fn pathfind_to_raid_can_use(
    has_target: bool,
    controlling_passenger: bool,
    current: Option<&CurrentRaid>,
    in_village: bool,
) -> bool {
    !has_target
        && !controlling_passenger
        && current.is_some_and(|current| current.raid.is_active_and_not_over())
        && !in_village
}

/// `PathfindToRaidGoal.canContinueToUse`.
pub fn pathfind_to_raid_can_continue(current: Option<&CurrentRaid>, in_village: bool) -> bool {
    current.is_some_and(|current| current.raid.is_active_and_not_over()) && !in_village
}

/// `ObtainRaidLeaderBannerGoal.cannotPickUpBanner`: Paper's `mob_griefing` rule first, then an
/// active raid that is not over, a raider able to lead, no banner already worn, and no living
/// leader of its wave. The leader's aliveness is the membership's: the cleanup drops dead ones.
#[allow(
    clippy::fn_params_excessive_bools,
    reason = "the source's independent conditions"
)]
pub fn cannot_pick_up_banner(
    mob_griefing: bool,
    current: Option<&CurrentRaid>,
    can_be_leader: bool,
    has_banner: bool,
    leader_present: bool,
) -> bool {
    if !mob_griefing {
        return true;
    }
    let Some(current) = current else {
        return true;
    };
    if !current.raid.is_active_and_not_over() || !can_be_leader || has_banner {
        return true;
    }
    leader_present
}

/// `RaiderCelebration.canUse`: alive, no target, in a raid that was lost.
pub fn celebration_can_use(alive: bool, has_target: bool, current: Option<&CurrentRaid>) -> bool {
    alive && !has_target && current.is_some_and(|current| current.raid.loss)
}

/// `RaiderMoveThroughVillageGoal.isValidRaid`: an active raid that is not over.
pub fn move_through_village_raid_ok(current: Option<&CurrentRaid>) -> bool {
    current.is_some_and(|current| current.raid.is_active_and_not_over())
}

#[cfg(test)]
mod tests;
