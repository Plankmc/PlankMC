//! The Docker suites of `plank-testkit` (built only with the `docker` feature): differential
//! tests against throwaway Paper servers and the long-lived reference containers, interop with
//! Java in JDK containers, and the one-off fixture staging and capture runs.
//!
//! Each file stays a module of its own, so tests are named after their file
//! (`differential_blocks::blocks_differential`). `.config/nextest.toml` puts the tests that share
//! a long-lived container in the `paper-long-lived` test group (one at a time) and the others in
//! `paper-throwaway` (two at a time); its `docker` profile selects every suite except the one-off
//! runs:
//!
//! ```text
//! cargo nextest run --workspace --features plank-testkit/docker --profile docker --run-ignored all
//! cargo nextest run -p plank-testkit --features docker --profile docker --run-ignored all \
//!     -E 'test(/^differential_recipes::/)'
//! ```

// The regular suites.
mod carryover_e2e;
mod differential;
mod differential_26_4;
mod differential_advancements;
mod differential_animals;
mod differential_block_contact;
mod differential_block_entities;
mod differential_blocks;
mod differential_blocks_items;
mod differential_boat_leads;
mod differential_books;
mod differential_bosses;
mod differential_combat;
mod differential_command_blocks;
mod differential_commands;
mod differential_conversions;
mod differential_creeper;
mod differential_custom_spawners;
mod differential_data_copy;
mod differential_death_loot;
mod differential_dimensions;
mod differential_dispensers;
mod differential_display;
mod differential_drops;
mod differential_ender_eye;
mod differential_entities;
mod differential_every_block;
mod differential_exploration_maps;
mod differential_fire;
mod differential_first_join;
mod differential_fluids;
mod differential_growth;
mod differential_hand_use;
mod differential_handler_rules;
mod differential_harm_rules;
mod differential_hostiles;
mod differential_interop;
mod differential_inventory;
mod differential_item_views;
mod differential_later_viewer;
mod differential_living;
mod differential_maps;
mod differential_mob_hits;
mod differential_mob_spear;
mod differential_mobs;
mod differential_mounts;
mod differential_multiplayer;
mod differential_online;
mod differential_paper_gates;
mod differential_pause;
mod differential_persistence;
mod differential_pets;
mod differential_plant_drops;
mod differential_play_packets;
mod differential_player_file;
mod differential_projectile_targets;
mod differential_projectiles;
mod differential_proxy;
mod differential_raids;
mod differential_rails;
mod differential_recipes;
mod differential_redstone;
mod differential_resource_pack;
mod differential_respawn;
mod differential_ritual;
mod differential_save;
mod differential_sculk;
mod differential_signed_chat;
mod differential_sleep;
mod differential_spawn_dimension;
mod differential_spawning;
mod differential_species_targets;
mod differential_statics;
mod differential_statistics;
mod differential_stored_ids;
mod differential_structure_blocks;
mod differential_swim;
mod differential_technical;
mod differential_ticks;
mod differential_trades;
mod differential_vehicles;
mod differential_villages;
mod differential_weather;
mod differential_workstations;
mod differential_world_border;
mod differential_worlds;
mod local_services;
mod paper_log;
mod paper_smoke;

// One-off staging and research runs: `#[ignore]`, outside the `docker` profile's default set.
mod fixture_pull;
mod paper_commands;
mod paper_lockstep_spike;
mod paper_m10_combat;
mod paper_m10_entities;
mod paper_m10_living;
mod paper_m10b_combat;
mod paper_m10b_projectiles;
mod paper_m11a_x0;
mod paper_m11a_x1;
mod paper_m7;
mod paper_m9;
mod paper_m9_area;
mod paper_m9_moves;
mod paper_m9b;
mod paper_m9b_redstone;
mod paper_m9b_world;
