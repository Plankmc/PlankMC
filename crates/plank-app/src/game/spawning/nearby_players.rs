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

    /// The straightforward per-tick rebuild, kept as the oracle: every tick it builds fresh
    /// buckets for the whole 17x17 area of every eligible player, with backoff carried by
    /// player id and decayed once. The candidate under test must match it value for value.
    #[derive(Debug, Default)]
    struct ReferenceNearby {
        by_chunk: BTreeMap<ChunkPos, Vec<usize>>,
        player_ids: Vec<i32>,
        counts: Vec<[i32; 8]>,
        backoff: Vec<[i32; 8]>,
    }

    impl ReferenceNearby {
        fn rebuild(&mut self, players: &[PlayerFacts]) {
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
            self.counts = vec![[0; 8]; players.len()];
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

        fn is_empty(&self) -> bool {
            self.by_chunk.is_empty()
        }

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
            let mut allowance = i32::MAX;
            for &owner in owners {
                let Some(counts) = self.counts.get(owner) else {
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

        fn record_existing(&mut self, owner: usize, category: MobCategory) {
            let Some(category) = category_index(category) else {
                return;
            };
            if let Some(counts) = self.counts.get_mut(owner) {
                counts[category] = counts[category].saturating_add(1);
            }
        }

        fn record_spawn(&mut self, chunk: ChunkPos, category: MobCategory) {
            let Some(category) = category_index(category) else {
                return;
            };
            let owners = self.by_chunk.get(&chunk).cloned().unwrap_or_default();
            for owner in owners {
                self.counts[owner][category] = self.counts[owner][category].saturating_add(1);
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

    /// A small deterministic generator for the random drive below.
    struct TickRng(u64);

    impl TickRng {
        fn next(&mut self) -> u64 {
            let mut value = self.0;
            value ^= value >> 12;
            value ^= value << 25;
            value ^= value >> 27;
            self.0 = value;
            value.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, bound: u64) -> u64 {
            if bound == 0 { 0 } else { self.next() % bound }
        }

        fn index(&mut self, len: usize) -> usize {
            usize::try_from(self.below(u64::try_from(len).unwrap_or(1))).unwrap_or(0)
        }

        fn range(&mut self, lo: i32, hi: i32) -> i32 {
            let span = u64::try_from(i64::from(hi) - i64::from(lo) + 1).unwrap_or(1);
            lo + i32::try_from(self.below(span)).unwrap_or(0)
        }

        fn pick(&mut self, values: &[f64]) -> f64 {
            values[self.index(values.len())]
        }
    }

    fn chunk_of(player: &PlayerFacts) -> ChunkPos {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "the same saturating float-to-int cast the rebuild uses"
        )]
        let chunk = ChunkPos::new(
            (player.feet.x.floor() as i32) >> 4,
            (player.feet.z.floor() as i32) >> 4,
        );
        chunk
    }

    fn feet_in(rng: &mut TickRng, chunk_x: i32, chunk_z: i32) -> (f64, f64) {
        let offsets = [-0.5, 0.0, 0.5, 8.0, 15.5, 15.999];
        (
            f64::from(chunk_x * 16) + rng.pick(&offsets),
            f64::from(chunk_z * 16) + rng.pick(&offsets),
        )
    }

    fn mutate_players(rng: &mut TickRng, players: &mut Vec<PlayerFacts>) {
        for _ in 0..rng.below(4) {
            match rng.below(10) {
                // Join, occasionally with an id already present.
                0 | 1 => {
                    let id = rng.range(1, 14);
                    let present = players.iter().any(|player| player.entity_id == id);
                    if !present || rng.below(20) == 0 {
                        let chunk_x = rng.range(-10, 10);
                        let chunk_z = rng.range(-10, 10);
                        let (x, z) = feet_in(rng, chunk_x, chunk_z);
                        let mut joined = PlayerFacts::standing(id, Vec3::new(x, 64.0, z));
                        joined.spectator = rng.below(10) == 0;
                        joined.alive = rng.below(10) != 0;
                        players.push(joined);
                    }
                }
                // Leave.
                2 => {
                    if !players.is_empty() {
                        let index = rng.index(players.len());
                        players.remove(index);
                    }
                }
                // Move within or across chunks, near the old spot or anywhere.
                3 | 4 | 5 => {
                    if !players.is_empty() {
                        let index = rng.index(players.len());
                        let base = chunk_of(&players[index]);
                        let (chunk_x, chunk_z) = if rng.below(2) == 0 {
                            (base.x + rng.range(-2, 2), base.z + rng.range(-2, 2))
                        } else {
                            let chunk_x = rng.range(-10, 10);
                            let chunk_z = rng.range(-10, 10);
                            (chunk_x, chunk_z)
                        };
                        let (x, z) = feet_in(rng, chunk_x, chunk_z);
                        players[index].feet.x = x;
                        players[index].feet.z = z;
                    }
                }
                // Switch to or from spectator.
                6 => {
                    if !players.is_empty() {
                        let index = rng.index(players.len());
                        players[index].spectator = !players[index].spectator;
                    }
                }
                // Die or revive.
                7 => {
                    if !players.is_empty() {
                        let index = rng.index(players.len());
                        players[index].alive = !players[index].alive;
                    }
                }
                // Reorder the list.
                8 => {
                    if players.len() >= 2 {
                        let index = rng.index(players.len());
                        let other = (index + 1) % players.len();
                        players.swap(index, other);
                    }
                }
                // Take another player id (keeps the slot, changes the identity).
                _ => {
                    if !players.is_empty() {
                        let index = rng.index(players.len());
                        players[index].entity_id = rng.range(1, 14);
                    }
                }
            }
        }
    }

    fn drive_records(
        rng: &mut TickRng,
        candidate: &mut NearbyPlayers,
        reference: &mut ReferenceNearby,
        players: &[PlayerFacts],
        categories: &[MobCategory],
    ) {
        for _ in 0..rng.below(4) {
            let category = categories[rng.index(categories.len())];
            match rng.below(3) {
                0 => {
                    // One past the end is included: recording it must be a no-op for both.
                    let owner =
                        usize::try_from(rng.below(u64::try_from(players.len() + 2).unwrap_or(2)))
                            .unwrap_or(0);
                    candidate.record_existing(owner, category);
                    reference.record_existing(owner, category);
                }
                1 => {
                    let chunk = record_chunk(rng, players);
                    candidate.record_spawn(chunk, category);
                    reference.record_spawn(chunk, category);
                }
                _ => {
                    let chunk = record_chunk(rng, players);
                    candidate.record_backoff(chunk, category);
                    reference.record_backoff(chunk, category);
                }
            }
        }
    }

    fn record_chunk(rng: &mut TickRng, players: &[PlayerFacts]) -> ChunkPos {
        if players.is_empty() || rng.below(4) == 0 {
            ChunkPos::new(rng.range(-12, 12), rng.range(-12, 12))
        } else {
            let base = chunk_of(&players[rng.index(players.len())]);
            ChunkPos::new(base.x + rng.range(-9, 9), base.z + rng.range(-9, 9))
        }
    }

    fn probe_chunks(rng: &mut TickRng, players: &[PlayerFacts]) -> Vec<ChunkPos> {
        let mut probes = vec![
            ChunkPos::new(0, 0),
            ChunkPos::new(1000, -1000),
            ChunkPos::new(-1000, 1000),
        ];
        for player in players {
            let chunk = chunk_of(player);
            probes.push(chunk);
            probes.push(ChunkPos::new(chunk.x - 8, chunk.z - 8));
            probes.push(ChunkPos::new(chunk.x + 8, chunk.z + 8));
            probes.push(ChunkPos::new(chunk.x + 8, chunk.z));
            probes.push(ChunkPos::new(chunk.x - 9, chunk.z));
            probes.push(ChunkPos::new(chunk.x, chunk.z - 9));
        }
        for _ in 0..8 {
            probes.push(ChunkPos::new(rng.range(-20, 20), rng.range(-20, 20)));
        }
        probes
    }

    fn assert_same_tick(
        candidate: &NearbyPlayers,
        reference: &ReferenceNearby,
        probes: &[ChunkPos],
        categories: &[MobCategory],
        tick: u32,
    ) {
        assert_eq!(candidate.is_empty(), reference.is_empty(), "tick {tick}");
        assert_eq!(candidate.backoff, reference.backoff, "tick {tick}");
        assert_eq!(
            candidate.counts.borrow().as_slice(),
            reference.counts.as_slice(),
            "tick {tick}"
        );
        for &chunk in probes {
            assert_eq!(
                candidate.owners(chunk),
                reference.owners(chunk),
                "tick {tick} chunk {chunk:?}"
            );
            for &category in categories {
                assert_eq!(
                    candidate.allowance(chunk, category),
                    reference.allowance(chunk, category),
                    "tick {tick} chunk {chunk:?} category {category:?}"
                );
            }
        }
    }

    #[test]
    fn nearby_players_matches_the_reference_over_random_ticks() {
        use MobCategory as C;
        let categories = [
            C::Monster,
            C::Creature,
            C::Ambient,
            C::Axolotls,
            C::UndergroundWaterCreature,
            C::WaterCreature,
            C::WaterAmbient,
            C::Misc,
            C::Unset,
        ];
        let mut rng = TickRng(0x853c_49e6_748f_ea9b);
        let mut players: Vec<PlayerFacts> = Vec::new();
        let mut candidate = NearbyPlayers::default();
        let mut reference = ReferenceNearby::default();
        for tick in 0..6000_u32 {
            mutate_players(&mut rng, &mut players);
            candidate.rebuild(&players);
            reference.rebuild(&players);
            drive_records(
                &mut rng,
                &mut candidate,
                &mut reference,
                &players,
                &categories,
            );
            let probes = probe_chunks(&mut rng, &players);
            assert_same_tick(&candidate, &reference, &probes, &categories, tick);
        }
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
