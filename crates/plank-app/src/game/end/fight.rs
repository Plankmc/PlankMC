//! The end's dragon fight manager (M11c2 DF): vanilla's `EnderDragonFight` and
//! `DragonRespawnStage`.
//!
//! The fight is one per end dimension, held by the end level ([`EndFight`], owned by
//! [`super`]): its saved state is `ender_dragon_fight` ([`EndFightState`], read and
//! written live through storage) and the rest is the running session (the player scan, the
//! dragon and crystal counters, the boss bar, the crystals of the respawn ritual).
//!
//! * **Start.** The first player in the end keeps the arena loaded; once it is, the M12 scan
//!   runs ([`super::scan_state`]), now with the dragon list: a dragon already in the world is
//!   adopted (or discarded when there is no exit portal), and a world whose dragon is gone is
//!   marked killed unless it never was (then it is spawned again).
//! * **Dragon.** While none was killed, a missing dragon is made at `(0, 128, 0)` after 1200
//!   ticks without seeing one (`findOrCreateDragon`), the crystals are counted every 100
//!   ticks, and the boss bar follows the dragon's health.
//! * **Death.** The dragon's death tick (and `/kill`) posts
//!   [`plank_game::world::EndFightEvent::DragonKilled`]; the fight takes it in the same tick,
//!   players near or not (the dragon calls the official fight directly): it activates the exit
//!   portal, spawns the egg on the first kill and the next gateway, and saves the flags. The
//!   chunks those blocks go into are loaded first.
//! * **Respawn.** Four end crystals around the exit portal (placed by the end crystal item)
//!   start the five-stage ritual, which re-summons the dragon and regenerates the spikes.
//!
//! The boss bar is [`plank_game::entity::mob::kinds::ender_dragon::boss`]'s (pink, progress,
//! boss music and fog) and its viewers the players of the end within 192 blocks of
//! `(0, 128, 0)`, refreshed every 20 ticks.

use std::sync::atomic::{AtomicBool, Ordering};

use plank_data::blocks::default_state;
use plank_game::entity::boss_bar::ServerBossEvent;
use plank_game::entity::mob::kinds::ender_dragon::boss;
use plank_game::entity::mob::kinds::ender_dragon::phases::{DragonFightLink, DragonPhase};
use plank_game::entity::mob::kinds::ender_dragon::{self, record};
use plank_game::entity::mob::spawn::{self as mob_spawn};
use plank_game::entity::mob::species::Species;
use plank_game::entity::static_entity::end_crystal;
use plank_game::entity::{EntityKind, EntityRef, RemovalReason};
use plank_game::hooks::SpawnReason;
use plank_game::loot::random::RandomSource;
use plank_game::world::explosion::{self, ExplosionDamage, ExplosionParams, ExplosionVisuals};
use plank_game::world::features::FeatureRandom;
use plank_game::world::{BlockWorld, EndFightEvent};
use plank_ports::{DragonRespawnStage, EndFightState, LevelId};
use plank_types::{BlockPos, Vec3};
use plank_world::HeightmapKind;
use tracing::warn;
use uuid::Uuid;

use super::{
    GATEWAY_DISTANCE, GATEWAY_Y, arena_loaded, find_exit_portal, height_at_origin, scan_state,
    spawn_exit_portal,
};
use crate::game::ServerState;
use crate::game::boss::BossTracker;
use crate::game::player::Player;

/// The id of the dragon's boss bar: one fight per server, so a fixed insecure-style UUID.
const BOSS_EVENT_ID: u128 = 0x6e64_7261_676f_6e66_6967_6874_0000_0001;
/// `TIME_BETWEEN_CRYSTAL_SCANS`.
const TIME_BETWEEN_CRYSTAL_SCANS: i32 = 100;
/// `MAX_TICKS_BEFORE_DRAGON_RESPAWN`.
const MAX_TICKS_BEFORE_DRAGON_RESPAWN: i32 = 1200;
/// `TIME_BETWEEN_PLAYER_SCANS`.
const TIME_BETWEEN_PLAYER_SCANS: u32 = 20;
/// The interval of the pillar ritual (`DragonRespawnStage.SUMMONING_PILLARS`).
const PILLAR_INTERVAL: i32 = 40;
/// The configured feature that regenerates one spike with its crystal.
const END_SPIKE: &str = "minecraft:end_spike";
/// The configured feature of a delayed gateway (its frame, no exit).
const END_GATEWAY_DELAYED: &str = "minecraft:end_gateway_delayed";
/// The block entity event of the gateway's beam (`spawnNewGateway`'s level event 3000).
const GATEWAY_SPAWN_EVENT: i32 = 3000;
/// The level event of the ritual's beams (3001).
const RESPAWN_BEAM_EVENT: i32 = 3001;

/// The dragon fight of the end level while the server runs (see the module documentation).
pub(crate) struct EndFight {
    /// The saved part.
    state: EndFightState,
    /// The world seed, for the spike layout.
    seed: i64,
    /// Ticks since the players were counted (vanilla starts at 21, so the first tick counts).
    ticks_since_player_scan: u32,
    /// Ticks since the fight last saw its dragon.
    ticks_since_dragon_seen: i32,
    /// Ticks since the crystals were counted.
    ticks_since_crystal_scan: i32,
    /// `aliveCrystals`.
    alive_crystals: i32,
    /// Whether a player took part at the last count.
    players_near: bool,
    /// `dragonEvent`.
    boss: ServerBossEvent,
    /// Whether the state changed since it was last handed to storage.
    dirty: AtomicBool,
}

impl EndFight {
    /// The fight of an end whose stored state is `stored` (`None`: no file, vanilla's
    /// defaults), seeded with the world `seed` (`EnderDragonFight.init`): an empty gateway
    /// list is filled with the shuffled numbers 0 to 19.
    pub(crate) fn new(seed: i64, stored: Option<&EndFightState>) -> Self {
        let mut state = stored.cloned().unwrap_or_default();
        let fill = state.gateways.is_empty();
        if fill {
            state.gateways = super::shuffled_gateways(seed);
        }
        Self {
            state,
            seed,
            ticks_since_player_scan: TIME_BETWEEN_PLAYER_SCANS + 1,
            ticks_since_dragon_seen: 0,
            ticks_since_crystal_scan: 0,
            alive_crystals: 0,
            players_near: false,
            boss: boss::boss_bar(BOSS_EVENT_ID),
            dirty: AtomicBool::new(fill),
        }
    }

    /// The state to save when it changed since the last call (`SavedData.isDirty`).
    pub(crate) fn take_changes(&self) -> Option<EndFightState> {
        self.dirty
            .swap(false, Ordering::Relaxed)
            .then(|| self.state.clone())
    }

    /// The current state.
    #[cfg(test)]
    pub(crate) fn state(&self) -> &EndFightState {
        &self.state
    }

    /// Makes the player scan due at the next tick.
    #[cfg(test)]
    pub(crate) fn expire_player_scan(&mut self) {
        self.ticks_since_player_scan = TIME_BETWEEN_PLAYER_SCANS;
    }

    /// The boss bar (tests read its viewers and progress).
    #[cfg(test)]
    pub(crate) fn boss(&self) -> &ServerBossEvent {
        &self.boss
    }

    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Relaxed);
    }
}

/// `Mth.floor`.
#[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
fn floor(value: f64) -> i32 {
    value.floor() as i32
}

impl ServerState {
    /// One tick of the end's fight, when the level worked on is the end (vanilla's
    /// `dragonFight.tick()` while the tick rate runs normally). See the module documentation.
    pub(in crate::game) fn tick_end_fight(&mut self) {
        self.apply_dragon_kills();
        if self.world.level != LevelId::END
            || self.world.is_debug()
            || !self.tick_rate.runs_normally()
        {
            return;
        }
        let near = self.end_fight_players();
        let Some(mut fight) = self.world.end_fight.take() else {
            return;
        };
        fight.ticks_since_player_scan += 1;
        let scanned = fight.ticks_since_player_scan >= TIME_BETWEEN_PLAYER_SCANS;
        if scanned {
            fight.ticks_since_player_scan = 0;
            fight.players_near = near;
        }
        let players_near = fight.players_near;
        let now = self.tick_count;
        self.world.chunks.set_dragon_ticket(players_near, now);

        // `dragonEvent.setVisible(!dragonKilled)` runs every tick.
        fight.boss.set_visible(!fight.state.dragon_killed);
        if players_near && arena_loaded(self) {
            self.tick_end_fight_arena(&mut fight);
        }

        // The bar's viewers are reconciled on the 20-tick scan, its queued updates sent every
        // tick.
        let tracker = BossTracker;
        if scanned {
            let in_range = self.boss_players();
            tracker.update(&mut fight.boss, &in_range, &mut self.players);
        } else {
            tracker.send(&mut fight.boss, &mut self.players);
        }
        self.world.end_fight = Some(fight);
    }

    /// The fight's part that needs the arena loaded (vanilla's `tick` after the check).
    fn tick_end_fight_arena(&mut self, fight: &mut EndFight) {
        if fight.state.needs_state_scanning {
            let mut world = self.level_blocks();
            scan_state(&mut world, &mut fight.state);
            fight.state.needs_state_scanning = false;
            fight.mark_dirty();
        }

        // The crystals the entity rules destroyed (an explosion): the fight reacts as
        // `onDestroyedBy` does. The dragon's deaths were taken before
        // ([`Self::apply_dragon_kills`]).
        let events = std::mem::take(&mut self.block_changes.context.end_fight_events);
        for event in events {
            match event {
                EndFightEvent::DragonKilled { .. } => {}
                EndFightEvent::CrystalDestroyed {
                    id,
                    uuid,
                    pos,
                    player,
                    dragon_told,
                } => {
                    self.crystal_destroyed(
                        fight,
                        id,
                        pos,
                        Uuid::from_u128(uuid),
                        player,
                        dragon_told,
                    );
                }
            }
        }

        self.fix_generated_crystals(fight);

        if fight.state.respawn_stage.is_some() {
            self.tick_respawn(fight);
        }

        if !fight.state.dragon_killed {
            if let Some(dragon) = self.dragon_by_uuid(fight.state.dragon_uuid) {
                fight.ticks_since_dragon_seen = 0;
                self.update_dragon_bar(fight, dragon);
            } else {
                fight.ticks_since_dragon_seen += 1;
            }
            if fight.state.dragon_uuid.is_none()
                || fight.ticks_since_dragon_seen >= MAX_TICKS_BEFORE_DRAGON_RESPAWN
            {
                self.find_or_create_dragon(fight);
                fight.ticks_since_dragon_seen = 0;
            }
            fight.ticks_since_crystal_scan += 1;
            if fight.ticks_since_crystal_scan >= TIME_BETWEEN_CRYSTAL_SCANS {
                self.update_crystal_count(fight);
            }
        }
    }

    /// `setDragonKilled` for the queued dragon deaths of the level worked on, when it is the
    /// end: the fight's own dragon counts, others do not. Run right after whatever can kill a
    /// dragon, so nothing of a death is left queued when the level is saved.
    pub(in crate::game) fn apply_dragon_kills(&mut self) {
        let dead = |event: &EndFightEvent| matches!(event, EndFightEvent::DragonKilled { .. });
        if self.world.level != LevelId::END
            || !self.block_changes.context.end_fight_events.iter().any(dead)
        {
            return;
        }
        let Some(mut fight) = self.world.end_fight.take() else {
            return;
        };
        let mut own = false;
        self.block_changes.context.end_fight_events.retain(|event| {
            if let EndFightEvent::DragonKilled { uuid, .. } = event {
                own |= fight.state.dragon_uuid == Some(Uuid::from_u128(*uuid));
            }
            !dead(event)
        });
        if own {
            self.load_for_dragon_death(&fight.state);
            self.set_dragon_killed(&mut fight);
        }
        self.world.end_fight = Some(fight);
    }

    /// Loads or generates the chunks `setDragonKilled` reads and writes, as the official
    /// block calls do: around the podium (and a stored exit portal elsewhere) and around the
    /// next gateway. The death is recorded whatever happens; a chunk that cannot be made
    /// ready (its owed biomes step cannot run, or the generation workers are gone) misses
    /// what is placed there, and one that is not saved (its stored record is refused or
    /// unreadable) loses it at the next load. Both are logged.
    fn load_for_dragon_death(&mut self, state: &EndFightState) {
        let podium = BlockPos::new(0, 0, 0);
        let gateway = state.gateways.last().map(|&gateway| {
            let (x, z) = gateway_offset(gateway);
            BlockPos::new(x, GATEWAY_Y, z)
        });
        let storage = std::sync::Arc::clone(&self.storage);
        let generator = std::sync::Arc::clone(&self.world.generator);
        let now = self.tick_count;
        let mut chunks = Vec::new();
        for centre in [Some(podium), state.exit_portal_location, gateway]
            .into_iter()
            .flatten()
        {
            // The podium reaches 4 blocks around its centre, the gateway 1.
            for dx in [-4, 4] {
                for dz in [-4, 4] {
                    chunks.push(BlockPos::new(centre.x + dx, centre.y, centre.z + dz).chunk());
                }
            }
        }
        chunks.sort_unstable_by_key(|chunk| (chunk.x, chunk.z));
        chunks.dedup();
        for chunk in chunks {
            let ready = self
                .level_blocks()
                .ensure_chunk(chunk, &*storage, &*generator, now);
            if !ready {
                warn!(
                    "Dragon fight: chunk [{}, {}] could not be loaded; what the dragon's death places there is missing",
                    chunk.x, chunk.z
                );
            } else if !self.world.chunks.is_persistent(chunk) {
                warn!(
                    "Dragon fight: chunk [{}, {}] is not saved; what the dragon's death places there is lost at its next load",
                    chunk.x, chunk.z
                );
            }
        }
    }

    /// The players of the end the boss bar reaches: alive and within 192 blocks of
    /// `(0, 128, 0)` (`EntitySelector.ENTITY_STILL_ALIVE` and `withinDistance`).
    fn boss_players(&self) -> Vec<i32> {
        self.players
            .values()
            .filter(|player| {
                let pos = player.pos();
                let (dx, dy, dz) = (pos.x, pos.y - 128.0, pos.z);
                player.level() == LevelId::END
                    && !player.is_dead()
                    && !player.awaiting_exit()
                    && dx * dx + dy * dy + dz * dz <= super::PLAYER_RANGE * super::PLAYER_RANGE
            })
            .map(Player::entity_id)
            .collect()
    }

    /// Whether a player takes part in the fight (vanilla's `validPlayer`).
    fn end_fight_players(&self) -> bool {
        !self.boss_players().is_empty()
    }

    /// `findOrCreateDragon`: the level's dragon, if it has one, else a new one.
    fn find_or_create_dragon(&mut self, fight: &mut EndFight) {
        let dragons = self.dragon_ids();
        if let Some(first) = dragons.first() {
            fight.state.dragon_uuid = self.entity_uuid(*first).map(Uuid::from_u128);
            fight.mark_dirty();
        } else {
            self.create_new_dragon(fight);
        }
    }

    /// `createNewDragon`: the dragon at the island's centre, in the holding pattern, with the
    /// fight link attached and the phase manager's phase set.
    fn create_new_dragon(&mut self, fight: &mut EndFight) -> Option<i32> {
        let type_id = plank_game::entity::types::type_id(ender_dragon::TYPE)?;
        let pos = Vec3::new(0.0, 128.0, 0.0);
        let mut world = self.level_blocks();
        let mut entity = mob_spawn::create(&mut world, type_id, pos);
        // `snapTo(origin.x, 128 + origin.y, origin.z, level.getRandom().nextFloat() * 360, 0)`.
        let yaw = world.context().random.next_float() * 360.0;
        if let EntityKind::Mob(mob) = &mut entity.kind
            && let Species::EnderDragon(data) = &mut mob.species
        {
            data.fight = Some(DragonFightLink {
                alive_crystals: fight.alive_crystals,
                previously_killed: fight.state.previously_killed,
            });
            data.fight_origin = BlockPos::new(0, 0, 0);
            data.phases
                .set_phase(&mut world, DragonPhase::HoldingPattern);
            mob.mob.body.head_yaw = yaw;
        }
        entity.base.yaw = yaw;
        entity.base.old_yaw = yaw;
        entity.base.pitch = 0.0;
        entity.base.old_pitch = 0.0;
        let uuid = entity.base.uuid;
        let added = mob_spawn::add_mob(&mut world, entity, SpawnReason::Default);
        drop(world);
        if added.is_some() {
            fight.state.dragon_uuid = Some(Uuid::from_u128(uuid));
            fight.mark_dirty();
        }
        added
    }

    /// The ids of the ender dragons in the level, in store order.
    fn dragon_ids(&self) -> Vec<i32> {
        self.block_changes
            .context
            .entities
            .iter()
            .filter(|entity| entity.base.is_alive() && record::is_dragon(entity))
            .map(|entity| entity.base.id)
            .collect()
    }

    /// The dragon the fight owns (`level.getEntity(dragonUUID)`), when it is loaded.
    fn dragon_by_uuid(&self, uuid: Option<Uuid>) -> Option<i32> {
        let uuid = uuid?.as_u128();
        self.block_changes
            .context
            .entities
            .iter()
            .find(|entity| entity.base.is_alive() && entity.base.uuid == uuid)
            .map(|entity| entity.base.id)
    }

    /// The UUID of the stored entity `id`.
    fn entity_uuid(&self, id: i32) -> Option<u128> {
        self.block_changes
            .context
            .entities
            .get(id)
            .map(|entity| entity.base.uuid)
    }

    /// The entity with UUID `uuid` in the level.
    fn entity_by_uuid(&self, uuid: u128) -> Option<i32> {
        self.block_changes
            .context
            .entities
            .iter()
            .find(|entity| entity.base.uuid == uuid && entity.base.is_alive())
            .map(|entity| entity.base.id)
    }

    /// `updateDragon`: the bar's progress from the dragon's health, and its custom name.
    fn update_dragon_bar(&mut self, fight: &mut EndFight, dragon: i32) {
        let Some(entity) = self.block_changes.context.entities.get(dragon) else {
            return;
        };
        let EntityKind::Mob(mob) = &entity.kind else {
            return;
        };
        fight
            .boss
            .set_progress(boss::progress(mob.living.health, mob.living.max_health()));
        // `if (dragon.hasCustomName()) dragonEvent.setName(dragon.getDisplayName())`.
        if let Some(name) = boss::custom_name(&entity.base) {
            fight.boss.set_name(name);
        }
        // The link the phases read: the crystals still alive and the previous kill.
        if let Some(data) = record::of_mut(&mut self.level_blocks(), dragon) {
            data.fight = Some(DragonFightLink {
                alive_crystals: fight.alive_crystals,
                previously_killed: fight.state.previously_killed,
            });
        }
    }

    /// `setDragonKilled`: the bar at zero and hidden, the exit portal active, the first
    /// kill's egg, the next gateway, and the flags saved.
    fn set_dragon_killed(&mut self, fight: &mut EndFight) {
        fight.boss.set_progress(0.0);
        fight.boss.set_visible(false);
        {
            let mut world = self.level_blocks();
            spawn_exit_portal(&mut world, &mut fight.state, true);
        }
        spawn_new_gateway(self, fight);
        if !fight.state.previously_killed {
            let mut world = self.level_blocks();
            place_dragon_egg(&mut world);
        }
        fight.state.previously_killed = true;
        fight.state.dragon_killed = true;
        fight.mark_dirty();
    }

    /// `updateCrystalCount`: the crystals above the spikes, and the dragon's link.
    fn update_crystal_count(&mut self, fight: &mut EndFight) {
        fight.ticks_since_crystal_scan = 0;
        let crystals = self.spike_crystals(fight.seed);
        fight.alive_crystals = i32::try_from(crystals.len()).unwrap_or(i32::MAX);
        if let Some(dragon) = self.dragon_by_uuid(fight.state.dragon_uuid)
            && let Some(data) = record::of_mut(&mut self.level_blocks(), dragon)
        {
            data.fight = Some(DragonFightLink {
                alive_crystals: fight.alive_crystals,
                previously_killed: fight.state.previously_killed,
            });
        }
    }

    /// The end crystals above the ten spikes, in spike order then store order.
    pub(in crate::game) fn spike_crystals(&self, seed: i64) -> Vec<i32> {
        let spikes = plank_game::world::end_spikes::end_spikes(seed);
        let mut found = Vec::new();
        for spike in &spikes {
            for entity in self.block_changes.context.entities.iter() {
                if !entity.base.is_alive() || !end_crystal::is_end_crystal(entity) {
                    continue;
                }
                // `spike.getTopBoundingBox()`: [center - radius, center + radius] on x/z
                // (every y), intersected strictly by the crystal's 2-wide box.
                let crystal = entity.base.bounding_box();
                let (min_x, max_x) = (
                    f64::from(spike.center_x - spike.radius),
                    f64::from(spike.center_x + spike.radius),
                );
                let (min_z, max_z) = (
                    f64::from(spike.center_z - spike.radius),
                    f64::from(spike.center_z + spike.radius),
                );
                if crystal[0] < max_x
                    && min_x < crystal[3]
                    && crystal[2] < max_z
                    && min_z < crystal[5]
                {
                    found.push(entity.base.id);
                }
            }
        }
        found
    }

    /// `resetSpikeCrystals`: every spike crystal is vulnerable again and drops its beam.
    pub(in crate::game) fn reset_spike_crystals(&mut self, seed: i64) {
        let crystals = self.spike_crystals(seed);
        let mut world = self.level_blocks();
        for id in crystals {
            end_crystal::set_invulnerable(&mut world, id, false);
            end_crystal::set_beam_target(&mut world, id, None);
        }
    }

    /// `tryRespawn`: four crystals around the exit portal start the respawn ritual.
    pub(in crate::game) fn try_respawn_end_dragon(&mut self) {
        if self.world.level != LevelId::END {
            return;
        }
        let Some(mut fight) = self.world.end_fight.take() else {
            return;
        };
        if fight.state.dragon_killed && fight.state.respawn_stage.is_none() {
            let location = if let Some(location) = fight.state.exit_portal_location {
                Some(location)
            } else {
                let mut world = self.level_blocks();
                if find_exit_portal(&world, &mut fight.state).is_none() {
                    spawn_exit_portal(&mut world, &mut fight.state, true);
                }
                fight.state.exit_portal_location
            };
            if let Some(location) = location {
                let center = BlockPos::new(location.x, location.y + 1, location.z);
                let mut crystals = Vec::new();
                let mut complete = true;
                for (dx, dz) in [(0, -3), (3, 0), (0, 3), (-3, 0)] {
                    let at = BlockPos::new(center.x + dx, center.y, center.z + dz);
                    let found = self.crystals_at(at);
                    if found.is_empty() {
                        complete = false;
                        break;
                    }
                    crystals.extend(found);
                }
                if complete {
                    self.respawn_dragon(&mut fight, &crystals);
                }
            }
        }
        self.world.end_fight = Some(fight);
    }

    /// The UUIDs of the end crystals whose box intersects the unit box of `at`
    /// (`getEntitiesOfClass(EndCrystal, new AABB(at))`, strict intersection).
    fn crystals_at(&self, at: BlockPos) -> Vec<Uuid> {
        let block = [
            f64::from(at.x),
            f64::from(at.y),
            f64::from(at.z),
            f64::from(at.x) + 1.0,
            f64::from(at.y) + 1.0,
            f64::from(at.z) + 1.0,
        ];
        self.block_changes
            .context
            .entities
            .iter()
            .filter(|entity| {
                if !entity.base.is_alive() || !end_crystal::is_end_crystal(entity) {
                    return false;
                }
                let crystal = entity.base.bounding_box();
                (0..3)
                    .all(|axis| crystal[axis] < block[axis + 3] && block[axis] < crystal[axis + 3])
            })
            .map(|entity| Uuid::from_u128(entity.base.uuid))
            .collect()
    }

    /// `respawnDragon`: the portal is deactivated (its bedrock and portal blocks become end
    /// stone), the ritual starts, and the crystals are remembered.
    fn respawn_dragon(&mut self, fight: &mut EndFight, crystals: &[Uuid]) {
        if !fight.state.dragon_killed || fight.state.respawn_stage.is_some() {
            return;
        }
        let mut world = self.level_blocks();
        deactivate_exit_portal(&mut world, &mut fight.state);
        drop(world);
        fight.state.respawn_stage = Some(DragonRespawnStage::Start);
        fight.state.respawn_time = 0;
        {
            let mut world = self.level_blocks();
            spawn_exit_portal(&mut world, &mut fight.state, false);
        }
        fight.state.respawn_crystals = crystals.to_vec();
        fight.mark_dirty();
    }

    /// Paper's invulnerable-crystal fix: a generated invulnerable crystal outside an
    /// active ritual stage (at or before `SUMMONING_DRAGON`) becomes vulnerable again
    /// and loses its beam. The ritual stage is the application's, so the end side runs
    /// here; the crystal's own tick covers other dimensions.
    fn fix_generated_crystals(&mut self, fight: &EndFight) {
        if !plank_game::world::paper_defaults::FIX_INVULNERABLE_END_CRYSTAL_EXPLOIT {
            return;
        }
        let past_ritual = fight
            .state
            .respawn_stage
            .is_none_or(|stage| stage == DragonRespawnStage::End);
        if !past_ritual {
            return;
        }
        let ids: Vec<i32> = self
            .block_changes
            .context
            .entities
            .iter()
            .filter(|entity| {
                entity.base.is_alive()
                    && entity.base.invulnerable
                    && end_crystal::is_end_crystal(entity)
                    && end_crystal::generated_by_dragon_fight(entity)
            })
            .map(|entity| entity.base.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        let mut world = self.level_blocks();
        for id in ids {
            end_crystal::set_invulnerable(&mut world, id, false);
            end_crystal::set_beam_target(&mut world, id, None);
        }
    }

    /// One tick of the respawn ritual (`DragonRespawnStage.tick`), in `respawn_time` order.
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per ritual stage, each a few lines"
    )]
    fn tick_respawn(&mut self, fight: &mut EndFight) {
        let ids: Vec<i32> = fight
            .state
            .respawn_crystals
            .iter()
            .filter_map(|uuid| self.entity_by_uuid(uuid.as_u128()))
            .collect();
        if ids.is_empty() {
            self.abort_respawn(fight);
            return;
        }
        let Some(stage) = fight.state.respawn_stage else {
            return;
        };
        let time = fight.state.respawn_time;
        fight.state.respawn_time += 1;
        fight.mark_dirty();
        match stage {
            DragonRespawnStage::Start => {
                let mut world = self.level_blocks();
                for &id in &ids {
                    end_crystal::set_beam_target(&mut world, id, Some(BlockPos::new(0, 128, 0)));
                }
                drop(world);
                self.set_respawn_stage(fight, DragonRespawnStage::PreparingToSummonPillars);
            }
            DragonRespawnStage::PreparingToSummonPillars => {
                if time < 100 {
                    if matches!(time, 0 | 50 | 51 | 52) || time >= 95 {
                        self.level_event(RESPAWN_BEAM_EVENT, BlockPos::new(0, 128, 0), 0);
                    }
                } else {
                    self.set_respawn_stage(fight, DragonRespawnStage::SummoningPillars);
                }
            }
            DragonRespawnStage::SummoningPillars => {
                let start_of_beam = time % PILLAR_INTERVAL == 0;
                let end_of_beam = time % PILLAR_INTERVAL == PILLAR_INTERVAL - 1;
                if start_of_beam || end_of_beam {
                    let spikes = plank_game::world::end_spikes::end_spikes(fight.seed);
                    let index = usize::try_from(time / PILLAR_INTERVAL).unwrap_or(usize::MAX);
                    if let Some(spike) = spikes.get(index) {
                        if start_of_beam {
                            let target =
                                BlockPos::new(spike.center_x, spike.height + 1, spike.center_z);
                            let mut world = self.level_blocks();
                            for &id in &ids {
                                end_crystal::set_beam_target(&mut world, id, Some(target));
                            }
                        } else {
                            self.regenerate_spike(fight.seed, index);
                        }
                    } else if start_of_beam {
                        self.set_respawn_stage(fight, DragonRespawnStage::SummoningDragon);
                    }
                }
            }
            DragonRespawnStage::SummoningDragon => {
                if time >= 100 {
                    self.set_respawn_stage(fight, DragonRespawnStage::End);
                    self.reset_spike_crystals(fight.seed);
                    // `SUMMONING_DRAGON`: clear the beam, explode at the crystal, then
                    // discard it. The positions are read first: an earlier crystal's blast
                    // destroys the later crystals (they stand 6 blocks apart, inside the
                    // radius), but each still gets its own explosion at its position.
                    let spots: Vec<(i32, Vec3)> = ids
                        .iter()
                        .filter_map(|id| {
                            self.block_changes
                                .context
                                .entities
                                .get(*id)
                                .map(|entity| (*id, entity.base.pos))
                        })
                        .collect();
                    for (id, pos) in spots {
                        {
                            let mut world = self.level_blocks();
                            end_crystal::set_beam_target(&mut world, id, None);
                        }
                        self.explode_crystal(id, pos);
                    }
                } else if time >= 80 {
                    self.level_event(RESPAWN_BEAM_EVENT, BlockPos::new(0, 128, 0), 0);
                } else if time == 0 {
                    let mut world = self.level_blocks();
                    for &id in &ids {
                        end_crystal::set_beam_target(
                            &mut world,
                            id,
                            Some(BlockPos::new(0, 128, 0)),
                        );
                    }
                } else if time < 5 {
                    self.level_event(RESPAWN_BEAM_EVENT, BlockPos::new(0, 128, 0), 0);
                }
            }
            DragonRespawnStage::End => {}
        }
    }

    /// `setRespawnStage`: resets the stage timer; the end stage clears the ritual, unmarks the
    /// kill and summons the dragon.
    fn set_respawn_stage(&mut self, fight: &mut EndFight, stage: DragonRespawnStage) {
        fight.state.respawn_time = 0;
        if stage == DragonRespawnStage::End {
            fight.state.respawn_stage = None;
            fight.state.dragon_killed = false;
            if let Some(dragon) = self.create_new_dragon(fight) {
                // `setRespawnStage(END)`: every player of the dragon event (the boss
                // bar's players) gets the summoned trigger with the dragon.
                let fact = self
                    .block_changes
                    .context
                    .entities
                    .get(dragon)
                    .map(plank_game::entity::mob::tame::fact_of);
                let boss_players = self.boss_players();
                let connections: Vec<_> = self
                    .players
                    .iter()
                    .filter(|(_, player)| boss_players.contains(&player.entity_id()))
                    .map(|(connection, _)| *connection)
                    .collect();
                for connection in connections {
                    self.trigger(
                        connection,
                        crate::game::advancements::TriggerEvent::Facts {
                            trigger: plank_game::award::trigger::SUMMONED_ENTITY,
                            facts: Box::new(plank_game::award::TriggerFacts {
                                entity: fact.clone(),
                                ..plank_game::award::TriggerFacts::default()
                            }),
                        },
                    );
                }
            }
        } else {
            fight.state.respawn_stage = Some(stage);
        }
        fight.mark_dirty();
    }

    /// One spike's ritual step: clear its top, explode, and regenerate it with a crystal.
    pub(in crate::game) fn regenerate_spike(&mut self, seed: i64, index: usize) {
        let Some(spike) = plank_game::world::end_spikes::end_spikes(seed)
            .get(index)
            .copied()
        else {
            return;
        };
        let top = Vec3::new(
            f64::from(spike.center_x) + 0.5,
            f64::from(spike.height),
            f64::from(spike.center_z) + 0.5,
        );
        // The explosion below hurts the spike's existing crystal through the normal
        // rules (`SUMMONING_PILLARS` lets `hurtServer` decide): an invulnerable one
        // survives, a vulnerable one is destroyed by the blast.
        {
            let mut world = self.level_blocks();
            let air = 0;
            for x in spike.center_x - 10..=spike.center_x + 10 {
                for y in spike.height - 10..=spike.height + 10 {
                    for z in spike.center_z - 10..=spike.center_z + 10 {
                        world.set_block_default(
                            BlockPos::new(x, y, z),
                            air,
                            plank_game::world::flags::UpdateFlags::ALL,
                        );
                    }
                }
            }
            let interaction = explosion::block_interaction(&world.context_ref().rules);
            explosion::explode(
                &mut world,
                ExplosionParams {
                    center: top,
                    radius: 5.0,
                    fire: false,
                    interaction,
                    source: None,
                    damage_source: None,
                    damage: ExplosionDamage::DEFAULT,
                    particles: ExplosionVisuals::DEFAULT,
                    sets_impulse: false,
                    indirect_source: None,
                },
            );
        }
        // `new EndSpikeFeature(List.of(spike), true, Optional.of(new BlockPos(0, 128, 0)))
        // .place(...)`: the configured feature places the world's spike of that chunk.
        let origin = BlockPos::new(spike.center_x, 45, spike.center_z);
        let mut world = self.level_blocks();
        let features = std::sync::Arc::clone(&world.context_ref().features);
        // A fresh random, like vanilla's `RandomSource.create()`; seeded by the spike so the
        // level's shared random is untouched.
        let mut random = plank_game::world::random::SimpleRandom::new(
            i64::from(spike.center_x) << 32 | i64::from(spike.center_z),
        );
        features.place_configured(
            &mut world,
            END_SPIKE,
            origin,
            FeatureRandom::Tick(&mut random),
        );
    }

    /// The crystal `id` explodes at `pos` (the ritual's final step), then is discarded: the
    /// official `explode(crystal, ...)` runs while the crystal is still there, so its
    /// default damage source names it with its position, and `discard` follows.
    fn explode_crystal(&mut self, id: i32, pos: Vec3) {
        let mut world = self.level_blocks();
        let mut source = plank_game::living::damage::DamageSource::of("minecraft:explosion");
        source.direct = Some(EntityRef::Stored(id));
        source.position = Some(pos);
        explosion::explode(
            &mut world,
            ExplosionParams {
                center: pos,
                radius: 6.0,
                fire: false,
                interaction: explosion::BlockInteraction::Keep,
                source: Some(EntityRef::Stored(id)),
                damage_source: Some(source),
                damage: ExplosionDamage::DEFAULT,
                particles: ExplosionVisuals::DEFAULT,
                sets_impulse: false,
                indirect_source: None,
            },
        );
        plank_game::entity::remove_entity(&mut world, id, RemovalReason::Discarded);
    }

    /// `abortRespawnSequence`: forget the ritual, restore the spike crystals and activate the
    /// portal again.
    fn abort_respawn(&mut self, fight: &mut EndFight) {
        fight.state.respawn_stage = None;
        fight.state.respawn_time = 0;
        self.reset_spike_crystals(fight.seed);
        {
            let mut world = self.level_blocks();
            spawn_exit_portal(&mut world, &mut fight.state, true);
        }
        fight.mark_dirty();
    }

    /// `onCrystalDestroyed` of the fight: a ritual crystal aborts the ritual, any other
    /// updates the count and tells the dragon (with the crystal's id and position, which the
    /// dragon's nearest-crystal hurt needs after the crystal is gone).
    pub(in crate::game) fn on_end_crystal_destroyed(
        &mut self,
        id: i32,
        pos: plank_types::Vec3,
        uuid: Uuid,
        player: Option<i32>,
    ) {
        if self.world.level != LevelId::END {
            return;
        }
        let Some(mut fight) = self.world.end_fight.take() else {
            return;
        };
        self.crystal_destroyed(&mut fight, id, pos, uuid, player, false);
        self.world.end_fight = Some(fight);
    }

    /// The fight's reaction to a destroyed crystal, shared by the direct call and the queued
    /// [`EndFightEvent::CrystalDestroyed`] of the entity rules (an explosion). `dragon_told`
    /// marks the queued events whose dragon part already ran inside the hurt, synchronously
    /// as officially; the direct calls (a player's hit, `/kill`) tell the dragon here.
    fn crystal_destroyed(
        &mut self,
        fight: &mut EndFight,
        id: i32,
        pos: Vec3,
        uuid: Uuid,
        player: Option<i32>,
        dragon_told: bool,
    ) {
        // Losing one of the crystals a running ritual stands on ends the ritual, and then
        // neither the count nor the dragon hears of it.
        if fight.state.respawn_stage.is_some() && fight.state.respawn_crystals.contains(&uuid) {
            self.abort_respawn(fight);
            return;
        }
        // The dragon is told only after the recount.
        self.update_crystal_count(fight);
        if dragon_told {
            return;
        }
        let Some(dragon) = self.dragon_by_uuid(fight.state.dragon_uuid) else {
            return;
        };
        let mut world = self.level_blocks();
        ender_dragon::on_crystal_destroyed(&mut world, dragon, id, pos, player);
    }

    /// `EndCrystal.hurtServer` of the crystal `id` from a player attack: the crystal explodes
    /// and the fight hears about it. Whether the crystal was destroyed.
    pub(in crate::game) fn hurt_end_crystal(&mut self, id: i32, player: Option<i32>) -> bool {
        let Some(uuid) = self.entity_uuid(id) else {
            return false;
        };
        let mut source = plank_game::living::damage::DamageSource::of("minecraft:player_attack");
        source.direct = player.map(EntityRef::Player);
        source.causing = player.map(EntityRef::Player);
        let destroyed = {
            let mut world = self.level_blocks();
            end_crystal::destroy(&mut world, id, &source)
        };
        if let Some(pos) = destroyed {
            self.on_end_crystal_destroyed(id, pos, Uuid::from_u128(uuid), player);
        }
        destroyed.is_some()
    }
}

/// `Mth.floor(96.0 * cos/sin(...))` gateway position of index `gateway`, and its offset.
fn gateway_offset(gateway: i32) -> (i32, i32) {
    #[allow(clippy::cast_precision_loss, reason = "twenty gateways")]
    let angle = 2.0 * (-std::f64::consts::PI + std::f64::consts::PI / 20.0 * f64::from(gateway));
    (
        floor(f64::from(GATEWAY_DISTANCE) * angle.cos()),
        floor(f64::from(GATEWAY_DISTANCE) * angle.sin()),
    )
}

/// `spawnNewGateway`: takes the last gateway of the saved list, plays its beam event and
/// places its frame (the delayed gateway feature).
fn spawn_new_gateway(state: &mut ServerState, fight: &mut EndFight) {
    let Some(gateway) = fight.state.gateways.pop() else {
        return;
    };
    let (x, z) = gateway_offset(gateway);
    let pos = BlockPos::new(x, GATEWAY_Y, z);
    state.level_event(GATEWAY_SPAWN_EVENT, pos, 0);
    let mut world = state.level_blocks();
    let features = std::sync::Arc::clone(&world.context_ref().features);
    features.place_configured(&mut world, END_GATEWAY_DELAYED, pos, FeatureRandom::Level);
    fight.mark_dirty();
}

/// `setDragonKilled`'s egg: the dragon egg on the podium's heightmap position
/// (`getHeightmapPos(MOTION_BLOCKING, getPodiumLocation(origin))`).
fn place_dragon_egg(world: &mut dyn BlockWorld) {
    let Some(egg) = default_state("minecraft:dragon_egg") else {
        return;
    };
    let y = height_at_origin(&*world, HeightmapKind::MotionBlocking);
    world.set_block_default(
        BlockPos::new(0, y, 0),
        egg,
        plank_game::world::flags::UpdateFlags::ALL,
    );
}

/// `findExitPortal` loop of `respawnDragon`: every matching exit portal's bedrock and end
/// portal blocks become end stone.
fn deactivate_exit_portal(world: &mut dyn BlockWorld, state: &mut EndFightState) {
    let Some(bedrock) = default_state("minecraft:bedrock") else {
        return;
    };
    let Some(portal) = default_state("minecraft:end_portal") else {
        return;
    };
    let Some(end_stone) = default_state("minecraft:end_stone") else {
        return;
    };
    // Vanilla loops until no pattern matches any more; the cap only guards a broken world.
    for _ in 0..64 {
        let Some(found) = find_exit_portal(world, state) else {
            break;
        };
        for ahead in 0..5 {
            for down in 0..7 {
                for right in 0..7 {
                    let pos = super::translate(
                        found.origin,
                        found.forwards,
                        found.up,
                        right,
                        down,
                        ahead,
                    );
                    let current = world.state(pos);
                    if current == bedrock || current == portal {
                        world.set_block_default(
                            pos,
                            end_stone,
                            plank_game::world::flags::UpdateFlags::ALL,
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_offsets_sit_on_the_96_block_circle() {
        for gateway in 0..20 {
            let (x, z) = gateway_offset(gateway);
            let distance = f64::from(x).hypot(f64::from(z));
            assert!((distance - 96.0).abs() < 2.0, "{gateway}: {distance}");
        }
        assert_ne!(gateway_offset(0), gateway_offset(5));
    }
}
