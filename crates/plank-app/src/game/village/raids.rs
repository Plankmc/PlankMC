//! The level's raids on the application side (M11e SK-W): the `minecraft:raids` saved data,
//! its dirty tracking for the save, and the raid tick's outputs (the boss bar's packets, the
//! horn and the hero effect).

use std::sync::atomic::{AtomicBool, Ordering};

use plank_game::entity::mob::sounds::sound_id;
use plank_game::living::effects;
use plank_game::village::raid_live::RaidOutput;
use plank_game::village::raid_rewards::hero_effect;
use plank_game::village::raid_store::{RaidLevel, RaidsStore};
use plank_game::world::events::{SoundSource, WorldEvent};
use plank_nbt::Compound;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::block::sound_coord;
use plank_protocol::packets::play::{
    BossBarColor, BossBarOverlay, BossEvent, BossEventOperation, Sound, SoundEventRef,
};
use plank_protocol::types::VarInt;
use plank_types::BlockPos;
use rustc_hash::FxHashMap;
use uuid::Uuid;

use crate::game::ServerState;
use crate::game::player::Player;

/// The raids of one level and whether they changed since they were last saved.
///
/// The store is always there for a level that loads (absent saved data is an empty store), and
/// a changed store is written even when it holds no raids: Paper's `Raids.tick` marks its
/// saved data dirty every 200 ticks, so a level without raids still gets an empty
/// `raids.dat`.
#[derive(Debug, Default)]
pub(crate) struct RaidsLevel {
    store: Option<RaidsStore>,
    dirty: AtomicBool,
}

impl RaidsLevel {
    /// The level's raids from its saved data (`None`: a level without a file, no raids).
    pub(crate) fn from_saved(saved: Option<&Compound>) -> Self {
        Self {
            store: Some(saved.map_or_else(RaidsStore::new, RaidsStore::from_nbt)),
            dirty: AtomicBool::new(false),
        }
    }

    /// The store, if the saved data was loaded.
    pub(crate) fn store(&self) -> Option<&RaidsStore> {
        self.store.as_ref()
    }

    /// Installs the loaded saved data (the storage port's load).
    #[cfg(test)]
    pub(crate) fn set_store(&mut self, store: RaidsStore) {
        self.store = Some(store);
    }

    /// The saved data when it changed since the last call (`SavedData.isDirty`): the store's
    /// document, without the `raids` key when there is no raid (Paper writes it every 200
    /// ticks).
    pub(crate) fn take_changes(&self) -> Option<Compound> {
        if !self.dirty.swap(false, Ordering::Relaxed) {
            return None;
        }
        let store = self.store.as_ref()?;
        Some(store.to_nbt())
    }
}

impl RaidLevel for RaidsLevel {
    fn raids(&self) -> Option<&RaidsStore> {
        self.store.as_ref()
    }

    fn raids_mut(&mut self) -> Option<&mut RaidsStore> {
        self.store.as_mut()
    }

    fn mark_raids_dirty(&mut self) {
        self.dirty.store(true, Ordering::Relaxed);
    }

    fn take_raids(&mut self) -> Option<RaidsStore> {
        self.store.take()
    }

    fn restore_raids(&mut self, store: RaidsStore) {
        self.store = Some(store);
    }
}

/// Sends one boss event of the bar `bar` to each online player in `viewers`.
pub(in crate::game) fn send_bar(
    players: &mut FxHashMap<ConnectionId, Player>,
    viewers: &[u128],
    bar: u128,
    operation: BossEventOperation,
) {
    let packet = BossEvent {
        id: Uuid::from_u128(bar),
        operation,
    };
    for player in players.values_mut() {
        if viewers.contains(&player.uuid().as_u128()) {
            player.send(&packet);
        }
    }
}

/// [`WorldEvent::RaidBarProgress`]: the new progress of a raid's bar to those who see it.
pub(in crate::game) fn send_bar_progress(
    players: &mut FxHashMap<ConnectionId, Player>,
    event: &WorldEvent,
) {
    if let WorldEvent::RaidBarProgress {
        bar,
        players: viewers,
        progress,
    } = event
    {
        let operation = BossEventOperation::UpdateProgress(*progress);
        send_bar(players, viewers, *bar, operation);
    }
}

/// The distance within which the raid horn reaches a player outside the raid's bar.
const HORN_RANGE: f64 = 64.0;
/// How far the horn is placed from the player (`Raid.playSound`'s 13 blocks).
const HORN_DISTANCE: f64 = 13.0;

impl ServerState {
    /// The player `uuid` left: no raid bar of any level tracks it, so it is added anew when
    /// it joins again.
    pub(in crate::game) fn forget_raid_viewer(&mut self, uuid: u128) {
        self.block_changes.context.raids.forget_player(uuid);
        for level in self.level_ids() {
            if level != self.world.level {
                self.with_parked_raids(level, |raids| raids.forget_player(uuid));
            }
        }
    }

    /// One tick of the level's raids (`Raids.tick`): the domain tick over the live level, then
    /// its outputs: the boss bar's packets, the horn and the hero effect.
    pub(in crate::game) fn tick_raids(&mut self) {
        if self.world.is_debug() {
            return;
        }
        let outputs = {
            let mut world = self.level_blocks();
            plank_game::village::raid_live::tick_level_raids(&mut world)
        };
        for output in outputs {
            self.apply_raid_output(output);
        }
    }

    pub(in crate::game) fn apply_raid_output(&mut self, output: RaidOutput) {
        match output {
            RaidOutput::BarAdd {
                player,
                bar,
                name,
                progress,
            } => send_bar(
                &mut self.players,
                &[player],
                bar,
                BossEventOperation::Add {
                    name: name.text(),
                    progress,
                    color: BossBarColor::Red,
                    overlay: BossBarOverlay::Notched10,
                    darken_screen: false,
                    play_boss_music: false,
                    create_world_fog: false,
                },
            ),
            RaidOutput::BarRemove { player, bar } => {
                send_bar(
                    &mut self.players,
                    &[player],
                    bar,
                    BossEventOperation::Remove,
                );
            }
            RaidOutput::BarName { bar, players, name } => {
                send_bar(
                    &mut self.players,
                    &players,
                    bar,
                    BossEventOperation::UpdateName(name.text()),
                );
            }
            RaidOutput::BarProgress {
                bar,
                players,
                progress,
            } => send_bar(
                &mut self.players,
                &players,
                bar,
                BossEventOperation::UpdateProgress(progress),
            ),
            RaidOutput::Horn {
                pos, seed, players, ..
            } => self.send_horn(pos, seed, &players),
            RaidOutput::Hero { player, omen_level } => {
                let Some(connection) = self.connection_of_uuid(player.uuid) else {
                    return;
                };
                // Vanilla rewards only a non-spectator hero: the effect, the raid-win
                // statistic and the hero-of-the-village trigger, in that order.
                if self
                    .players
                    .get(&connection)
                    .is_some_and(|player| player.game_mode() == plank_types::GameMode::Spectator)
                {
                    return;
                }
                if let Some(instance) = hero_effect(omen_level) {
                    let _ = self.with_living(connection, |state, ctx| {
                        effects::add_effect(state, ctx, instance)
                    });
                }
                self.award_stat(
                    connection,
                    plank_game::stat::StatKey::custom(plank_game::stat::custom::RAID_WIN),
                    1,
                );
                self.trigger(
                    connection,
                    crate::game::advancements::TriggerEvent::Simple(
                        plank_game::award::trigger::HERO_OF_THE_VILLAGE,
                    ),
                );
            }
        }
    }

    /// `Raid.playSound`: the horn at `origin` for each player of the level within 64 blocks (or
    /// in the raid's bar), placed 13 blocks from them towards the raid.
    fn send_horn(&mut self, origin: BlockPos, seed: i64, bar_players: &[u128]) {
        let Some(sound) = sound_id("minecraft:event.raid.horn") else {
            return;
        };
        let Some(sound) = SoundEventRef::registry(sound) else {
            return;
        };
        let raid_x = f64::from(origin.x) + 0.5;
        let raid_z = f64::from(origin.z) + 0.5;
        for player in self.players.values_mut() {
            let at = player.pos();
            let distance = ((raid_x - at.x).powi(2) + (raid_z - at.z).powi(2)).sqrt();
            if distance > HORN_RANGE && !bar_players.contains(&player.uuid().as_u128()) {
                continue;
            }
            let x = at.x + HORN_DISTANCE / distance * (raid_x - at.x);
            let z = at.z + HORN_DISTANCE / distance * (raid_z - at.z);
            player.send(&Sound {
                sound: sound.clone(),
                source: VarInt(SoundSource::Neutral as i32),
                x: sound_coord(x),
                y: sound_coord(at.y),
                z: sound_coord(z),
                volume: 64.0,
                pitch: 1.0,
                seed,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use plank_game::village::raid::RaidData;
    use plank_types::BlockPos;

    use super::*;

    fn raid() -> RaidData {
        RaidData::create(1, BlockPos::new(8, 64, 8), 2)
    }

    #[test]
    fn a_level_without_saved_raids_writes_an_empty_document_once_dirty() {
        let mut level = RaidsLevel::from_saved(None);
        assert!(level.store().is_some_and(|store| store.raids().is_empty()));
        level.mark_raids_dirty();
        let saved = level.take_changes().expect("the empty store is saved");
        assert!(RaidsStore::from_nbt(&saved).raids().is_empty());
    }

    #[test]
    fn a_new_raid_is_saved_once_and_the_file_then_follows_the_store() {
        let mut level = RaidsLevel::from_saved(None);
        level.raids_mut().expect("store").put(raid());
        // Not dirty yet.
        assert!(level.take_changes().is_none());
        level.mark_raids_dirty();
        let saved = level.take_changes().expect("the raid is saved");
        assert_eq!(RaidsStore::from_nbt(&saved).raids().len(), 1);
        // The flag clears with the take.
        assert!(level.take_changes().is_none());
        // The raid ends: the now empty store is still written, the file exists.
        let _ = level.raids_mut().expect("store").remove(1);
        level.mark_raids_dirty();
        let saved = level.take_changes().expect("the empty store is saved");
        assert!(RaidsStore::from_nbt(&saved).raids().is_empty());
    }

    #[test]
    fn a_loaded_file_is_written_even_without_raids() {
        let mut store = RaidsStore::new();
        store.put(raid());
        let mut level = RaidsLevel::from_saved(Some(&store.to_nbt()));
        assert_eq!(level.store().map(|store| store.raids().len()), Some(1));
        let _ = level.raids_mut().expect("store").remove(1);
        level.mark_raids_dirty();
        assert!(level.take_changes().is_some());
    }

    #[test]
    fn the_store_is_handed_out_for_a_tick_and_back() {
        let mut level = RaidsLevel::from_saved(None);
        let store = level.take_raids().expect("the store");
        assert!(level.store().is_none());
        level.restore_raids(store);
        assert!(level.store().is_some());
    }
}
