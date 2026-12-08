//! Per-tick player buckets used by natural spawning.

use std::cell::RefCell;
use std::collections::BTreeMap;

use plank_data::entities::MobCategory;
use plank_game::entity::mob::natural::NearbyPlayerAccess;
use plank_game::world::PlayerFacts;
use plank_types::ChunkPos;

/// Sorted player indices by chunk, with each player's category counts and cancellation backoff.
#[derive(Debug, Clone, Default)]
pub(crate) struct NearbyPlayers {
    by_chunk: BTreeMap<ChunkPos, Vec<usize>>,
    player_ids: Vec<i32>,
    counts: RefCell<Vec<[i32; 8]>>,
    backoff: Vec<[i32; 8]>,
}

impl NearbyPlayers {
    /// Builds the tick-view buckets for the live, non-spectator `players`.
    pub(crate) fn new(players: &[PlayerFacts]) -> Self {
        let mut nearby = Self::default();
        nearby.rebuild(players);
        nearby
    }

    /// Rebuilds the buckets and counts, preserving each player's backoff after a one-step decay.
    pub(crate) fn rebuild(&mut self, players: &[PlayerFacts]) {
        let old_backoff: BTreeMap<i32, [i32; 8]> = self
            .player_ids
            .iter()
            .copied()
            .zip(self.backoff.iter().copied())
            .collect();
        let mut by_chunk: BTreeMap<ChunkPos, Vec<usize>> = BTreeMap::new();
        for (index, player) in players.iter().enumerate() {
            if player.alive && !player.spectator {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "world coordinates use the same saturating float-to-int cast"
                )]
                let chunk = ChunkPos::new(
                    (player.feet.x.floor() as i32) >> 4,
                    (player.feet.z.floor() as i32) >> 4,
                );
                for x in chunk.x - 8..=chunk.x + 8 {
                    for z in chunk.z - 8..=chunk.z + 8 {
                        by_chunk.entry(ChunkPos::new(x, z)).or_default().push(index);
                    }
                }
            }
        }
        self.by_chunk = by_chunk;
        self.player_ids = players.iter().map(|player| player.entity_id).collect();
        self.counts = RefCell::new(vec![[0; 8]; players.len()]);
        self.backoff = self
            .player_ids
            .iter()
            .map(|id| {
                let mut value = old_backoff.get(id).copied().unwrap_or([0; 8]);
                for count in &mut value {
                    *count = count.saturating_sub(1).max(0);
                }
                value
            })
            .collect();
    }

    /// Whether there are no eligible player buckets.
    pub(crate) fn is_empty(&self) -> bool {
        self.by_chunk.is_empty()
    }

    /// Counts one existing mob against `owner`.
    pub(crate) fn record_existing(&self, owner: usize, category: MobCategory) {
        let Some(category) = category_index(category) else {
            return;
        };
        if let Some(counts) = self.counts.borrow_mut().get_mut(owner) {
            counts[category] = counts[category].saturating_add(1);
        }
    }
}

fn category_index(category: MobCategory) -> Option<usize> {
    use MobCategory as C;
    match category {
        C::Monster => Some(0),
        C::Creature => Some(1),
        C::Ambient => Some(2),
        C::Axolotls => Some(3),
        C::UndergroundWaterCreature => Some(4),
        C::WaterCreature => Some(5),
        C::WaterAmbient => Some(6),
        C::Misc => Some(7),
        C::Unset => None,
    }
}

const fn category_limit(category: MobCategory) -> i32 {
    use MobCategory as C;
    match category {
        C::Monster => 70,
        C::Creature => 10,
        C::Ambient => 15,
        C::Axolotls | C::UndergroundWaterCreature | C::WaterCreature => 5,
        C::WaterAmbient => 20,
        C::Misc | C::Unset => 0,
    }
}

impl NearbyPlayerAccess for NearbyPlayers {
    fn owners(&self, chunk: ChunkPos) -> &[usize] {
        self.by_chunk.get(&chunk).map_or(&[], Vec::as_slice)
    }

    fn allowance(&self, chunk: ChunkPos, category: MobCategory) -> i32 {
        let Some(category_index) = category_index(category) else {
            return 0;
        };
        let owners = self.owners(chunk);
        if owners.is_empty() {
            return 0;
        }
        let counts = self.counts.borrow();
        let mut allowance = i32::MAX;
        for &owner in owners {
            let Some(counts) = counts.get(owner) else {
                return 0;
            };
            let Some(backoff) = self.backoff.get(owner) else {
                return 0;
            };
            allowance = allowance.min(
                category_limit(category)
                    .saturating_sub(counts[category_index])
                    .saturating_sub(backoff[category_index]),
            );
        }
        allowance.max(0)
    }

    fn record_existing(&self, owner: usize, category: MobCategory) {
        Self::record_existing(self, owner, category);
    }

    fn record_spawn(&mut self, chunk: ChunkPos, category: MobCategory) {
        let Some(category) = category_index(category) else {
            return;
        };
        let owners = self.by_chunk.get(&chunk).cloned().unwrap_or_default();
        let counts = self.counts.get_mut();
        for owner in owners {
            counts[owner][category] = counts[owner][category].saturating_add(1);
        }
    }

    fn record_backoff(&mut self, chunk: ChunkPos, category: MobCategory) {
        let Some(category) = category_index(category) else {
            return;
        };
        let owners = self.by_chunk.get(&chunk).cloned().unwrap_or_default();
        for owner in owners {
            self.backoff[owner][category] = self.backoff[owner][category].saturating_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use plank_game::entity::mob::natural::NearbyPlayerAccess;
    use plank_types::{ChunkPos, Vec3};

    use super::*;

    fn player(id: i32, chunk_x: i32) -> PlayerFacts {
        PlayerFacts::standing(id, Vec3::new(f64::from(chunk_x * 16 + 8), 64.0, 8.0))
    }

    #[test]
    fn m11b_nearby_players_tick_view_includes_edges_and_excludes_ineligible_players() {
        let mut spectator = player(2, 20);
        spectator.spectator = true;
        let mut dead = player(3, 30);
        dead.alive = false;
        let nearby = NearbyPlayers::new(&[player(1, 0), spectator, dead]);

        assert_eq!(nearby.owners(ChunkPos::new(-8, -8)), &[0]);
        assert_eq!(nearby.owners(ChunkPos::new(8, 8)), &[0]);
        assert!(nearby.owners(ChunkPos::new(9, 0)).is_empty());
        assert!(nearby.owners(ChunkPos::new(20, 0)).is_empty());
        assert!(nearby.owners(ChunkPos::new(30, 0)).is_empty());
    }

    #[test]
    fn m11b_nearby_players_uses_minimum_allowance_and_updates_every_owner() {
        let players = [player(1, 0), player(2, 1)];
        let mut nearby = NearbyPlayers::new(&players);
        for _ in 0..68 {
            nearby.record_existing(0, MobCategory::Monster);
        }
        for _ in 0..69 {
            nearby.record_existing(1, MobCategory::Monster);
        }

        let shared = ChunkPos::new(0, 0);
        assert_eq!(nearby.owners(shared), &[0, 1]);
        assert_eq!(nearby.counts.borrow()[1][0], 69);
        assert_eq!(nearby.allowance(shared, MobCategory::Monster), 1);
        nearby.record_spawn(shared, MobCategory::Monster);
        assert_eq!(nearby.allowance(shared, MobCategory::Monster), 0);
        assert_eq!(
            nearby.allowance(ChunkPos::new(40, 40), MobCategory::Monster),
            0
        );
    }

    #[test]
    fn m11b_nearby_players_backoff_decays_once_on_rebuild() {
        let players = [player(1, 0)];
        let mut nearby = NearbyPlayers::new(&players);
        for _ in 0..69 {
            nearby.record_existing(0, MobCategory::Monster);
        }
        nearby.record_backoff(ChunkPos::new(0, 0), MobCategory::Monster);
        assert_eq!(nearby.backoff[0][0], 1);
        assert_eq!(
            nearby.allowance(ChunkPos::new(0, 0), MobCategory::Monster),
            0
        );

        nearby.rebuild(&players);
        for _ in 0..69 {
            nearby.record_existing(0, MobCategory::Monster);
        }
        assert_eq!(
            nearby.allowance(ChunkPos::new(0, 0), MobCategory::Monster),
            1
        );
    }
}
