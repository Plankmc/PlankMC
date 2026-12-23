//! The live raid tick (M11e): `Raids.tick` over a level's real entities and chunks.
//!
//! The domain tick ([`tick_raids`]) needs a [`RaidWorld`] and a [`RaidHost`] at once, and the
//! host must change the level (it spawns the wave). So the world side is a snapshot taken at
//! the start of the tick (the level's key and difficulty, the players, the raids' centres and
//! the sections that hold an occupied village point), and the host owns the level's
//! [`BlockWorld`]: it spawns the raiders through the mob spawn pipeline, finds the wave's spawn
//! position over the live level, and tells the raiders' cleanup what the entity store holds.
//!
//! What the tick would send or change outside the level comes back as [`RaidOutput`]s, in
//! order, for the application: the boss bar's packets (each with the players that see the bar),
//! the horn, and the hero effect of a won raid.
//!
//! The saved data is taken out of the level for the tick ([`RaidLevel::take_raids`]) and put
//! back after; the transient runtimes are [`WorldContext::raids`](crate::world::WorldContext).

use std::collections::BTreeMap;

use plank_items::components::equippable::EquipmentSlot;
use plank_types::{BlockPos, ChunkPos, SectionPos, Vec3};

use super::raid::{
    BossBarName, BossBarPacket, RaidHost, RaidPlayer, RaidRuntime, RaidTick, RaidWorld, RaiderLoss,
    SpawnSearch, SpawnedGroup, dist_sqr, tick_raids,
};
use super::raid_raider::{
    NoRaiders, RaidMembership, RaidRaiders, RaiderFacts, RaiderHooks, RaiderLookup, join_raid,
    raid_of,
};
use super::raid_rewards::{HeroAward, RaidRewardHooks};
use super::raid_store::RaidLevel;
use super::raid_waves::{
    CreatedRaider, NoSpawnChecks, RaidWaveHost, RaiderFactory, RaiderKind, SpawnChecks,
    find_random_spawn_pos,
};
use crate::entity::EntityKind;
use crate::entity::mob::{kinds, spawn};
use crate::entity::types::type_id;
use crate::hooks::{PlayerRef, SpawnReason};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::difficulty::DifficultyInstance;
use crate::world::events::WorldEvent;

/// The raid book that lives in the level's context: the per-raid raider state the cleanup
/// keeps (the ticks each raider spends outside a raid).
pub type RaidBook = RaidRaiders<NoRaiders>;

/// What one raid tick asks the application to do, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum RaidOutput {
    /// The ADD packet of a raid bar for one player.
    BarAdd {
        /// The player's UUID.
        player: u128,
        /// The bar's UUID.
        bar: u128,
        /// The bar's name.
        name: BossBarName,
        /// The bar's progress.
        progress: f32,
    },
    /// The REMOVE packet of a raid bar for one player.
    BarRemove {
        /// The player's UUID.
        player: u128,
        /// The bar's UUID.
        bar: u128,
    },
    /// The `UPDATE_NAME` packet, for every player tracking the bar.
    BarName {
        /// The bar's UUID.
        bar: u128,
        /// The players tracking it.
        players: Vec<u128>,
        /// The new name.
        name: BossBarName,
    },
    /// The `UPDATE_PROGRESS` packet, for every player tracking the bar.
    BarProgress {
        /// The bar's UUID.
        bar: u128,
        /// The players tracking it.
        players: Vec<u128>,
        /// The new progress.
        progress: f32,
    },
    /// The raid horn of a spawned wave.
    Horn {
        /// The raid.
        raid: i32,
        /// The horn's origin (a wave's spawn position).
        pos: BlockPos,
        /// The `nextLong` sound seed.
        seed: i64,
        /// The players tracking the raid's bar.
        players: Vec<u128>,
    },
    /// A hero of the village: the application adds the effect to the player.
    Hero {
        /// The hero.
        player: PlayerRef,
        /// The raid's omen level (the effect's amplifier is this minus one).
        omen_level: i32,
    },
}

/// The raids of a level, as one tick sees the level (`ServerLevel`'s queries).
#[derive(Debug, Clone)]
struct Snapshot {
    level: &'static str,
    difficulty: i32,
    players: Vec<RaidPlayer>,
    /// The living, non-spectator players (hero candidates).
    heroes: Vec<PlayerRef>,
    /// Each raid: id, centre, active.
    raids: Vec<(i32, BlockPos, bool)>,
    /// The sections that hold an occupied village point.
    village_sections: Vec<SectionPos>,
    /// Whether the chunk of a raid's centre is loaded, by centre.
    loaded: Vec<(BlockPos, bool)>,
    /// Whether the chunk of a raid's cached wave spawn position is entity ticking, by position.
    ticking: Vec<(BlockPos, bool)>,
}

impl Snapshot {
    /// `ServerLevel.isVillage`: a section with an occupied village point within one section.
    fn near_village(&self, pos: BlockPos) -> bool {
        let (sx, sy, sz) = (pos.x >> 4, pos.y >> 4, pos.z >> 4);
        self.village_sections.iter().any(|section| {
            (section.x - sx).abs() <= 1
                && (section.y - sy).abs() <= 1
                && (section.z - sz).abs() <= 1
        })
    }
}

impl RaidWorld for Snapshot {
    fn level_key(&self) -> &'static str {
        self.level
    }

    fn has_chunk_at(&self, pos: BlockPos) -> bool {
        self.loaded
            .iter()
            .find(|(at, _)| *at == pos)
            .is_none_or(|(_, loaded)| *loaded)
    }

    fn difficulty(&self) -> i32 {
        self.difficulty
    }

    fn is_village(&self, pos: BlockPos) -> bool {
        self.near_village(pos)
    }

    fn is_position_entity_ticking(&self, pos: BlockPos) -> bool {
        self.ticking
            .iter()
            .find(|(at, _)| *at == pos)
            .is_none_or(|(_, ticking)| *ticking)
    }

    fn players(&self) -> Vec<RaidPlayer> {
        self.players.clone()
    }

    fn nearest_active_raid(&self, pos: BlockPos, max_dist_sqr: i32) -> Option<i32> {
        let mut closest = None;
        let mut closest_distance = f64::from(max_dist_sqr);
        for (id, center, active) in &self.raids {
            if !active {
                continue;
            }
            let distance = dist_sqr(*center, pos);
            if distance < closest_distance {
                closest = Some(*id);
                closest_distance = distance;
            }
        }
        closest
    }

    fn living_hero(&self, uuid: u128) -> Option<PlayerRef> {
        self.heroes.iter().copied().find(|hero| hero.uuid == uuid)
    }
}

/// The live level as the wave spawn search reads it: the snapshot's village and difficulty, the
/// level's loaded chunks, heights and ticking chunks.
struct LiveView<'a> {
    snapshot: &'a Snapshot,
    world: &'a dyn BlockWorld,
}

impl RaidWorld for LiveView<'_> {
    fn level_key(&self) -> &'static str {
        self.snapshot.level
    }

    fn has_chunk_at(&self, pos: BlockPos) -> bool {
        self.world.is_loaded(pos)
    }

    fn difficulty(&self) -> i32 {
        self.snapshot.difficulty
    }

    fn is_village(&self, pos: BlockPos) -> bool {
        self.snapshot.near_village(pos)
    }

    fn is_position_entity_ticking(&self, pos: BlockPos) -> bool {
        self.world
            .is_entity_ticking(ChunkPos::new(pos.x >> 4, pos.z >> 4))
    }

    fn surface_height(&self, x: i32, z: i32) -> i32 {
        super::siege::height(self.world, x, z)
    }
}

/// The spawn checks of the wave search over the live level.
struct LiveChecks<'a> {
    world: &'a dyn BlockWorld,
}

impl SpawnChecks for LiveChecks<'_> {
    fn has_chunks_at(&self, min_x: i32, min_z: i32, max_x: i32, max_z: i32) -> bool {
        for chunk_x in (min_x >> 4)..=(max_x >> 4) {
            for chunk_z in (min_z >> 4)..=(max_z >> 4) {
                if !self
                    .world
                    .is_loaded(BlockPos::new(chunk_x << 4, 0, chunk_z << 4))
                {
                    return false;
                }
            }
        }
        true
    }

    fn ravager_spawn_ok(&self, pos: BlockPos) -> bool {
        type_id("minecraft:ravager")
            .is_some_and(|ravager| kinds::zombie::spawn_position_ok(self.world, ravager, pos))
    }

    fn is_snow_below_and_air(&self, pos: BlockPos) -> bool {
        let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
        plank_data::blocks::block_of_state(self.world.state(below))
            .is_some_and(|block| block.name == "minecraft:snow")
            && crate::blocks::families::state::is_air(self.world.state(pos))
    }
}

/// The raiders' facts, read from the entity store.
struct StoreLookup<'a> {
    world: &'a dyn BlockWorld,
    snapshot: &'a Snapshot,
    center: BlockPos,
}

impl RaiderLookup for StoreLookup<'_> {
    fn level_key(&self) -> &'static str {
        self.snapshot.level
    }

    fn raider(&self, uuid: u128) -> Option<RaiderFacts> {
        let store = &self.world.context_ref().entities;
        let found = store
            .id_of_uuid(uuid)
            .and_then(|id| store.get(id))
            .filter(|entity| entity.base.removal.is_none());
        let Some(entity) = found else {
            // The entity is gone (unloaded, removed): the cleanup drops it, with the health
            // it left with.
            return Some(RaiderFacts {
                entity: -1,
                health: store
                    .departed_raider(uuid)
                    .map_or(0.0, |departed| departed.health),
                removed: true,
                dimension: self.snapshot.level,
                distance_to_center_sqr: 0.0,
                tick_count: 0,
                entity_in_level: false,
                no_action_time: 0,
                in_village: false,
            });
        };
        let (health, no_action_time) = match &entity.kind {
            EntityKind::Mob(mob) => (mob.living.health, mob.mob.body.no_action_time),
            _ => (0.0, 0),
        };
        let block = entity.base.block_pos();
        Some(RaiderFacts {
            entity: entity.base.id,
            health,
            removed: false,
            dimension: self.snapshot.level,
            distance_to_center_sqr: dist_sqr(self.center, block),
            tick_count: entity.base.tick_count,
            entity_in_level: true,
            no_action_time,
            in_village: self.snapshot.near_village(block),
        })
    }
}

/// The raider factory over the level: creates, finalizes and adds each raider of a wave.
struct WorldFactory<'a> {
    world: &'a mut dyn BlockWorld,
    wave: i32,
    omen_level: i32,
}

impl RaiderFactory for WorldFactory<'_> {
    fn create(&mut self, kind: RaiderKind, pos: BlockPos, leader: bool) -> Option<CreatedRaider> {
        let raider_type = type_id(kind.name())?;
        // `type.create(level, EVENT)`: the constructor draws at the origin.
        let mut entity = spawn::create(self.world, raider_type, Vec3::ZERO);
        // `joinRaid`: `setPos(x + 0.5, y + 1, z + 0.5)`, then `finalizeSpawn` at the local
        // difficulty of the spawn position.
        let at = Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 1.0,
            f64::from(pos.z) + 0.5,
        );
        entity.base.pos = at;
        entity.base.old_pos = at;
        // `Raid.setLeader` runs before `joinRaid` in `spawnGroup`: the patrol-leader flag,
        // the ominous banner on the head and its drop chance.
        if leader && let EntityKind::Mob(mob) = &mut entity.kind {
            if let Some(data) = mob.species.raider_mut() {
                data.patrol_leader = true;
                data.patrolling = true;
            }
            mob.mob
                .equipment
                .set(EquipmentSlot::Head, kinds::illager::ominous_banner());
            mob.mob.drop_chances.set(EquipmentSlot::Head, 2.0);
        }
        let difficulty = DifficultyInstance::at(self.world.as_dyn(), pos);
        spawn::finalize_with(
            self.world,
            &mut entity,
            SpawnReason::Raid,
            &mut spawn::SpawnGroupData::default(),
            difficulty,
        );
        // `applyRaidBuffs`: the enchant roll draws from the mob's own random, and the
        // provider enchants (or replaces) the weapon.
        let buff = super::raid_raider::apply_raid_buffs(
            kind,
            self.wave,
            self.omen_level,
            &mut self.world.context().entity_random,
        );
        if let EntityKind::Mob(mob) = &mut entity.kind {
            super::raid_raider::apply_raid_buff_to_mob(
                mob,
                kind,
                buff,
                &mut self.world.context().entity_random,
            );
        }
        entity.base.on_ground = true;
        let health = if let EntityKind::Mob(mob) = &mut entity.kind {
            if let Some(raider) = mob.species.raider_mut() {
                raider.can_join_raid = true;
                raider.wave = self.wave;
            }
            mob.living.health
        } else {
            0.0
        };
        let uuid = entity.base.uuid;
        let id = spawn::add_mob(self.world, entity, SpawnReason::Raid)?;
        Some(CreatedRaider {
            uuid,
            entity: id,
            health,
            can_be_leader: kind.can_be_leader(),
        })
    }

    fn start_riding(&mut self, rider: i32, mount: i32) {
        if let Some(vehicle) = self
            .world
            .context_ref()
            .entities
            .get(mount)
            .map(|e| e.base.pos)
            && let Some(entity) = self.world.context().entities.get_mut(rider)
        {
            entity.base.pos = vehicle;
            entity.base.old_pos = vehicle;
        }
        let _ = crate::entity::mount::mount(self.world, rider, mount);
    }
}

/// The host of one level's raid tick: it owns the level, the raider book and the outputs.
struct LiveHost<'a> {
    world: &'a mut dyn BlockWorld,
    snapshot: Snapshot,
    book: &'a mut RaidBook,
    /// Each raid's bar: its UUID and the players tracking it, kept current from the packets.
    bars: BTreeMap<i32, (u128, Vec<u128>)>,
    omen_levels: BTreeMap<i32, i32>,
    out: Vec<RaidOutput>,
}

impl LiveHost<'_> {
    fn viewers(&self, raid: i32) -> Vec<u128> {
        self.bars
            .get(&raid)
            .map_or_default(|(_, players)| players.clone())
    }
}

impl RaiderHooks for LiveHost<'_> {
    fn joined(&mut self, raid: i32, raider: i32) {
        self.book.joined(raid, raider);
        // `Raider.setCurrentRaid`: the RaidId saved with the raider.
        if let Some(entity) = self.world.context().entities.get_mut(raider)
            && let EntityKind::Mob(mob) = &mut entity.kind
            && let Some(data) = mob.species.raider_mut()
        {
            data.raid = Some(raid);
        }
    }

    fn left(&mut self, raid: i32, raider: i32) {
        self.book.left(raid, raider);
        if let Some(entity) = self.world.context().entities.get_mut(raider)
            && let EntityKind::Mob(mob) = &mut entity.kind
            && let Some(data) = mob.species.raider_mut()
        {
            data.raid = None;
        }
    }
}

impl RaidRewardHooks for LiveHost<'_> {
    fn rewarded(&mut self, _raid: i32, award: HeroAward) {
        self.out.push(RaidOutput::Hero {
            player: award.player,
            omen_level: award.omen_level,
        });
    }
}

impl RaidHost for LiveHost<'_> {
    fn boss_bar(&mut self, raid: i32, packet: BossBarPacket) {
        match packet {
            BossBarPacket::Add {
                player,
                id,
                name,
                progress,
            } => {
                let entry = self.bars.entry(raid).or_insert_with(|| (id, Vec::new()));
                if !entry.1.contains(&player) {
                    entry.1.push(player);
                }
                self.out.push(RaidOutput::BarAdd {
                    player,
                    bar: id,
                    name,
                    progress,
                });
            }
            BossBarPacket::Remove { player, id } => {
                if let Some(entry) = self.bars.get_mut(&raid) {
                    entry.1.retain(|tracked| *tracked != player);
                }
                self.out.push(RaidOutput::BarRemove { player, bar: id });
            }
            BossBarPacket::Name(name) => {
                if let Some((bar, players)) = self.bars.get(&raid) {
                    self.out.push(RaidOutput::BarName {
                        bar: *bar,
                        players: players.clone(),
                        name,
                    });
                }
            }
            BossBarPacket::Progress(progress) => {
                if let Some((bar, players)) = self.bars.get(&raid) {
                    self.out.push(RaidOutput::BarProgress {
                        bar: *bar,
                        players: players.clone(),
                        progress,
                    });
                }
            }
        }
    }

    fn find_spawn_pos(
        &mut self,
        _world: &dyn RaidWorld,
        search: SpawnSearch<'_>,
    ) -> Option<BlockPos> {
        let view = LiveView {
            snapshot: &self.snapshot,
            world: &*self.world,
        };
        let checks = LiveChecks {
            world: &*self.world,
        };
        find_random_spawn_pos(
            &view,
            &checks,
            search.random,
            search.center,
            search.cooldown,
            search.max_tries,
        )
    }

    fn spawn_group(
        &mut self,
        world: &dyn RaidWorld,
        raid: i32,
        group_count: i32,
        wave: i32,
        pos: BlockPos,
        bonus: bool,
        random: &mut dyn RandomSource,
    ) -> SpawnedGroup {
        let omen_level = self.omen_levels.get(&raid).copied().unwrap_or(0);
        let factory = WorldFactory {
            world: &mut *self.world,
            wave,
            omen_level,
        };
        let mut host = RaidWaveHost::new(&NoSpawnChecks, factory);
        host.spawn_group(world, raid, group_count, wave, pos, bonus, random)
    }

    fn play_sound(&mut self, raid: i32, pos: BlockPos, random: &mut dyn RandomSource) {
        let seed = random.next_long();
        let players = self.viewers(raid);
        self.out.push(RaidOutput::Horn {
            raid,
            pos,
            seed,
            players,
        });
    }

    fn update_raiders(
        &mut self,
        raid: i32,
        center: BlockPos,
        membership: &RaidMembership,
    ) -> Vec<RaiderLoss> {
        let lookup = StoreLookup {
            world: &*self.world,
            snapshot: &self.snapshot,
            center,
        };
        let mut losses = self.book.cleanup_with(&lookup, raid, membership);
        let store = &mut self.world.context().entities;
        for loss in &mut losses {
            let departed = store.forget_departed_raider(loss.uuid);
            let present = store.id_of_uuid(loss.uuid).and_then(|id| store.get(id));
            loss.patrol_leader = match present.map(|entity| &entity.kind) {
                Some(EntityKind::Mob(mob)) => mob
                    .species
                    .raider()
                    .is_some_and(|raider| raider.patrol_leader),
                _ => departed.is_some_and(|departed| departed.patrol_leader),
            };
        }
        losses
    }

    fn living_health(&mut self, _raid: i32, membership: &RaidMembership) -> f32 {
        living_health(self.world.as_dyn(), membership, None)
    }
}

/// `Raid.getHealthOfLivingRaiders`: every member's health. A member that left the level and
/// was not yet cleaned up counts with the health it left with, as the source's object does.
/// `hurting` gives the health of the entity whose living state is out for a hurt.
fn living_health(
    world: &dyn BlockWorld,
    membership: &RaidMembership,
    hurting: Option<(i32, f32)>,
) -> f32 {
    let store = &world.context_ref().entities;
    membership
        .raiders()
        .map(
            |uuid| match store.id_of_uuid(uuid).and_then(|id| store.get(id)) {
                Some(entity) => match (&entity.kind, hurting) {
                    (_, Some((id, health))) if id == entity.base.id => health,
                    (EntityKind::Mob(mob), _) => mob.living.health,
                    _ => 0.0,
                },
                None => store
                    .departed_raider(uuid)
                    .map_or(0.0, |departed| departed.health),
            },
        )
        .sum()
}

/// `Raid.updateBossbar` outside the raid tick: the new progress goes to the players that see
/// the bar ([`WorldEvent::RaidBarProgress`]). Nothing for a raid without a record.
pub fn update_bossbar(world: &mut dyn BlockWorld, raid: i32) {
    update_bossbar_during(world, raid, None);
}

/// [`update_bossbar`] while the living state of one member is out of its record.
fn update_bossbar_during(world: &mut dyn BlockWorld, raid: i32, hurting: Option<(i32, f32)>) {
    let Some(total) = world
        .raid_level()
        .and_then(|level| level.raids()?.get(raid).map(|data| data.total_health))
    else {
        return;
    };
    let health = world
        .context_ref()
        .raids
        .get(raid)
        .map(|runtime| living_health(world.as_dyn(), runtime.membership(), hurting));
    let Some(health) = health else {
        return;
    };
    let context = world.context();
    let Some(runtime) = context.raids.get_mut(raid) else {
        return;
    };
    let bar = runtime.boss_bar().id();
    let players = runtime.boss_bar().players().to_vec();
    for packet in runtime.update_bar(health, total) {
        if let BossBarPacket::Progress(progress) = packet {
            context.events.push(WorldEvent::RaidBarProgress {
                bar,
                players: players.clone(),
                progress,
            });
        }
    }
}

/// `Raid.joinRaid(level, wave, raider, null, true)` for the stored raider `id`: a member of
/// `wave` whose health counts in the raid's total, the bar updated, the saved data dirty, the
/// raid and wave on the raider (saved as `RaidId` and `Wave`), allowed to join, and its ticks
/// outside a raid started over. A join neither elects a leader nor hands out a banner.
/// Returns whether the raid and the raider exist.
pub fn raider_joins(world: &mut dyn BlockWorld, raid: i32, wave: i32, id: i32) -> bool {
    let Some((uuid, health)) =
        world
            .context_ref()
            .entities
            .get(id)
            .and_then(|entity| match &entity.kind {
                EntityKind::Mob(mob) if mob.species.raider().is_some() => {
                    Some((entity.base.uuid, mob.living.health))
                }
                _ => None,
            })
    else {
        return false;
    };
    if raid_of(world, raid).is_none() {
        return false;
    }
    let _ = join_raid(world, raid, wave, uuid, false);
    if let Some(data) = world
        .raid_level()
        .and_then(|level| level.raids_mut()?.get_mut(raid))
    {
        data.total_health += health;
    }
    update_bossbar(world, raid);
    world.context().raid_book.rejoined(raid, uuid, id);
    if let Some(entity) = world.context().entities.get_mut(id)
        && let EntityKind::Mob(mob) = &mut entity.kind
        && let Some(data) = mob.species.raider_mut()
    {
        data.raid = Some(raid);
        data.wave = wave;
        data.can_join_raid = true;
    }
    true
}

/// `Raider.hurtServer`: before the hurt, a raider of an active raid updates the raid's bar.
/// `health` is its health before the hit (its living state is out of the record).
pub fn raider_hurt(world: &mut dyn BlockWorld, id: i32, health: f32) {
    let Some(uuid) = world
        .context_ref()
        .entities
        .get(id)
        .and_then(|entity| match &entity.kind {
            EntityKind::Mob(mob) if mob.species.raider().is_some() => Some(entity.base.uuid),
            _ => None,
        })
    else {
        return;
    };
    let Some((raid, _wave)) = world.context_ref().raids.raider_raid(uuid) else {
        return;
    };
    if raid_of(world, raid).is_some_and(|raid| raid.active) {
        update_bossbar_during(world, raid, Some((id, health)));
    }
}

/// One tick of the level's raids (`Raids.tick`): the domain tick over the live level. Returns
/// what the application must do for it (the `raids` game rule is the level's rules'). Does
/// nothing for a level without a raids store.
#[allow(
    clippy::too_many_lines,
    reason = "one linear tick: the snapshot, the domain tick, the store put back"
)]
pub fn tick_level_raids(world: &mut dyn BlockWorld) -> Vec<RaidOutput> {
    let Some(mut store) = world.raid_level().and_then(RaidLevel::take_raids) else {
        return Vec::new();
    };
    let raids_enabled = world.context_ref().rules.raids;
    let mut runtimes = std::mem::take(&mut world.context().raids);
    let mut book = std::mem::take(&mut world.context().raid_book);
    let ids: Vec<i32> = store.raids().iter().map(|raid| raid.id).collect();
    for id in &ids {
        let _ = runtimes.entry(*id, || i64::from(*id));
    }
    runtimes.retain_raids(&store);

    // The snapshot of the level.
    let environment = world.context_ref().environment;
    let players: Vec<RaidPlayer> = world
        .players()
        .iter()
        .map(|facts| RaidPlayer {
            player: PlayerRef {
                entity_id: facts.entity_id,
                uuid: facts.uuid,
            },
            #[allow(
                clippy::cast_possible_truncation,
                reason = "Mth.floor of the coordinate"
            )]
            pos: BlockPos::new(
                facts.feet.x.floor() as i32,
                facts.feet.y.floor() as i32,
                facts.feet.z.floor() as i32,
            ),
            alive: facts.alive,
        })
        .collect();
    let heroes: Vec<PlayerRef> = world
        .players()
        .iter()
        .filter(|facts| facts.alive && !facts.spectator)
        .map(|facts| PlayerRef {
            entity_id: facts.entity_id,
            uuid: facts.uuid,
        })
        .collect();
    let village_sections: Vec<SectionPos> = world.poi_manager().map_or_default(|manager| {
        manager
            .sections()
            .filter(|(_, section)| section.is_village_center())
            .map(|(pos, _)| *pos)
            .collect()
    });
    let raids: Vec<(i32, BlockPos, bool)> = store
        .raids()
        .iter()
        .map(|raid| (raid.id, raid.center, raid.active))
        .collect();
    let loaded = raids
        .iter()
        .map(|(_, center, _)| (*center, world.is_loaded(*center)))
        .collect();
    let ticking = ids
        .iter()
        .filter_map(|id| runtimes.get(*id).and_then(RaidRuntime::wave_spawn_pos))
        .map(|pos| {
            (
                pos,
                world.is_entity_ticking(ChunkPos::new(pos.x >> 4, pos.z >> 4)),
            )
        })
        .collect();
    let snapshot = Snapshot {
        level: environment.dimension,
        difficulty: environment.difficulty,
        players,
        heroes,
        raids,
        village_sections,
        loaded,
        ticking,
    };

    let bars = ids
        .iter()
        .filter_map(|id| {
            runtimes.get(*id).map(|runtime| {
                let bar = runtime.boss_bar();
                (*id, (bar.id(), bar.players().to_vec()))
            })
        })
        .collect();
    let omen_levels = store
        .raids()
        .iter()
        .map(|raid| (raid.id, raid.raid_omen_level))
        .collect();
    let hooks = world.context_ref().hooks.clone();

    let mut view = snapshot.clone();
    let (dirty, out) = {
        let mut host = LiveHost {
            world: &mut *world,
            snapshot,
            book: &mut book,
            bars,
            omen_levels,
            out: Vec::new(),
        };
        let mut tick = RaidTick {
            world: &mut view,
            host: &mut host,
            hooks: &*hooks,
            raids_enabled,
            dirty: false,
        };
        let dirty = tick_raids(&mut store, &mut runtimes, &mut tick);
        (dirty, host.out)
    };
    // The raids that stopped leave the book too.
    for id in &ids {
        if store.get(*id).is_none() {
            let _ = book.remove_raid(*id);
        }
    }
    world.context().raids = runtimes;
    world.context().raid_book = book;
    if let Some(level) = world.raid_level() {
        level.restore_raids(store);
        if dirty {
            level.mark_raids_dirty();
        }
    }
    out
}

/// `Raid.removeFromRaid` for a raider that died: the raider leaves its raid's membership (a
/// dead wave leader is dropped) and forgets the raid, the bar is updated, a player that killed
/// it becomes a hero, and the saved data is dirty. `killer` is the killing player's UUID. Returns whether the raider was in a raid.
pub fn raider_died(world: &mut dyn BlockWorld, uuid: u128, killer: Option<u128>) -> bool {
    let Some((raid, _wave)) = world.context_ref().raids.raider_raid(uuid) else {
        return false;
    };
    // `Raider.die`: a patrol leader takes its wave's leader with it, whoever is listed.
    let leads = {
        let store = &world.context_ref().entities;
        store
            .id_of_uuid(uuid)
            .and_then(|id| store.get(id))
            .and_then(|entity| match &entity.kind {
                EntityKind::Mob(mob) => mob.species.raider(),
                _ => None,
            })
            .filter(|raider| raider.patrol_leader)
            .map(|raider| raider.wave)
    };
    if let Some(runtime) = world.context().raids.get_mut(raid) {
        if let Some(wave) = leads {
            let _ = runtime.membership_mut().remove_leader(wave);
        }
        let _ = runtime.membership_mut().leave(uuid);
    }
    if let Some(level) = world.raid_level() {
        if let Some(killer) = killer
            && let Some(data) = level.raids_mut().and_then(|store| store.get_mut(raid))
        {
            data.add_hero(killer);
        }
        level.mark_raids_dirty();
    }
    let store = &mut world.context().entities;
    if let Some(entity) = store.id_of_uuid(uuid).and_then(|id| store.get_mut(id))
        && let EntityKind::Mob(mob) = &mut entity.kind
        && let Some(data) = mob.species.raider_mut()
    {
        data.raid = None;
    }
    update_bossbar(world, raid);
    true
}

#[cfg(test)]
mod tests;
