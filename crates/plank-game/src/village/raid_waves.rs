//! Raid waves (M11e RA): the raider kinds and their per-wave spawn counts, the wave spawn
//! position search, the raider factory seam and the host that fills `RaidHost`'s wave calls.
//!
//! `Raid.RaiderType` holds the five raider kinds and, for each, how many it spawns in a wave
//! before the difficulty's bonus. The arrays have eight entries: waves 0 to 6 (the hardest
//! difficulty's group count) and the bonus wave, which uses the last entry. The counts are
//! static data, kept here so RA builds the waves from one source.
//!
//! The rules RA owns, all from `Raid`:
//!
//! * `findRandomSpawnPos`: one `nextFloat` for the start angle, then per attempt two
//!   `nextInt(3)`s around a 32-block ring whose radius shrinks with the pre-raid cooldown;
//! * `spawnGroup`: per kind, the table count plus the difficulty's bonus count (the bonus
//!   draw is `nextInt(bonus + 1)` and happens in raider-kind order), the first raider able to
//!   lead carrying the ominous banner, and the ravager riders of normal and hard waves;
//! * `getEnchantOdds`: the omen level's enchantment chance;
//! * `playSound`: one `nextLong` from the raid's private random for the horn's sound seed.
//!
//! Entity construction (finalize spawn, raid buffs, attributes) is the application's, behind
//! [`RaiderFactory`]; the raid's membership and boss health stay RS/RV's ([`super::raid`]).

use plank_types::BlockPos;

use crate::loot::random::RandomSource;
use crate::village::raid::{
    RaidHost, RaidWorld, SpawnSearch, SpawnedGroup, SpawnedRaider, num_groups,
};
use crate::village::raid_raider::RaiderHooks;
use crate::village::raid_rewards::RaidRewardHooks;

/// One kind of raider `Raid.RaiderType` spawns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RaiderKind {
    /// `minecraft:vindicator`.
    Vindicator,
    /// `minecraft:evoker`.
    Evoker,
    /// `minecraft:pillager`.
    Pillager,
    /// `minecraft:witch`.
    Witch,
    /// `minecraft:ravager`.
    Ravager,
}

impl RaiderKind {
    /// Every kind, in `Raid.RaiderType.VALUES` order (the order the bonus draws happen in).
    pub const ALL: [Self; 5] = [
        Self::Vindicator,
        Self::Evoker,
        Self::Pillager,
        Self::Witch,
        Self::Ravager,
    ];

    /// The entity type name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Vindicator => "minecraft:vindicator",
            Self::Evoker => "minecraft:evoker",
            Self::Pillager => "minecraft:pillager",
            Self::Witch => "minecraft:witch",
            Self::Ravager => "minecraft:ravager",
        }
    }

    /// `RaiderType.spawnsPerWaveBeforeBonus`: the count per wave index (0 to 6, then the bonus
    /// wave).
    pub const fn spawns_per_wave(self) -> &'static [i32; 8] {
        match self {
            Self::Vindicator => &[0, 0, 2, 0, 1, 4, 2, 5],
            Self::Evoker => &[0, 0, 0, 0, 0, 1, 1, 2],
            Self::Pillager => &[0, 4, 3, 3, 4, 4, 4, 2],
            Self::Witch => &[0, 0, 0, 0, 3, 0, 0, 1],
            Self::Ravager => &[0, 0, 0, 1, 0, 1, 0, 2],
        }
    }

    /// The count at wave index `index`, clamped to the table (the source indexes the table
    /// directly; the clamp keeps a bad index total).
    pub fn count_at(self, index: i32) -> i32 {
        let table = self.spawns_per_wave();
        let index = usize::try_from(index).unwrap_or(0).min(table.len() - 1);
        table[index]
    }

    /// `Raider.canBeLeader`: every kind but the witch and the ravager.
    pub const fn can_be_leader(self) -> bool {
        !matches!(self, Self::Witch | Self::Ravager)
    }
}

/// One wave's entry: a raider kind and how many of it to spawn before the bonus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaveGroup {
    /// The kind.
    pub kind: RaiderKind,
    /// The count.
    pub count: i32,
}

/// The base groups of wave index `index` (no bonus), in [`RaiderKind::ALL`] order.
pub fn base_groups(index: i32) -> Vec<WaveGroup> {
    RaiderKind::ALL
        .iter()
        .map(|&kind| WaveGroup {
            kind,
            count: kind.count_at(index),
        })
        .collect()
}

/// `Raid.getDefaultNumSpawns`: the table count of `kind` for `wave`, or the bonus entry when
/// this is the bonus wave.
pub fn default_spawns(kind: RaiderKind, wave: i32, bonus: bool, group_count: i32) -> i32 {
    kind.count_at(if bonus { group_count } else { wave })
}

/// `Raid.getPotentialBonusSpawns`: the extra raiders of `kind` this wave, drawing exactly as
/// the source does. `difficulty` is the level difficulty id.
///
/// Easy draws `nextInt(2)` for a vindicator or pillager, normal `nextInt(2)` and hard
/// `nextInt(3)`; a witch draws `nextInt(2)` after wave 2 except wave 4; a ravager draws
/// `nextInt(2)` only on a bonus wave above easy; an evoker never draws.
pub fn potential_bonus_spawns(
    kind: RaiderKind,
    random: &mut dyn RandomSource,
    wave: i32,
    difficulty: i32,
    bonus: bool,
) -> i32 {
    let easy = difficulty == 1;
    let normal = difficulty == 2;
    let bound = match kind {
        RaiderKind::Vindicator | RaiderKind::Pillager => {
            if easy {
                // Easy draws once for the bonus and again for its size when positive.
                let bonus = random.next_int_bounded(2);
                return if bonus > 0 {
                    random.next_int_bounded(bonus + 1)
                } else {
                    0
                };
            } else if normal {
                1
            } else {
                2
            }
        }
        RaiderKind::Evoker => return 0,
        RaiderKind::Witch => {
            if easy || wave <= 2 || wave == 4 {
                return 0;
            }
            1
        }
        RaiderKind::Ravager => {
            if !easy && bonus {
                1
            } else {
                0
            }
        }
    };
    if bound > 0 {
        random.next_int_bounded(bound + 1)
    } else {
        0
    }
}

/// The raider riding a ravager of `wave`: a pillager on the normal difficulty's last wave,
/// an evoker or vindicator on the hard difficulty's; `ravagers_spawned` counts the ravagers
/// already spawned this wave.
pub fn ravager_rider(wave: i32, ravagers_spawned: i32) -> Option<RaiderKind> {
    if wave == num_groups(2) {
        Some(RaiderKind::Pillager)
    } else if wave >= num_groups(3) {
        Some(if ravagers_spawned == 0 {
            RaiderKind::Evoker
        } else {
            RaiderKind::Vindicator
        })
    } else {
        None
    }
}

/// `Raid.getEnchantOdds`: the raid-buff enchantment chance of an omen level.
pub const fn enchant_odds(omen_level: i32) -> f32 {
    match omen_level {
        2 => 0.1,
        3 => 0.25,
        4 => 0.5,
        5 => 0.75,
        _ => 0.0,
    }
}

/// `Mth.floor(float)`: the floor narrowed to an int.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Mth.floor is a float-to-int narrowing"
)]
fn mth_floor(value: f32) -> i32 {
    value.floor() as i32
}

/// `Mth.cos`: `(float) Math.cos((double) value)`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the source narrows the double cosine to a float"
)]
fn mth_cos(value: f32) -> f32 {
    f64::from(value).cos() as f32
}

/// `Mth.sin`: `(float) Math.sin((double) value)`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the source narrows the double sine to a float"
)]
fn mth_sin(value: f32) -> f32 {
    f64::from(value).sin() as f32
}

/// The block checks of the wave spawn search beyond [`RaidWorld`]'s queries: the loaded chunk
/// range, the ravager placement rule and the snow alternative.
///
/// `Raid.findRandomSpawnPos` asks `hasChunksAt` (a range, not one chunk), the ravager
/// spawn-placement type and two block states; `RaidWorld` (RS's) has none of them, so the host
/// takes this second, read-only view of the level. The application implements it over the
/// block world; tests use a fake.
pub trait SpawnChecks {
    /// `Level.hasChunksAt(minX, minZ, maxX, maxZ)`.
    fn has_chunks_at(&self, _min_x: i32, _min_z: i32, _max_x: i32, _max_z: i32) -> bool {
        true
    }

    /// `RAVAGER_SPAWN_PLACEMENT_TYPE.isSpawnPositionOk(level, pos, RAVAGER)`.
    fn ravager_spawn_ok(&self, _pos: BlockPos) -> bool {
        true
    }

    /// `level.getBlockState(pos.below()).is(SNOW) && level.getBlockState(pos).isAir()`.
    fn is_snow_below_and_air(&self, _pos: BlockPos) -> bool {
        false
    }
}

/// The neutral checks: chunks loaded, ravager placement accepted, no snow.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSpawnChecks;

impl SpawnChecks for NoSpawnChecks {}

/// `Raid.findRandomSpawnPos`: a spawn position, or `None` after `max_tries`.
///
/// The ring's radius is `0.22 * (cooldown / 20) - 0.24`; a position must be within 96 blocks
/// vertically of the raid centre, outside a village unless the cooldown is at most 7 seconds,
/// have its whole 21x21 chunk footprint loaded, be entity-ticking and pass the ravager (or
/// snow) placement.
pub fn find_random_spawn_pos(
    world: &dyn RaidWorld,
    checks: &dyn SpawnChecks,
    random: &mut dyn RandomSource,
    center: BlockPos,
    cooldown: i32,
    max_tries: i32,
) -> Option<BlockPos> {
    let seconds_remaining = cooldown / 20;
    #[allow(
        clippy::cast_precision_loss,
        reason = "the source's int seconds as a float"
    )]
    let how_far = 0.22_f32 * seconds_remaining as f32 - 0.24_f32;
    let start_angle = random.next_float() * (std::f32::consts::PI * 2.0);
    let far_floor = mth_floor(how_far);
    for attempt in 0..max_tries {
        #[allow(
            clippy::cast_precision_loss,
            reason = "the source's int attempt as a float"
        )]
        let angle = start_angle + std::f32::consts::PI * attempt as f32 / 8.0;
        let spawn_x = center.x
            + mth_floor(mth_cos(angle) * 32.0 * how_far)
            + random.next_int_bounded(3) * far_floor;
        let spawn_z = center.z
            + mth_floor(mth_sin(angle) * 32.0 * how_far)
            + random.next_int_bounded(3) * far_floor;
        let spawn_y = world.surface_height(spawn_x, spawn_z);
        if (spawn_y - center.y).abs() <= 96 {
            let pos = BlockPos::new(spawn_x, spawn_y, spawn_z);
            if (!world.is_village(pos) || seconds_remaining <= 7)
                && checks.has_chunks_at(spawn_x - 10, spawn_z - 10, spawn_x + 10, spawn_z + 10)
                && world.is_position_entity_ticking(pos)
                && (checks.ravager_spawn_ok(pos) || checks.is_snow_below_and_air(pos))
            {
                return Some(pos);
            }
        }
    }
    None
}

/// One raider a [`RaiderFactory`] created (`RaiderType.entityType.create` plus finalize and
/// raid buffs).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CreatedRaider {
    /// The entity's UUID.
    pub uuid: u128,
    /// The entity id.
    pub entity: i32,
    /// Its health after the raid buffs.
    pub health: f32,
    /// `Raider.canBeLeader` of its kind.
    pub can_be_leader: bool,
}

/// What wave spawning asks of the entity layer (M11e RA): create a raider of a kind at a
/// position, make a rider ride, and give the wave leader its ominous banner.
///
/// The application implements it over the entity store; tests use a fake. The factory owns
/// `finalizeSpawn`, `applyRaidBuffs` (the omen level's enchantment odds among them) and the
/// spawn reason (`EVENT`, Paper's `RAID`).
pub trait RaiderFactory {
    /// Creates `kind` at `pos`, `None` when the entity cannot be created (the source's null).
    fn create(&mut self, kind: RaiderKind, pos: BlockPos) -> Option<CreatedRaider>;

    /// `rider.startRiding(mount, false, false)`.
    fn start_riding(&mut self, rider: i32, mount: i32);

    /// `Raid.setLeader`: the ominous banner on the raider's head and its drop chance.
    fn give_leader_banner(&mut self, raider: i32);
}

/// The horn a wave spawn plays (`Raid.playSound`): its origin and its sound seed, drawn once
/// from the raid's private random.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RaidHorn {
    /// The raid.
    pub raid: i32,
    /// The horn's origin.
    pub pos: BlockPos,
    /// The `nextLong` sound seed.
    pub seed: i64,
}

/// The host that fills RA's part of [`RaidHost`]: the spawn search, the group composition and
/// the horn. RV's raider cleanup and health sum and the boss bar stay neutral here.
///
/// `checks` is the read-only block view the spawn search needs; it is expected to be a
/// disjoint borrow of the same level the raid tick passes as [`RaidWorld`].
pub struct RaidWaveHost<'a, F: RaiderFactory> {
    checks: &'a dyn SpawnChecks,
    factory: F,
    horn_seed: Option<i64>,
    horns: Vec<RaidHorn>,
}

impl<'a, F: RaiderFactory> RaidWaveHost<'a, F> {
    /// A host over `checks` and `factory`.
    pub fn new(checks: &'a dyn SpawnChecks, factory: F) -> Self {
        Self {
            checks,
            factory,
            horn_seed: None,
            horns: Vec::new(),
        }
    }

    /// The horns played, in order.
    pub fn horns(&self) -> &[RaidHorn] {
        &self.horns
    }

    /// The factory, once the host is done.
    pub fn factory(&self) -> &F {
        &self.factory
    }

    /// The factory, for change.
    pub fn factory_mut(&mut self) -> &mut F {
        &mut self.factory
    }

    /// Spawns every raider of `wave` and returns the group. The bonus draws happen in
    /// [`RaiderKind::ALL`] order; the first raider of a kind able to lead gets the banner; a
    /// ravager gets its rider.
    fn build_group(
        &mut self,
        difficulty: i32,
        wave: i32,
        pos: BlockPos,
        bonus: bool,
        random: &mut dyn RandomSource,
    ) -> SpawnedGroup {
        let group_count = num_groups(difficulty);
        let mut group = SpawnedGroup::default();
        let mut leader_set = false;
        for kind in RaiderKind::ALL {
            let count = default_spawns(kind, wave, bonus, group_count)
                + potential_bonus_spawns(kind, &mut *random, wave, difficulty, bonus);
            let mut ravagers_spawned = 0;
            for _ in 0..count {
                let Some(created) = self.factory.create(kind, pos) else {
                    break;
                };
                let leader = if !leader_set && created.can_be_leader {
                    self.factory.give_leader_banner(created.entity);
                    leader_set = true;
                    true
                } else {
                    false
                };
                group.raiders.push(SpawnedRaider {
                    uuid: created.uuid,
                    entity: created.entity,
                    health: created.health,
                    leader,
                });
                if kind == RaiderKind::Ravager {
                    if let Some(rider_kind) = ravager_rider(wave, ravagers_spawned)
                        && let Some(rider) = self.factory.create(rider_kind, pos)
                    {
                        self.factory.start_riding(rider.entity, created.entity);
                        group.raiders.push(SpawnedRaider {
                            uuid: rider.uuid,
                            entity: rider.entity,
                            health: rider.health,
                            leader: false,
                        });
                    }
                    ravagers_spawned += 1;
                }
            }
        }
        group
    }
}

impl<F: RaiderFactory> RaiderHooks for RaidWaveHost<'_, F> {}

impl<F: RaiderFactory> RaidRewardHooks for RaidWaveHost<'_, F> {}

impl<F: RaiderFactory> RaidHost for RaidWaveHost<'_, F> {
    #[allow(
        clippy::needless_pass_by_value,
        reason = "the trait's one-shot request"
    )]
    fn find_spawn_pos(
        &mut self,
        world: &dyn RaidWorld,
        search: SpawnSearch<'_>,
    ) -> Option<BlockPos> {
        find_random_spawn_pos(
            world,
            self.checks,
            search.random,
            search.center,
            search.cooldown,
            search.max_tries,
        )
    }

    #[allow(
        clippy::needless_pass_by_value,
        reason = "the trait's hand-over of the raid random"
    )]
    fn spawn_group(
        &mut self,
        world: &dyn RaidWorld,
        _raid: i32,
        wave: i32,
        pos: BlockPos,
        bonus: bool,
        random: &mut dyn RandomSource,
    ) -> SpawnedGroup {
        let group = self.build_group(world.difficulty(), wave, pos, bonus, &mut *random);
        // `Raid.playSound` draws the horn's seed right after a group spawned; keeping the draw
        // here preserves the raid random's stream (the trait's sound call has no random).
        self.horn_seed = Some(random.next_long());
        group
    }

    fn play_sound(&mut self, raid: i32, pos: BlockPos) {
        if let Some(seed) = self.horn_seed.take() {
            self.horns.push(RaidHorn { raid, pos, seed });
        }
    }
}

#[cfg(test)]
mod tests;
