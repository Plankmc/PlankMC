//! The in-process suites of `plank-testkit`: end-to-end tests against Plank started in this
//! process, the golden codec checks and the relighting of the fixture chunks. No Docker.
//!
//! Each file stays a module of its own, so tests are named after their file:
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^persistence_e2e::/)'
//! ```

mod biome_disk_26_4;
mod block_entities_e2e;
mod blocks_e2e;
mod bosses_e2e;
mod chat_e2e;
mod commands_e2e;
mod entities_e2e;
mod fluids_e2e;
mod golden_codec;
mod growth_e2e;
mod hostiles_e2e;
mod inventory_e2e;
mod large_contents_e2e;
mod light_relight;
mod living_e2e;
mod mobs_e2e;
mod movement_e2e;
mod multiplayer_e2e;
mod online_e2e;
mod persistence_e2e;
mod pets_e2e;
mod plank_e2e;
mod projectiles_e2e;
mod proxy_e2e;
mod redstone_e2e;
mod spawning_e2e;
mod ticks_e2e;
mod vehicles_e2e;
mod villages_e2e;
mod world_e2e;
