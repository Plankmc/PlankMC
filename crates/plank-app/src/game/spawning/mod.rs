//! Application-owned spawning schedule and nearby-player index (M11b design §4).
#![allow(dead_code, reason = "the seam is wired by M11b packages NP and CG")]

pub(super) mod chunk_gen;
mod custom;
mod natural;
mod nearby_players;
mod patrol;
mod phantom;

#[allow(unused_imports, reason = "the public seam is wired by package NP")]
pub(crate) use natural::SpawnScheduler;
pub(crate) use nearby_players::NearbyPlayers;

#[cfg(test)]
mod tests {
    use plank_game::world::{PlayerFacts, WorldContext};
    use plank_types::BlockPos;

    use super::super::chunks::ChunkManager;
    use super::{NearbyPlayers, SpawnScheduler};

    #[test]
    #[allow(
        clippy::type_complexity,
        reason = "the seam test pins the scheduler tick signature as written"
    )]
    fn m11b_seam_app_types_and_tick_signature() {
        let nearby = NearbyPlayers::new(&[], 10);
        assert!(nearby.is_empty());
        let _ = SpawnScheduler::default();
        let _: fn(
            &mut SpawnScheduler,
            &mut ChunkManager,
            &mut WorldContext,
            &[PlayerFacts],
            i32,
            Option<BlockPos>,
            i64,
        ) = SpawnScheduler::tick;
    }
}
