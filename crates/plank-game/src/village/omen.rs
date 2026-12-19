//! Omen effects (M11e RA): bad omen's conversion into a raid omen, the raid omen's expiry
//! starting or joining a raid, and the raid omen level that raid keeps.
//!
//! The effects themselves already exist as data (`minecraft:bad_omen`, `minecraft:raid_omen`
//! and `minecraft:hero_of_the_village`, [`crate::living::effects::behaviour`]). The rules here
//! are the source's:
//!
//! * `BadOmenMobEffect.applyEffectTick`: a non-spectator player in a non-peaceful level who is
//!   in a village, and has no raid there or one below [`MAX_RAID_OMEN_LEVEL`], gains a
//!   [`RAID_OMEN_DURATION`]-tick raid omen of the bad omen's amplifier, remembers the position
//!   it happened at, and loses the bad omen (the tick returns false);
//! * `RaidOmenMobEffect`: the raid omen ticks only on its last tick
//!   ([`should_apply_tick`]); when it does and a position was remembered,
//!   [`create_or_extend_raid`] runs, the position is cleared and the effect ends;
//! * `Raid.absorbRaidOmen`: the raid omen level grows by the effect's amplifier plus one,
//!   capped at [`MAX_RAID_OMEN_LEVEL`];
//! * `Raids.createOrExtendRaid`, including Paper's moved map insert and cancellable
//!   `RaidTriggerEvent` (a cancelled event removes the raid omen effect).
//!
//! [`OmenHooks`] reports the transitions to the rest of the game and [`OmenWorld`] is what the
//! rules ask of the level (difficulty, game rule, village POIs, the raid store). Neither draws
//! from a random: the omen chain has no random draw in the source.

use plank_types::BlockPos;

use crate::hooks::{Decision, GameHooks, PlayerRef, RaidTrigger, Scope};
use crate::village::raid::DEFAULT_MAX_RAID_OMEN_LEVEL;

/// `Raid.MAX_RAID_OMEN_LEVEL` (`Raid.DEFAULT_MAX_RAID_OMEN_LEVEL`): the highest omen level.
pub const MAX_RAID_OMEN_LEVEL: i32 = DEFAULT_MAX_RAID_OMEN_LEVEL;

/// The duration of the raid omen a consumed bad omen applies (`new MobEffectInstance(RAID_OMEN,
/// 600, amplifier)`).
pub const RAID_OMEN_DURATION: i32 = 600;

/// `Raids.createOrExtendRaid`'s village search radius (`getInRange(..., raidPosition, 64, ...)`).
pub const VILLAGE_POI_SEARCH_RADIUS: i32 = 64;

/// `Difficulty.PEACEFUL`'s id.
const PEACEFUL: i32 = 0;

/// The effect ids the omen rules read (`MobEffects.BAD_OMEN`, `RAID_OMEN` and
/// `HERO_OF_THE_VILLAGE`).
pub mod effects {
    /// `minecraft:bad_omen`.
    pub const BAD_OMEN: &str = "minecraft:bad_omen";
    /// `minecraft:raid_omen`.
    pub const RAID_OMEN: &str = "minecraft:raid_omen";
    /// `minecraft:hero_of_the_village`.
    pub const HERO_OF_THE_VILLAGE: &str = "minecraft:hero_of_the_village";
}

/// What the omen rules report to the rest of the game (M11e SK-W).
///
/// The neutral implementation does nothing. Implementations must not draw from a random
/// here: the omen rules own their draws, if any, before they call a hook.
pub trait OmenHooks {
    /// A player's bad omen was consumed entering a village: the raid it started or joined,
    /// if the village had one.
    fn bad_omen_consumed(&mut self, player: i32, raid: Option<i32>) {
        let _ = (player, raid);
    }

    /// A player's raid omen expired: the raid it started or joined, if any.
    fn raid_omen_expired(&mut self, player: i32, raid: Option<i32>) {
        let _ = (player, raid);
    }

    /// A player's omen level changed (`raid_omen` amplifier), for the client's effect icon.
    fn omen_level_changed(&mut self, player: i32, level: i32) {
        let _ = (player, level);
    }

    /// Paper's `RaidTriggerEvent` cancelled the start: the raid omen effect is removed
    /// (`player.removeEffect(RAID_OMEN)`), unlike a refused start, which leaves it to expire.
    fn raid_omen_cancelled(&mut self, player: i32) {
        let _ = player;
    }
}

/// The neutral omen hooks: nothing is reported.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoOmenHooks;

impl OmenHooks for NoOmenHooks {}

/// A raid's omen level while the raid is forming (the stored `raid_omen_level`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RaidOmen {
    /// The omen level, 0 to [`MAX_RAID_OMEN_LEVEL`].
    pub level: i32,
    /// Ticks left before it expires.
    pub ticks_left: i32,
}

impl RaidOmen {
    /// The omen of `level` with `ticks_left` left, the level clamped.
    pub fn new(level: i32, ticks_left: i32) -> Self {
        Self {
            level: level.clamp(0, MAX_RAID_OMEN_LEVEL),
            ticks_left,
        }
    }

    /// Whether the omen is gone (expired or never applied).
    pub const fn is_expired(&self) -> bool {
        self.ticks_left <= 0
    }

    /// The hero effect's amplifier for this omen level (`raidOmenLevel - 1`).
    pub const fn hero_amplifier(&self) -> i32 {
        self.level - 1
    }

    /// One tick, `false` when it just expired.
    pub fn tick(&mut self) -> bool {
        if self.ticks_left > 0 {
            self.ticks_left -= 1;
        }
        self.ticks_left > 0
    }

    /// `RaidOmenMobEffect.shouldApplyEffectTickThisTick`: only on the last tick.
    pub const fn should_apply_tick(&self) -> bool {
        should_apply_tick(self.ticks_left)
    }
}

/// `RaidOmenMobEffect.shouldApplyEffectTickThisTick(remainingDuration, amplification)` for a
/// remaining duration: only the last tick.
pub const fn should_apply_tick(remaining_duration: i32) -> bool {
    remaining_duration == 1
}

/// One active effect the omen rules read: its amplifier and remaining duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OmenEffect {
    /// The amplifier (0 for level I).
    pub amplifier: i32,
    /// The remaining duration in ticks.
    pub duration: i32,
}

/// A player as the omen rules see and change them: position, spectator state, the two omen
/// effects and the position the bad omen was converted at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OmenPlayer {
    /// The player's entity id.
    pub entity: i32,
    /// The player's UUID.
    pub uuid: u128,
    /// Whether the player is a spectator.
    pub spectator: bool,
    /// The player's block position.
    pub position: BlockPos,
    /// `minecraft:bad_omen`, if active.
    pub bad_omen: Option<OmenEffect>,
    /// `minecraft:raid_omen`, if active.
    pub raid_omen: Option<RaidOmen>,
    /// `ServerPlayer.raidOmenPosition`: where the bad omen was converted.
    pub raid_omen_position: Option<BlockPos>,
}

impl OmenPlayer {
    /// A player `entity` (`uuid`) at `position`, adult, alive, with no omen effect.
    pub const fn new(entity: i32, uuid: u128, position: BlockPos) -> Self {
        Self {
            entity,
            uuid,
            spectator: false,
            position,
            bad_omen: None,
            raid_omen: None,
            raid_omen_position: None,
        }
    }

    /// The player as a hook event names them.
    pub const fn player_ref(&self) -> PlayerRef {
        PlayerRef {
            entity_id: self.entity,
            uuid: self.uuid,
        }
    }
}

/// One raid as the omen rules see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OmenRaid {
    /// The raid's id in the level's store.
    pub id: i32,
    /// Its `raid_omen_level`.
    pub omen_level: i32,
    /// Its `started`.
    pub started: bool,
    /// Whether its status is `ongoing` (`Raid.isInProgress`, Paper's addition).
    pub in_progress: bool,
    /// Whether the level's store already holds it (`raidMap.containsValue`).
    pub registered: bool,
}

/// What the omen rules ask of the level (M11e RA).
///
/// The defaults are the neutral level: normal difficulty, the raids game rule on, any position
/// able to start a raid, no village, no raid. The application implements them over the real
/// level, the POI manager and the raids saved data.
pub trait OmenWorld {
    /// The difficulty id (0 peaceful, 1 easy, 2 normal, 3 hard).
    fn difficulty(&self) -> i32 {
        2
    }

    /// The `raids` game rule.
    fn raids_enabled(&self) -> bool {
        true
    }

    /// `EnvironmentAttributes.CAN_START_RAID` at `pos`.
    fn can_start_raid(&self, _pos: BlockPos) -> bool {
        true
    }

    /// `ServerLevel.isVillage` at `pos`.
    fn is_village(&self, _pos: BlockPos) -> bool {
        false
    }

    /// The occupied village POIs within `radius` of `pos`, in the POI manager's query order
    /// (`PoiManager.getInRange` with the village tag and `IS_OCCUPIED`).
    fn village_pois(&self, _pos: BlockPos, _radius: i32) -> Vec<BlockPos> {
        Vec::new()
    }

    /// `level.getRaidAt(pos)`: the nearest active raid within the raid radius.
    fn raid_at(&self, _pos: BlockPos) -> Option<OmenRaid> {
        None
    }

    /// `Raids.getOrCreateRaid`: the raid near `center`, or a new unregistered one.
    fn get_or_create_raid(&mut self, _center: BlockPos, _difficulty: i32) -> OmenRaid {
        OmenRaid {
            id: 0,
            omen_level: 0,
            started: false,
            in_progress: true,
            registered: false,
        }
    }

    /// Puts an unregistered raid into the level's store (`raidMap.put(getUniqueId(), raid)`).
    fn register_raid(&mut self, _raid: i32) {}

    /// `Raid.absorbRaidOmen(player)`: adds the raid omen effect's amplifier plus one to
    /// raid `raid`, capped; the new level. Without a raid omen effect the level does
    /// not change. When the raid's first wave has not spawned, the absorbing player
    /// also gets the `raid_trigger` statistic and the raid-omen trigger.
    fn absorb_raid_omen(&mut self, _raid: i32, _player: i32, _amplifier: Option<i32>) -> i32 {
        0
    }

    /// The saved data changed (`Raids.setDirty`).
    fn mark_raids_dirty(&mut self) {}

    /// The level's key for event scopes, e.g. `minecraft:overworld`.
    fn level_key(&self) -> &'static str {
        "minecraft:overworld"
    }
}

/// The neutral omen world: no village and no raid.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoOmenWorld;

impl OmenWorld for NoOmenWorld {}

/// How [`create_or_extend_raid`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RaidStart {
    /// The raid the omen started or joined.
    Started(i32),
    /// Paper's `RaidTriggerEvent` cancelled it (the raid omen effect is removed).
    Cancelled,
    /// No raid: the player is a spectator, the raids game rule is off, or the position cannot
    /// start a raid. The raid omen effect is left to expire.
    Refused,
}

impl RaidStart {
    /// The raid's id, if one was started or joined.
    pub const fn raid(self) -> Option<i32> {
        match self {
            Self::Started(raid) => Some(raid),
            Self::Cancelled | Self::Refused => None,
        }
    }
}

/// `Raid.absorbRaidOmen`'s level arithmetic: `level + amplifier + 1`, clamped to
/// `0..=MAX_RAID_OMEN_LEVEL`; without an effect the level is unchanged.
pub fn absorb_raid_omen(level: i32, amplifier: Option<i32>) -> i32 {
    match amplifier {
        Some(amplifier) => level
            .wrapping_add(amplifier)
            .wrapping_add(1)
            .clamp(0, MAX_RAID_OMEN_LEVEL),
        None => level,
    }
}

/// `BadOmenMobEffect.applyEffectTick`: returns whether the bad omen effect stays (true) or is
/// consumed (false). A consumed bad omen applies a raid omen of the same amplifier and
/// remembers the position.
///
/// The caller adds/removes the effects from the returned value, as the effect dispatcher does.
pub fn bad_omen_tick(
    player: &mut OmenPlayer,
    world: &dyn OmenWorld,
    omen_hooks: &mut dyn OmenHooks,
) -> bool {
    if player.spectator || world.difficulty() == PEACEFUL || !world.is_village(player.position) {
        return true;
    }
    let raid = world.raid_at(player.position);
    if raid.is_none_or(|raid| raid.omen_level < MAX_RAID_OMEN_LEVEL) {
        let amplifier = player.bad_omen.map_or(0, |effect| effect.amplifier);
        player.raid_omen = Some(RaidOmen::new(amplifier, RAID_OMEN_DURATION));
        player.raid_omen_position = Some(player.position);
        omen_hooks.bad_omen_consumed(player.entity, raid.map(|raid| raid.id));
        omen_hooks.omen_level_changed(player.entity, amplifier);
        return false;
    }
    true
}

/// `RaidOmenMobEffect.applyEffectTick`: returns whether the raid omen effect stays. At the
/// remembered position it starts or joins a raid and always clears the position.
///
/// The effect dispatcher calls this only when [`should_apply_tick`] is true.
pub fn raid_omen_tick(
    player: &mut OmenPlayer,
    world: &mut dyn OmenWorld,
    hooks: &dyn GameHooks,
    omen_hooks: &mut dyn OmenHooks,
) -> bool {
    if player.spectator {
        return true;
    }
    let Some(position) = player.raid_omen_position else {
        return true;
    };
    let start = create_or_extend_raid(player, position, world, hooks);
    player.raid_omen_position = None;
    match start {
        RaidStart::Started(raid) => omen_hooks.raid_omen_expired(player.entity, Some(raid)),
        RaidStart::Cancelled => {
            player.raid_omen = None;
            omen_hooks.raid_omen_cancelled(player.entity);
            omen_hooks.raid_omen_expired(player.entity, None);
        }
        RaidStart::Refused => omen_hooks.raid_omen_expired(player.entity, None),
    }
    false
}

/// `Raids.createOrExtendRaid`: finds the village's centre around `raid_position` from its
/// occupied village POIs, gets or creates the raid there, fires Paper's `RaidTriggerEvent`
/// before registering and absorbing the omen, and marks the saved data dirty.
///
/// A cancelled event removes the raid omen effect (`RaidStart::Cancelled`).
pub fn create_or_extend_raid(
    player: &OmenPlayer,
    raid_position: BlockPos,
    world: &mut dyn OmenWorld,
    hooks: &dyn GameHooks,
) -> RaidStart {
    if player.spectator {
        return RaidStart::Refused;
    }
    if !world.raids_enabled() {
        return RaidStart::Refused;
    }
    if !world.can_start_raid(raid_position) {
        return RaidStart::Refused;
    }
    let pois = world.village_pois(raid_position, VILLAGE_POI_SEARCH_RADIUS);
    let center = village_center(raid_position, &pois);
    let difficulty = world.difficulty();
    let mut raid = world.get_or_create_raid(center, difficulty);
    if !raid.started || (raid.in_progress && raid.omen_level < MAX_RAID_OMEN_LEVEL) {
        let scope = Scope::level(world.level_key());
        let event = RaidTrigger {
            raid: raid.id,
            player: player.player_ref(),
            center,
            omen_level: raid.omen_level,
        };
        if hooks.raid_trigger(scope, &event) == Decision::Cancel {
            return RaidStart::Cancelled;
        }
        if !raid.started && !raid.registered {
            world.register_raid(raid.id);
            raid.registered = true;
        }
        world.absorb_raid_omen(
            raid.id,
            player.entity,
            player.raid_omen.map(|omen| omen.level),
        );
    }
    world.mark_raids_dirty();
    RaidStart::Started(raid.id)
}

/// `Raids.createOrExtendRaid`'s centre: the floor of the average of the occupied village
/// POIs, or `raid_position` when there is none.
fn village_center(raid_position: BlockPos, pois: &[BlockPos]) -> BlockPos {
    if pois.is_empty() {
        return raid_position;
    }
    #[allow(
        clippy::cast_precision_loss,
        reason = "the source's Vec3 average of block coordinates"
    )]
    let count = pois.len() as f64;
    let mut x = 0.0;
    let mut y = 0.0;
    let mut z = 0.0;
    for pos in pois {
        x += f64::from(pos.x);
        y += f64::from(pos.y);
        z += f64::from(pos.z);
    }
    x /= count;
    y /= count;
    z /= count;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Mth.floor(double) narrows to int"
    )]
    let center = BlockPos::new(x.floor() as i32, y.floor() as i32, z.floor() as i32);
    center
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, reason = "test data")]

    use std::collections::BTreeMap;

    use sha2::{Digest, Sha256};

    use super::*;
    use crate::hooks::HookId;
    use crate::hooks::NoHooks;
    use crate::hooks::recording::{Answer, Call, RecordingHooks};
    use crate::village::poi::{Occupancy, PoiKind, PoiManager};
    use crate::village::raid::{RaidData, RaidStatus, VALID_RAID_RADIUS_SQR};
    use crate::village::raid_store::RaidsStore;

    // --- the oracle's fixture frame ---------------------------------------------------------

    /// The oracle's ground level.
    const GROUND_Y: i32 = -124;
    /// The oracle's fixture origin, recovered so that its printed absolute positions match
    /// (`raidPos = rel(16, GROUND_Y, 18)` is (80, -60, 82) and the village centre is
    /// (79, -60, 83)).
    const ORIGIN: BlockPos = BlockPos::new(64, 64, 64);

    fn rel(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(ORIGIN.x + x, ORIGIN.y + y, ORIGIN.z + z)
    }

    /// `RaidGolden.relName`: a position relative to the fixture origin, or `-`.
    fn rel_name(pos: Option<BlockPos>) -> String {
        pos.map_or_else(
            || "-".to_owned(),
            |pos| {
                format!(
                    "{},{},{}",
                    pos.x - ORIGIN.x,
                    pos.y - ORIGIN.y,
                    pos.z - ORIGIN.z
                )
            },
        )
    }

    /// The oracle's village: six occupied beds and an occupied bell.
    fn village_pois() -> Vec<BlockPos> {
        let mut manager = PoiManager::new();
        for i in 0..6 {
            let bed = rel(8 + i * 3, GROUND_Y, 20);
            assert!(manager.add(bed, PoiKind::Home).is_some());
            assert!(
                manager
                    .take(|kind| kind == PoiKind::Home, |_, _| true, bed, 1, 1)
                    .is_some()
            );
        }
        let bell = rel(16, GROUND_Y, 16);
        assert!(manager.add(bell, PoiKind::Meeting).is_some());
        assert!(
            manager
                .take(|kind| kind == PoiKind::Meeting, |_, _| true, bell, 1, 1)
                .is_some()
        );
        manager
            .get_in_range(
                PoiKind::is_village,
                rel(16, GROUND_Y, 18),
                64,
                Occupancy::IsOccupied,
            )
            .into_iter()
            .map(crate::village::poi::PoiRecord::pos)
            .collect()
    }

    /// The oracle's `effects`: sorted `name=duration:amplifier`, or `-`.
    fn effects(player: &OmenPlayer) -> String {
        let mut rows = Vec::new();
        if let Some(effect) = player.bad_omen {
            rows.push(format!("bad_omen={}:{}", effect.duration, effect.amplifier));
        }
        if let Some(omen) = player.raid_omen {
            rows.push(format!("raid_omen={}:{}", omen.ticks_left, omen.level));
        }
        rows.sort();
        if rows.is_empty() {
            "-".to_owned()
        } else {
            rows.join(",")
        }
    }

    /// The oracle's `raidState` of a raid with no raiders.
    fn raid_state(raid: &RaidData) -> String {
        let status = match raid.status {
            RaidStatus::Ongoing => "ONGOING",
            RaidStatus::Victory => "VICTORY",
            RaidStatus::Loss => "LOSS",
            RaidStatus::Stopped => "STOPPED",
        };
        let heroes = if raid.heroes_of_the_village.is_empty() {
            "[]".to_owned()
        } else {
            format!("{:?}", raid.heroes_of_the_village)
        };
        format!(
            "status={status} started={} active={} omen={} groups={}/{} ticks={} cooldown={} post={} alive=0 hp=0 total=0 heroes={heroes}",
            raid.started,
            raid.active,
            raid.raid_omen_level,
            raid.groups_spawned,
            raid.group_count,
            raid.ticks_active,
            raid.cooldown_ticks,
            raid.post_raid_ticks
        )
    }

    fn difficulty_name(difficulty: i32) -> &'static str {
        match difficulty {
            0 => "PEACEFUL",
            1 => "EASY",
            3 => "HARD",
            _ => "NORMAL",
        }
    }

    // --- the fake level --------------------------------------------------------------------

    /// A level the omen rules run on: the oracle's village POIs, a raids store, and the
    /// difficulty and game rule of the case.
    #[allow(
        clippy::struct_excessive_bools,
        reason = "the level's independent switches"
    )]
    struct FakeOmenWorld {
        difficulty: i32,
        raids_enabled: bool,
        village: bool,
        can_start: bool,
        pois: Vec<BlockPos>,
        raids: RaidsStore,
        pending: Option<RaidData>,
        dirty: bool,
    }

    impl FakeOmenWorld {
        fn new(difficulty: i32, raids_enabled: bool) -> Self {
            Self {
                difficulty,
                raids_enabled,
                village: true,
                can_start: true,
                pois: village_pois(),
                raids: RaidsStore::new(),
                pending: None,
                dirty: false,
            }
        }

        fn view(data: &RaidData) -> OmenRaid {
            OmenRaid {
                id: data.id,
                omen_level: data.raid_omen_level,
                started: data.started,
                in_progress: data.status == RaidStatus::Ongoing,
                registered: true,
            }
        }
    }

    impl OmenWorld for FakeOmenWorld {
        fn difficulty(&self) -> i32 {
            self.difficulty
        }

        fn raids_enabled(&self) -> bool {
            self.raids_enabled
        }

        fn can_start_raid(&self, _pos: BlockPos) -> bool {
            self.can_start
        }

        fn is_village(&self, _pos: BlockPos) -> bool {
            self.village
        }

        fn village_pois(&self, _pos: BlockPos, _radius: i32) -> Vec<BlockPos> {
            self.pois.clone()
        }

        fn raid_at(&self, pos: BlockPos) -> Option<OmenRaid> {
            let id = self.raids.get_nearby_raid(pos, VALID_RAID_RADIUS_SQR)?;
            self.raids.get(id).map(Self::view)
        }

        fn get_or_create_raid(&mut self, center: BlockPos, difficulty: i32) -> OmenRaid {
            if let Some(raid) = self.raid_at(center) {
                return raid;
            }
            // Paper's `getUniqueId` runs only after the event: the id is known to the event
            // but the counter advances when the raid is registered.
            let id = self.raids.peek_next_id() + 1;
            let data = RaidData::create(id, center, difficulty);
            self.pending = Some(data);
            OmenRaid {
                id,
                omen_level: 0,
                started: false,
                in_progress: true,
                registered: false,
            }
        }

        fn register_raid(&mut self, raid: i32) {
            let data = self.pending.take().expect("a pending raid");
            assert_eq!(data.id, raid);
            assert_eq!(self.raids.next_id(), raid);
            self.raids.put(data);
        }

        fn absorb_raid_omen(&mut self, raid: i32, _player: i32, amplifier: Option<i32>) -> i32 {
            if let Some(data) = self.pending.as_mut().filter(|data| data.id == raid) {
                data.raid_omen_level = absorb_raid_omen(data.raid_omen_level, amplifier);
                data.raid_omen_level
            } else if let Some(data) = self.raids.get_mut(raid) {
                data.raid_omen_level = absorb_raid_omen(data.raid_omen_level, amplifier);
                data.raid_omen_level
            } else {
                panic!("no raid {raid}");
            }
        }

        fn mark_raids_dirty(&mut self) {
            self.dirty = true;
        }
    }

    // --- the digest ------------------------------------------------------------------------

    /// The M11e raid digest, embedded: header comments then `<key>[#n] <hash>`.
    const RAID_DIGEST: &str = include_str!("../entity/ai/testdata/m11e_raid.digest");

    /// The digest entries by key (the `#n` duplicate marker stripped): key to its hashes.
    fn digest_entries() -> BTreeMap<String, Vec<String>> {
        let mut entries: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for line in RAID_DIGEST.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, hash)) = line.rsplit_once(' ') else {
                continue;
            };
            let key = key.split_once('#').map_or(key, |(key, _)| key);
            entries
                .entry(key.to_owned())
                .or_default()
                .push(hash.to_owned());
        }
        entries
    }

    /// The first eight bytes of the line's SHA-256, in hex.
    fn sha16(text: &str) -> String {
        let digest = Sha256::digest(text.as_bytes());
        let mut out = String::new();
        for byte in &digest[..8] {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
        }
        out
    }

    /// Asserts that `line` is one of the digest's `key` entries.
    fn assert_digest(key: &str, line: &str) {
        let entries = digest_entries();
        let hash = sha16(line);
        let hashes = entries
            .get(key)
            .unwrap_or_else(|| panic!("no digest entry for {key}"));
        assert!(
            hashes.contains(&hash),
            "{line:?} hashed to {hash}, expected one of {hashes:?}"
        );
    }

    // --- tests -----------------------------------------------------------------------------

    #[test]
    fn m11e_ra_village_center_is_the_average_of_the_occupied_pois() {
        let pois = village_pois();
        // Six beds and the bell: one of the meeting's 32 tickets is taken, so it is occupied.
        assert_eq!(pois.len(), 7);
        assert_eq!(
            village_center(rel(16, GROUND_Y, 18), &pois),
            rel(15, GROUND_Y, 19),
            "floor of the average: (8+11+14+17+20+23+16)/7 = 15.57 and 136/7 = 19.43"
        );
        assert_eq!(village_center(rel(1, 2, 3), &[]), rel(1, 2, 3));
    }

    #[test]
    fn m11e_ra_absorb_raid_omen_adds_amplifier_plus_one_and_caps() {
        assert_eq!(absorb_raid_omen(0, Some(0)), 1);
        assert_eq!(absorb_raid_omen(1, Some(2)), 4);
        assert_eq!(absorb_raid_omen(3, Some(4)), 5, "capped at five");
        assert_eq!(absorb_raid_omen(5, Some(2)), 5);
        assert_eq!(absorb_raid_omen(2, None), 2, "no effect, no change");
    }

    #[test]
    fn m11e_ra_raid_omen_applies_only_on_its_last_tick() {
        assert!(!should_apply_tick(600));
        assert!(!should_apply_tick(2));
        assert!(should_apply_tick(1));
        assert!(!should_apply_tick(0));
        assert!(RaidOmen::new(2, 1).should_apply_tick());
        assert!(!RaidOmen::new(2, 2).should_apply_tick());
    }

    #[test]
    fn m11e_ra_bad_omen_keeps_outside_the_convertible_places() {
        // A spectator keeps it.
        let world = FakeOmenWorld::new(2, true);
        let mut player = OmenPlayer::new(1, 9, rel(16, GROUND_Y, 18));
        player.spectator = true;
        player.bad_omen = Some(OmenEffect {
            amplifier: 2,
            duration: 600,
        });
        assert!(bad_omen_tick(&mut player, &world, &mut NoOmenHooks));
        assert!(player.raid_omen.is_none());

        // Peaceful keeps it.
        let world = FakeOmenWorld::new(0, true);
        let mut player = OmenPlayer::new(1, 9, rel(16, GROUND_Y, 18));
        player.bad_omen = Some(OmenEffect {
            amplifier: 2,
            duration: 600,
        });
        assert!(bad_omen_tick(&mut player, &world, &mut NoOmenHooks));
        assert!(player.raid_omen.is_none());

        // Outside a village it keeps it.
        let world = FakeOmenWorld {
            village: false,
            ..FakeOmenWorld::new(2, true)
        };
        let mut player = OmenPlayer::new(1, 9, rel(16, GROUND_Y, 18));
        player.bad_omen = Some(OmenEffect {
            amplifier: 2,
            duration: 600,
        });
        assert!(bad_omen_tick(&mut player, &world, &mut NoOmenHooks));
        assert!(player.raid_omen.is_none());

        // A raid at the omen cap keeps it.
        let mut world = FakeOmenWorld::new(2, true);
        let mut raid = RaidData::create(2, rel(16, GROUND_Y, 18), 2);
        raid.raid_omen_level = MAX_RAID_OMEN_LEVEL;
        world.raids.put(raid);
        let mut player = OmenPlayer::new(1, 9, rel(16, GROUND_Y, 18));
        player.bad_omen = Some(OmenEffect {
            amplifier: 2,
            duration: 600,
        });
        assert!(bad_omen_tick(&mut player, &world, &mut NoOmenHooks));
        assert!(player.raid_omen.is_none());
    }

    #[test]
    fn m11e_ra_bad_omen_converts_below_the_cap() {
        let mut world = FakeOmenWorld::new(2, true);
        let mut raid = RaidData::create(2, rel(16, GROUND_Y, 18), 2);
        raid.raid_omen_level = 3;
        world.raids.put(raid);
        let mut player = OmenPlayer::new(1, 9, rel(16, GROUND_Y, 18));
        player.bad_omen = Some(OmenEffect {
            amplifier: 4,
            duration: 600,
        });
        assert!(!bad_omen_tick(&mut player, &world, &mut NoOmenHooks));
        let omen = player.raid_omen.expect("a raid omen");
        assert_eq!((omen.level, omen.ticks_left), (4, 600));
        assert_eq!(player.raid_omen_position, Some(player.position));
    }

    #[test]
    fn m11e_ra_raid_omen_starts_a_raid_and_registers_it() {
        let mut world = FakeOmenWorld::new(2, true);
        let mut player = OmenPlayer::new(7, 9, rel(16, GROUND_Y, 18));
        player.raid_omen = Some(RaidOmen::new(1, 1));
        player.raid_omen_position = Some(player.position);
        assert!(!raid_omen_tick(
            &mut player,
            &mut world,
            &NoHooks,
            &mut NoOmenHooks
        ));
        assert!(player.raid_omen_position.is_none());
        assert!(world.dirty);
        let raids = world.raids.raids();
        assert_eq!(raids.len(), 1);
        assert_eq!(raids[0].id, 2, "the fresh store's first raid is 2");
        assert_eq!(raids[0].raid_omen_level, 2, "amplifier 1 plus one");
        assert_eq!(raids[0].center, rel(15, GROUND_Y, 19));

        // A second omen joins the same raid and raises its level, capped.
        let mut player = OmenPlayer::new(7, 9, rel(16, GROUND_Y, 18));
        player.raid_omen = Some(RaidOmen::new(4, 1));
        player.raid_omen_position = Some(player.position);
        assert!(!raid_omen_tick(
            &mut player,
            &mut world,
            &NoHooks,
            &mut NoOmenHooks
        ));
        let raids = world.raids.raids();
        assert_eq!(raids.len(), 1, "the same raid is extended");
        assert_eq!(raids[0].raid_omen_level, MAX_RAID_OMEN_LEVEL);
    }

    #[test]
    fn m11e_ra_raid_omen_without_gamerule_leaves_the_effect() {
        let mut world = FakeOmenWorld::new(2, false);
        let mut player = OmenPlayer::new(7, 9, rel(16, GROUND_Y, 18));
        player.raid_omen = Some(RaidOmen::new(2, 1));
        player.raid_omen_position = Some(player.position);
        assert!(!raid_omen_tick(
            &mut player,
            &mut world,
            &NoHooks,
            &mut NoOmenHooks
        ));
        assert!(player.raid_omen.is_some(), "it stays and expires naturally");
        assert!(player.raid_omen_position.is_none());
        assert!(world.raids.raids().is_empty());
        assert!(!world.dirty);
    }

    #[test]
    fn m11e_ra_raid_omen_cancelled_by_the_hook_removes_the_effect() {
        let mut world = FakeOmenWorld::new(2, true);
        let mut player = OmenPlayer::new(7, 9, rel(16, GROUND_Y, 18));
        player.raid_omen = Some(RaidOmen::new(2, 1));
        player.raid_omen_position = Some(player.position);
        let hooks = RecordingHooks::new();
        hooks.answer(HookId::RaidTrigger, Answer::Cancel);
        assert!(!raid_omen_tick(
            &mut player,
            &mut world,
            &hooks,
            &mut NoOmenHooks
        ));
        assert!(player.raid_omen.is_none(), "Paper removes the raid omen");
        assert!(world.raids.raids().is_empty(), "the raid is not registered");
        assert!(!world.dirty, "a cancelled start marks nothing");
    }

    #[test]
    fn m11e_ra_raid_trigger_event_reports_the_raid() {
        let mut world = FakeOmenWorld::new(2, true);
        let mut player = OmenPlayer::new(7, 9, rel(16, GROUND_Y, 18));
        player.raid_omen = Some(RaidOmen::new(1, 1));
        player.raid_omen_position = Some(player.position);
        let hooks = RecordingHooks::new();
        assert!(!raid_omen_tick(
            &mut player,
            &mut world,
            &hooks,
            &mut NoOmenHooks
        ));
        let calls = hooks.calls_of(HookId::RaidTrigger);
        let [Call::RaidTrigger(scope, event)] = calls.as_slice() else {
            panic!("one raid trigger call, got {calls:?}");
        };
        assert_eq!(*scope, Scope::level("minecraft:overworld"));
        assert_eq!(event.player, player.player_ref());
        assert_eq!(event.center, rel(15, GROUND_Y, 19));
        assert_eq!(event.raid, 2);
        assert_eq!(event.omen_level, 0, "the level before absorbing");
    }

    /// The O lines of the digest: the bad omen conversion, the raid omen's tick rule and the
    /// raid start, for the oracle's four omen cases (amplifier 0, 4, 2 with the raids rule off,
    /// and 1 on peaceful).
    #[test]
    fn m11e_ra_omen_digest() {
        for (amplifier, rule, difficulty) in
            [(0, true, 2), (4, true, 2), (2, false, 2), (1, true, 0)]
        {
            let mut world = FakeOmenWorld::new(difficulty, rule);
            let mut player = OmenPlayer::new(1, 9, rel(16, GROUND_Y, 18));
            player.bad_omen = Some(OmenEffect {
                amplifier,
                duration: 600,
            });
            let keep = bad_omen_tick(&mut player, &world, &mut NoOmenHooks);
            assert_digest(
                &format!("O badOmen amp={amplifier}"),
                &format!(
                    "O badOmen amp={amplifier} rule={rule} diff={} keep={keep} effects={} omenPos={}",
                    difficulty_name(difficulty),
                    effects(&player),
                    rel_name(player.raid_omen_position)
                ),
            );
            if !keep {
                player.bad_omen = None;
            }
            let omen = player.raid_omen;
            let duration = omen.map_or(0, |omen| omen.ticks_left);
            let omen_amplifier = omen.map_or(0, |omen| omen.level);
            assert_digest(
                &format!("O raidOmen duration={duration}"),
                &format!(
                    "O raidOmen duration={duration} amp={omen_amplifier} shouldTick={} shouldTickAtExpiry={}",
                    should_apply_tick(duration),
                    should_apply_tick(1)
                ),
            );
            if omen.is_some() {
                let keep_omen = raid_omen_tick(&mut player, &mut world, &NoHooks, &mut NoOmenHooks);
                let raid = world.raid_at(player.position).map_or_else(
                    || "-".to_owned(),
                    |raid| raid_state(world.raids.get(raid.id).unwrap()),
                );
                assert_digest(
                    &format!("O raidStart keep={keep_omen}"),
                    &format!(
                        "O raidStart keep={keep_omen} raid={raid} omenPos={} effects={}",
                        rel_name(player.raid_omen_position),
                        effects(&player)
                    ),
                );
            }
        }
    }
}
