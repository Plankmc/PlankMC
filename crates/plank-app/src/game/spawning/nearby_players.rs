//! Per-tick player buckets used by natural spawning.

use std::collections::BTreeMap;

use plank_data::entities::MobCategory;
use plank_game::entity::mob::natural::NearbyPlayerAccess;
use plank_game::world::PlayerFacts;
use plank_types::ChunkPos;

/// Sorted player indices by chunk, with each player's category counts and cancellation backoff.
#[derive(Debug, Clone, Default)]
pub(crate) struct NearbyPlayers {
    by_chunk: BTreeMap<ChunkPos, Vec<usize>>,
    counts: Vec<[i32; 8]>,
    backoff: Vec<[i32; 8]>,
}

impl NearbyPlayers {
    /// Builds the neutral exact-chunk buckets for `players`. Package NP expands these to tick
    /// views and applies the configured capacities.
    pub(crate) fn new(players: &[PlayerFacts]) -> Self {
        let mut by_chunk: BTreeMap<ChunkPos, Vec<usize>> = BTreeMap::new();
        for (index, player) in players.iter().enumerate() {
            if !player.spectator {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "world coordinates use the same saturating float-to-int cast"
                )]
                let chunk = ChunkPos::new(
                    (player.feet.x.floor() as i32) >> 4,
                    (player.feet.z.floor() as i32) >> 4,
                );
                by_chunk.entry(chunk).or_default().push(index);
            }
        }
        Self {
            by_chunk,
            counts: vec![[0; 8]; players.len()],
            backoff: vec![[0; 8]; players.len()],
        }
    }

    /// Whether there are no eligible player buckets.
    pub(crate) fn is_empty(&self) -> bool {
        self.by_chunk.is_empty()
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

impl NearbyPlayerAccess for NearbyPlayers {
    fn owners(&self, chunk: ChunkPos) -> &[usize] {
        self.by_chunk.get(&chunk).map_or(&[], Vec::as_slice)
    }

    fn allowance(&self, _chunk: ChunkPos, _category: MobCategory) -> i32 {
        0
    }

    fn record_spawn(&mut self, chunk: ChunkPos, category: MobCategory) {
        let Some(category) = category_index(category) else {
            return;
        };
        let owners = self.owners(chunk).to_vec();
        for owner in owners {
            self.counts[owner][category] = self.counts[owner][category].saturating_add(1);
        }
    }

    fn record_backoff(&mut self, chunk: ChunkPos, category: MobCategory) {
        let Some(category) = category_index(category) else {
            return;
        };
        let owners = self.owners(chunk).to_vec();
        for owner in owners {
            self.backoff[owner][category] = self.backoff[owner][category].saturating_add(1);
        }
    }
}
