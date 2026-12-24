//! M12 Q2: portal travel through the game loop (`game::portal`): a player and an item through
//! a nether portal (a portal built in an empty nether, an existing one found), the end portal
//! into the end with its platform, and an end gateway's exact exit.

use plank_game::blocks::families::state::with;
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_items::{ItemId, ItemStack};
use plank_ports::LevelId;
use plank_types::{BlockPos, ChunkPos, Vec3};

use super::levels::{run, saved_in, state_with_levels, three_levels};
use super::*;

fn block(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

fn portal_x() -> u16 {
    with(block("minecraft:nether_portal"), "axis", "x")
}

/// Puts a 2 by 3 nether portal along X with its corner at `corner` in `level` (flags 18, no
/// frame: nothing updates them).
fn put_portal(state: &mut ServerState, level: LevelId, corner: BlockPos) {
    state.in_level(level, false, |state| {
        let mut world = state.level_blocks();
        for x in 0..2 {
            for y in 0..3 {
                let pos = BlockPos::new(corner.x + x, corner.y + y, corner.z);
                world.set_block_default(pos, portal_x(), UpdateFlags(18));
            }
        }
    });
}

/// A cow compound at the portal spot (5, −59.5, 4.5), leashed to `holder`.
fn leashed_cow(holder: u128, own: u128) -> plank_nbt::Compound {
    use plank_nbt::{Compound, Tag};

    Compound::new()
        .with("id", "minecraft:cow")
        .with(
            "Pos",
            Tag::List(vec![Tag::Double(5.0), Tag::Double(-59.5), Tag::Double(4.5)]),
        )
        .with("UUID", plank_game::entity::item::uuid_tag(own))
        .with(
            "leash",
            Compound::new().with("UUID", plank_game::entity::item::uuid_tag(holder)),
        )
}

fn add_leashed_cow(state: &mut ServerState, compound: &plank_nbt::Compound) -> i32 {
    use plank_game::entity::nbt::{Decoded, decode};

    let Decoded::Record(record) = decode(compound) else {
        panic!("a cow decodes");
    };
    let mut added = Vec::new();
    state
        .add_with_passengers(*record, None, &mut added)
        .expect("the cow is added")
}

/// The leash holders of the cows of `level`, `None` for an unleashed cow.
fn cows_with_leash(
    state: &mut ServerState,
    level: LevelId,
) -> Vec<Option<plank_game::entity::leash::Holder>> {
    use plank_game::entity::leash::LeashData;
    use plank_game::entity::{EntityKind, types};

    state
        .in_level(level, false, |state| {
            let cow_type = types::type_id("minecraft:cow").unwrap();
            state
                .block_changes
                .context
                .entities
                .iter()
                .filter(|e| e.base.type_id == cow_type)
                .map(|e| match &e.kind {
                    EntityKind::Mob(mob) => mob.mob.leash.as_ref().and_then(LeashData::holder),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn items_in(state: &mut ServerState, level: LevelId) -> usize {
    use plank_game::entity::types;

    state
        .in_level(level, false, |state| {
            let item_type = types::type_id("minecraft:item").unwrap();
            state
                .block_changes
                .context
                .entities
                .iter()
                .filter(|e| e.base.type_id == item_type)
                .count()
        })
        .unwrap_or(0)
}

/// Alex in the overworld at (0.5, −60, 0.5) with the default nether portal delay at 0.
fn alex_in_overworld(
    others: &[LevelId],
) -> (
    ServerState,
    Arc<plank_ports::testing::MemoryStorage>,
    Channel,
) {
    let (state, storage, rx, _) = alex_recorded(others);
    (state, storage, rx)
}

/// [`alex_in_overworld`] with Alex's packets.
fn alex_recorded(
    others: &[LevelId],
) -> (
    ServerState,
    Arc<plank_ports::testing::MemoryStorage>,
    Channel,
    Recorder,
) {
    let (mut state, storage, rx) = state_with_levels(three_levels(), others);
    storage.script_player(uuid_of("Alex"), saved_in(1));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 8);
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: plank_protocol::packets::play::Serverbound::PlayerLoaded(
                plank_protocol::packets::play::PlayerLoaded,
            ),
        },
        Instant::now(),
    );
    state.console_command("gamerule players_nether_portal_default_delay 0");
    (state, storage, rx, alex)
}

/// Alex confirms the last teleport sent to him (`accept_teleportation`), which ends a change
/// of level.
fn confirm_last_teleport(state: &mut ServerState, alex: &Recorder) {
    use plank_protocol::packets::play::{AcceptTeleportation, PlayerPosition};
    let teleport = super::dimension::all::<PlayerPosition>(alex).pop().unwrap();
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: plank_protocol::packets::play::Serverbound::AcceptTeleportation(
                AcceptTeleportation {
                    teleport_id: teleport.teleport_id,
                    x: teleport.x,
                    y: teleport.y,
                    z: teleport.z,
                    yaw: teleport.yaw,
                    pitch: teleport.pitch,
                },
            ),
        },
        Instant::now(),
    );
}

/// M12 Q3: the portal cooldown holds while the player changes level (`isChangingDimension`)
/// and counts down once the client confirms the arrival's teleport.
#[test]
fn the_cooldown_holds_until_the_arrival_is_confirmed() {
    let (mut state, storage, rx, alex) = alex_recorded(&[LevelId::NETHER]);
    put_portal(&mut state, LevelId::OVERWORLD, BlockPos::new(0, -60, 0));
    for _ in 0..40 {
        run(&mut state, &storage, &rx, 1);
        if state.player_level(1) == Some(LevelId::NETHER) {
            break;
        }
    }
    assert_eq!(state.player_level(1), Some(LevelId::NETHER));
    assert!(state.players[&1].is_changing_level());
    let cooldown = |state: &mut ServerState| *state.players.get_mut(&1).unwrap().portal_state().0;
    let held = cooldown(&mut state);
    assert!(held > 0, "the fired portal set the cooldown");
    // Alex stands in the arrival portal: each tick restarts the cooldown at 10 anyway, so step
    // out of it first.
    state.console_command("tp Alex 20.5 80 20.5");
    run(&mut state, &storage, &rx, 3);
    assert_eq!(cooldown(&mut state), held, "held while changing level");
    confirm_last_teleport(&mut state, &alex);
    assert!(!state.players[&1].is_changing_level());
    run(&mut state, &storage, &rx, 3);
    assert_eq!(cooldown(&mut state), held - 3);
}

/// In an empty nether nothing can host a frame: the portal is built at the scaled position
/// clamped to y 70, on an obsidian floor, and the player arrives in it at its place in the
/// entry portal.
#[test]
fn a_player_crosses_and_a_portal_is_built() {
    let (mut state, storage, rx) = alex_in_overworld(&[LevelId::NETHER]);
    put_portal(&mut state, LevelId::OVERWORLD, BlockPos::new(0, -60, 0));
    for _ in 0..40 {
        run(&mut state, &storage, &rx, 1);
        if state.player_level(1) == Some(LevelId::NETHER) {
            break;
        }
    }
    assert_eq!(state.player_level(1), Some(LevelId::NETHER));
    let pos = state.players[&1].pos();
    assert!(
        (pos.x + 0.5).abs() < 1e-9 && (pos.y - 70.0).abs() < 1e-9 && (pos.z - 0.5).abs() < 1e-9,
        "{pos:?}"
    );
    let obsidian = block("minecraft:obsidian");
    let blocks = state
        .in_level(LevelId::NETHER, false, |state| {
            let world = state.level_blocks();
            [
                world.state(BlockPos::new(-1, 70, 0)),
                world.state(BlockPos::new(0, 72, 0)),
                world.state(BlockPos::new(-2, 70, 0)),
                world.state(BlockPos::new(1, 73, 0)),
                world.state(BlockPos::new(-1, 69, 1)),
                world.state(BlockPos::new(0, 69, -1)),
            ]
        })
        .unwrap();
    assert_eq!(
        blocks,
        [
            portal_x(),
            portal_x(),
            obsidian,
            obsidian,
            obsidian,
            obsidian
        ]
    );
    // The index knows the new portal and a portal ticket holds it.
    let found = state
        .in_level(LevelId::NETHER, false, |state| {
            state
                .world
                .chunks
                .portals
                .in_square(BlockPos::new(0, 70, 0), 16)
        })
        .unwrap();
    assert_eq!(found.len(), 6);
    assert!(
        state
            .level_world(LevelId::NETHER)
            .unwrap()
            .chunks
            .portal_ticket_left(ChunkPos::new(-1, 0))
            .is_some()
    );
}

/// An existing portal within 16 blocks of the scaled position is used, not a new one.
#[test]
fn a_player_arrives_in_an_existing_portal() {
    let (mut state, storage, rx) = alex_in_overworld(&[LevelId::NETHER]);
    // Make the nether's chunks exist, then put a portal 5 blocks east of the target.
    state.in_level(LevelId::NETHER, false, |state| {
        state.world.chunks.add_portal_ticket(ChunkPos::new(0, 0));
    });
    run(&mut state, &storage, &rx, 4);
    put_portal(&mut state, LevelId::NETHER, BlockPos::new(5, 40, 0));
    // Paper searches only the sections within 16 blocks of the scaled y: Alex enters at y 40.
    state.in_level(LevelId::OVERWORLD, false, |state| {
        let mut world = state.level_blocks();
        for x in 0..2 {
            world.set_block_default(
                BlockPos::new(x, 39, 0),
                block("minecraft:stone"),
                UpdateFlags(18),
            );
        }
    });
    state.console_command("tp Alex 0.5 40 0.5");
    put_portal(&mut state, LevelId::OVERWORLD, BlockPos::new(0, 40, 0));
    for _ in 0..40 {
        run(&mut state, &storage, &rx, 1);
        if state.player_level(1) == Some(LevelId::NETHER) {
            break;
        }
    }
    assert_eq!(state.player_level(1), Some(LevelId::NETHER));
    let pos = state.players[&1].pos();
    assert!(
        (pos.x - 5.5).abs() < 1e-9 && (pos.y - 40.0).abs() < 1e-9 && (pos.z - 0.5).abs() < 1e-9,
        "{pos:?}"
    );
    let built = state
        .in_level(LevelId::NETHER, false, |state| {
            state.level_blocks().state(BlockPos::new(-1, 70, 0))
        })
        .unwrap();
    assert_eq!(built, 0, "no portal was built");
}

/// The search-radius arithmetic itself (Paper's patch: the destination's configured
/// radius, divided by its coordinate scale only into the nether and only with scaling).
#[test]
fn portal_search_radius_math() {
    use crate::game::portal::portal_search_radius;
    assert_eq!(portal_search_radius(128, true, true, 8.0), 16);
    assert_eq!(portal_search_radius(128, false, true, 8.0), 128);
    assert_eq!(portal_search_radius(128, true, false, 1.0), 128);
    assert_eq!(portal_search_radius(100, true, true, 8.0), 12);
    assert_eq!(portal_search_radius(0, true, true, 8.0), 0);
}

/// Paper's `environment.portal-search-radius` (128) with
/// `portal-search-vanilla-dimension-scaling` off: an existing nether portal 20 blocks from
/// the scaled point is found on the way in, where the divided-by-8 radius (16) would miss
/// it and build another. With scaling on (the default) the same portal is used only inside
/// 16 blocks.
#[test]
fn portal_search_radius_and_scaling_come_from_the_settings() {
    let (mut state, storage, rx) = alex_in_overworld(&[LevelId::NETHER]);
    Arc::make_mut(&mut state.settings).portal_search_vanilla_dimension_scaling = false;
    state.in_level(LevelId::NETHER, false, |state| {
        state.world.chunks.add_portal_ticket(ChunkPos::new(0, 0));
        state.world.chunks.add_portal_ticket(ChunkPos::new(1, 0));
    });
    run(&mut state, &storage, &rx, 4);
    put_portal(&mut state, LevelId::NETHER, BlockPos::new(20, 40, 0));
    state.in_level(LevelId::OVERWORLD, false, |state| {
        let mut world = state.level_blocks();
        for x in 0..2 {
            world.set_block_default(
                BlockPos::new(x, 39, 0),
                block("minecraft:stone"),
                UpdateFlags(18),
            );
        }
    });
    state.console_command("tp Alex 0.5 40 0.5");
    put_portal(&mut state, LevelId::OVERWORLD, BlockPos::new(0, 40, 0));
    for _ in 0..60 {
        run(&mut state, &storage, &rx, 1);
        if state.player_level(1) == Some(LevelId::NETHER) {
            break;
        }
    }
    assert_eq!(state.player_level(1), Some(LevelId::NETHER));
    let pos = state.players[&1].pos();
    assert!(
        (pos.x - 20.5).abs() < 1e-9 && (pos.y - 40.0).abs() < 1e-9 && (pos.z - 0.5).abs() < 1e-9,
        "the distant existing portal is used: {pos:?}"
    );
}

/// Paper's `environment.portal-create-radius`: with the spiral widened to 40 the built
/// portal stands on the only floor there is, 20 blocks east of the scaled point; the
/// default radius of 16 cannot reach it and would take the floating fallback instead.
#[test]
fn portal_create_radius_comes_from_the_settings() {
    let (mut state, storage, rx) = alex_in_overworld(&[LevelId::NETHER]);
    Arc::make_mut(&mut state.settings).portal_create_radius = 40;
    state.in_level(LevelId::NETHER, false, |state| {
        for chunk in [
            ChunkPos::new(0, 0),
            ChunkPos::new(1, 0),
            ChunkPos::new(2, 0),
        ] {
            state.world.chunks.add_portal_ticket(chunk);
        }
    });
    run(&mut state, &storage, &rx, 8);
    state.in_level(LevelId::NETHER, false, |state| {
        let mut world = state.level_blocks();
        for x in 20..=36 {
            for z in -4..=4 {
                for y in 38..=39 {
                    world.set_block_default(
                        BlockPos::new(x, y, z),
                        block("minecraft:stone"),
                        UpdateFlags(18),
                    );
                }
            }
        }
    });
    state.in_level(LevelId::OVERWORLD, false, |state| {
        let mut world = state.level_blocks();
        for x in 0..2 {
            world.set_block_default(
                BlockPos::new(x, 39, 0),
                block("minecraft:stone"),
                UpdateFlags(18),
            );
        }
    });
    state.console_command("tp Alex 0.5 40 0.5");
    put_portal(&mut state, LevelId::OVERWORLD, BlockPos::new(0, 40, 0));
    for _ in 0..80 {
        run(&mut state, &storage, &rx, 1);
        if state.player_level(1) == Some(LevelId::NETHER) {
            break;
        }
    }
    assert_eq!(state.player_level(1), Some(LevelId::NETHER));
    let pos = state.players[&1].pos();
    assert!(
        (pos.y - 40.0).abs() < 1e-9 && pos.x > 18.0,
        "the portal was built on the distant floor: {pos:?}"
    );
}

/// The `allow_entering_nether_using_portals` rule (`ServerLevel.isAllowedToEnterPortal`): off,
/// a fired nether portal does not take the player to the nether, the traveller stays.
#[test]
fn the_allow_entering_nether_rule_guards_a_nether_portal() {
    let (mut state, storage, rx) = alex_in_overworld(&[LevelId::NETHER]);
    state.console_command("gamerule allow_entering_nether_using_portals false");
    put_portal(&mut state, LevelId::OVERWORLD, BlockPos::new(0, -60, 0));
    for _ in 0..40 {
        run(&mut state, &storage, &rx, 1);
    }
    assert_eq!(state.player_level(1), Some(LevelId::OVERWORLD));
}

/// An item inside a nether portal is copied into the nether (a new record there, the old one
/// removed as `CHANGED_DIMENSION`).
#[test]
fn an_item_crosses_a_nether_portal() {
    let (mut state, storage, rx) = alex_in_overworld(&[LevelId::NETHER]);
    put_portal(&mut state, LevelId::OVERWORLD, BlockPos::new(4, -60, 4));
    let stack = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 3);
    let spec = plank_game::entity::item::SpawnSpec {
        pos: [5.0, -59.5, 4.5],
        motion: [0.0; 3],
        pickup_delay: 40,
        thrower: None,
    };
    let id = state.spawn_item(stack, &spec).unwrap();
    for _ in 0..40 {
        run(&mut state, &storage, &rx, 1);
        if state.block_changes.context.entities.get(id).is_none() {
            break;
        }
    }
    assert!(state.block_changes.context.entities.get(id).is_none());
    run(&mut state, &storage, &rx, 1);
    let items = state
        .in_level(LevelId::NETHER, false, |state| {
            state
                .block_changes
                .context
                .entities
                .iter()
                .map(|e| (e.base.pos, e.base.portal_cooldown))
                .collect::<Vec<_>>()
        })
        .unwrap();
    assert_eq!(items.len(), 1, "{items:?}");
    assert!(items[0].1 > 0, "the copy keeps its cooldown");
}

/// A TNT inside a nether portal is copied into the nether with `usedPortal` set
/// (`PrimedTnt.teleport`), which its later explosion reads; the flag is not saved.
#[test]
fn a_tnt_crosses_a_nether_portal_used_portal() {
    use plank_game::entity::tnt::{PrimedTnt, tnt_block};
    use plank_game::entity::{Entity, EntityBase, EntityKind, types};
    let (mut state, storage, rx) = alex_in_overworld(&[LevelId::NETHER]);
    put_portal(&mut state, LevelId::OVERWORLD, BlockPos::new(4, -60, 4));
    let type_id = types::type_id("minecraft:tnt").unwrap();
    let info = types::info(type_id).unwrap();
    let base = EntityBase::new(
        0,
        0,
        type_id,
        Vec3::new(5.0, -59.5, 4.5),
        info.width,
        info.height,
    );
    let id = state.add_store_entity(Entity {
        base,
        kind: EntityKind::PrimedTnt(PrimedTnt::new(tnt_block(), None)),
    });
    for _ in 0..60 {
        run(&mut state, &storage, &rx, 1);
        if state.block_changes.context.entities.get(id).is_none() {
            break;
        }
    }
    assert!(state.block_changes.context.entities.get(id).is_none());
    run(&mut state, &storage, &rx, 1);
    let used: Vec<bool> = state
        .in_level(LevelId::NETHER, false, |state| {
            state
                .block_changes
                .context
                .entities
                .iter()
                .filter_map(|e| match &e.kind {
                    EntityKind::PrimedTnt(tnt) => Some(tnt.used_portal),
                    _ => None,
                })
                .collect()
        })
        .unwrap();
    assert_eq!(used, vec![true]);
}

/// A non-player leaving the End through its portal arrives at the world spawn column at
/// the first free height (official 26.3 and 26.4 `EndPortalBlock.getPortalDestination` →
/// `Entity.adjustSpawnLocation`: the highest motion-blocking block's Y plus one, which is
/// the heightmap's first available Y): with stone top at −61 the item appears at −60, not
/// one block higher.
#[test]
fn a_non_player_leaving_the_end_arrives_at_the_spawn_height() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::END]);
    // Alex in the End keeps the portal's chunk loaded and ticking.
    let mut stored = stored_player();
    stored.pos = Some([110.5, 60.0, 0.5]);
    stored.world_uuid = Some(Uuid::from_u128(super::levels::END_UUID));
    storage.script_player(uuid_of("Alex"), loaded(stored));
    join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 8);
    assert_eq!(state.player_level(1), Some(LevelId::END));
    // Load the spawn chunk first (a ticket holds it), then put the stone whose top the
    // spawn column's heightmap reads.
    state.in_level(LevelId::OVERWORLD, false, |state| {
        state.world.chunks.add_portal_ticket(ChunkPos::new(0, 0));
    });
    run(&mut state, &storage, &rx, 8);
    state.in_level(LevelId::OVERWORLD, false, |state| {
        state.world.chunks.add_portal_ticket(ChunkPos::new(0, 0));
        state.level_blocks().set_block_default(
            BlockPos::new(0, -61, 0),
            block("minecraft:stone"),
            UpdateFlags(18),
        );
    });
    state.in_level(LevelId::END, false, |state| {
        state.level_blocks().set_block_default(
            BlockPos::new(100, 49, 0),
            block("minecraft:end_portal"),
            UpdateFlags(18),
        );
        let stack = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 1);
        let spec = plank_game::entity::item::SpawnSpec {
            pos: [100.5, 49.5, 0.5],
            motion: [0.0; 3],
            pickup_delay: 40,
            thrower: None,
        };
        state.spawn_item(stack, &spec).unwrap();
    });
    let mut arrived = None;
    for _ in 0..60 {
        run(&mut state, &storage, &rx, 1);
        arrived = state
            .in_level(LevelId::OVERWORLD, false, |state| {
                state
                    .block_changes
                    .context
                    .entities
                    .iter()
                    .map(|e| e.base.pos)
                    .collect::<Vec<Vec3>>()
            })
            .unwrap_or_default()
            .into_iter()
            .next();
        if arrived.is_some() {
            break;
        }
    }
    assert_eq!(arrived, Some(Vec3::new(0.5, -60.0, 0.5)));
}

/// M12 Q3: an ender pearl crosses a nether portal (keeping its owner), and its hit in the
/// nether brings its owner over from the overworld with, the pearl being on portal cooldown
/// inside the arrival portal, the owner's portal cooldown.
#[test]
fn a_pearl_crosses_and_brings_its_owner() {
    use plank_game::entity::projectile::Projectile;
    use plank_game::entity::{Entity, EntityBase, EntityKind, types};
    let (mut state, storage, rx) = alex_in_overworld(&[LevelId::NETHER]);
    put_portal(&mut state, LevelId::OVERWORLD, BlockPos::new(4, -60, 4));
    let type_id = types::type_id("minecraft:ender_pearl").unwrap();
    let info = types::info(type_id).unwrap();
    let base = EntityBase::new(
        0,
        0,
        type_id,
        Vec3::new(5.0, -59.5, 4.5),
        info.width,
        info.height,
    );
    let mut projectile = Projectile::for_type("minecraft:ender_pearl").unwrap();
    projectile.common.owner = Some(uuid_of("Alex").as_u128());
    let id = state.add_store_entity(Entity {
        base,
        kind: EntityKind::Projectile(Box::new(projectile)),
    });
    for _ in 0..60 {
        run(&mut state, &storage, &rx, 1);
        if state.player_level(1) == Some(LevelId::NETHER) {
            break;
        }
    }
    assert!(state.block_changes.context.entities.get(id).is_none());
    assert_eq!(
        state.player_level(1),
        Some(LevelId::NETHER),
        "the owner followed"
    );
    let player = state.players.get_mut(&1).unwrap();
    // Paper restarts the client's load window on the change of level, so the pearl's damage
    // is refused (`isInvulnerableTo`: the client has not loaded).
    assert_eq!(player.living().health, 20.0);
    assert_eq!(
        *player.portal_state().0,
        10,
        "the pearl's cooldown passed on"
    );
    let pearls = state
        .in_level(LevelId::NETHER, false, |state| {
            state.block_changes.context.entities.iter().count()
        })
        .unwrap();
    assert_eq!(pearls, 0, "the pearl is gone after its hit");
}

/// An end portal takes a player to (100.5, 49, 0.5) in the end, on a fresh obsidian platform.
#[test]
fn the_end_portal_builds_the_platform() {
    let (mut state, storage, rx) = alex_in_overworld(&[LevelId::NETHER, LevelId::END]);
    state.in_level(LevelId::OVERWORLD, false, |state| {
        let mut world = state.level_blocks();
        world.set_block_default(
            BlockPos::new(0, -60, 0),
            block("minecraft:end_portal"),
            UpdateFlags(18),
        );
    });
    for _ in 0..40 {
        run(&mut state, &storage, &rx, 1);
        if state.player_level(1) == Some(LevelId::END) {
            break;
        }
    }
    assert_eq!(state.player_level(1), Some(LevelId::END));
    let player = &state.players[&1];
    assert_eq!(player.pos(), Vec3::new(100.5, 49.0, 0.5));
    assert_eq!(player.yaw(), 90.0);
    let floor = state
        .in_level(LevelId::END, false, |state| {
            let world = state.level_blocks();
            (-2..=2)
                .flat_map(|dx| (-2..=2).map(move |dz| (dx, dz)))
                .all(|(dx, dz)| {
                    world.state(BlockPos::new(100 + dx, 48, dz)) == block("minecraft:obsidian")
                })
        })
        .unwrap();
    assert!(floor);
}

/// 26.4 `EndPortalBlock.getPortalDestination` builds no platform for a spectator; 26.3
/// does. A spectator touches no block, so the mode changes after the portal was touched.
#[test]
fn only_26_3_rebuilds_the_end_platform_for_a_spectator() {
    use plank_data::GameVersion;
    use plank_game::fire::portal::process::PortalKind;

    for (version, rebuilt) in [(GameVersion::V26_3, true), (GameVersion::V26_4, false)] {
        plank_data::game_data::with_version(version, || {
            let (mut state, storage, rx) = alex_in_overworld(&[LevelId::NETHER, LevelId::END]);
            let built = BlockPos::new(101, 49, 0);
            state.in_level(LevelId::END, false, |state| {
                state.world.chunks.add_portal_ticket(built.chunk());
            });
            run(&mut state, &storage, &rx, 8);
            state.in_level(LevelId::END, false, |state| {
                state.level_blocks().set_block_default(
                    built,
                    block("minecraft:stone"),
                    UpdateFlags(18),
                );
            });
            assert!(state.set_player_game_mode(1, plank_types::GameMode::Spectator));
            state.mark_player_portals(1, &[(PortalKind::End, BlockPos::new(0, -60, 0))]);
            for _ in 0..40 {
                run(&mut state, &storage, &rx, 1);
                if state.player_level(1) == Some(LevelId::END) {
                    break;
                }
            }
            assert_eq!(state.player_level(1), Some(LevelId::END), "{version}");
            let left = state
                .in_level(LevelId::END, false, |state| {
                    state.level_blocks().state(built)
                })
                .unwrap();
            assert_eq!(left != block("minecraft:stone"), rebuilt, "{version}");
        });
    }
}

/// M12 Q3: the first exit through the end portal shows the credits (`game_event` 4) and takes
/// the player out of the end until the client asks to respawn; the respawn keeps everything
/// and goes to the respawn point. Later exits travel at once.
#[test]
fn the_first_end_exit_shows_the_credits() {
    use plank_protocol::packets::play::{ClientCommand, ClientCommandAction, GameEvent, Respawn};
    let (mut state, storage, rx, alex) = alex_recorded(&[LevelId::NETHER, LevelId::END]);
    let end_portal = block("minecraft:end_portal");
    let set = |state: &mut ServerState, level, pos, block| {
        state.in_level(level, false, |state| {
            state
                .level_blocks()
                .set_block_default(pos, block, UpdateFlags(18));
        });
    };
    set(
        &mut state,
        LevelId::OVERWORLD,
        BlockPos::new(0, -60, 0),
        end_portal,
    );
    for _ in 0..40 {
        run(&mut state, &storage, &rx, 1);
        if state.player_level(1) == Some(LevelId::END) {
            break;
        }
    }
    assert_eq!(state.player_level(1), Some(LevelId::END));
    set(&mut state, LevelId::OVERWORLD, BlockPos::new(0, -60, 0), 0);
    assert!(!state.players[&1].seen_credits());
    super::dimension::clear(&alex);
    // The end portal under Alex's feet on the platform.
    set(
        &mut state,
        LevelId::END,
        BlockPos::new(100, 49, 0),
        end_portal,
    );
    run(&mut state, &storage, &rx, 3);
    let player = &state.players[&1];
    assert!(player.won_game() && player.seen_credits());
    assert_eq!(
        state.player_level(1),
        Some(LevelId::END),
        "waits for the client"
    );
    let events = super::dimension::all::<GameEvent>(&alex);
    assert_eq!(events.iter().filter(|e| e.event == 4).count(), 1);
    assert!(super::dimension::all::<Respawn>(&alex).is_empty());
    // The client asks to respawn after the credits: alive, so not a death respawn.
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: plank_protocol::packets::play::Serverbound::ClientCommand(ClientCommand {
                action: ClientCommandAction::PerformRespawn,
            }),
        },
        Instant::now(),
    );
    assert_eq!(state.player_level(1), Some(LevelId::OVERWORLD));
    assert!(!state.players[&1].won_game());
    let respawns = super::dimension::all::<Respawn>(&alex);
    assert_eq!(respawns.len(), 1);
    assert_eq!(respawns[0].data_to_keep, 1);
    // A second exit travels at once, without the credits.
    state.change_level(
        1,
        crate::game::player::LevelTransition::new(
            LevelId::END,
            Vec3::new(100.5, 49.0, 0.5),
            0.0,
            0.0,
        ),
    );
    confirm_last_teleport(&mut state, &alex);
    // Standing in a portal on cooldown only restarts the cooldown: start without one.
    *state.players.get_mut(&1).unwrap().portal_state().0 = 0;
    super::dimension::clear(&alex);
    for _ in 0..40 {
        run(&mut state, &storage, &rx, 1);
        if state.player_level(1) == Some(LevelId::OVERWORLD) {
            break;
        }
    }
    assert_eq!(state.player_level(1), Some(LevelId::OVERWORLD));
    assert!(!state.players[&1].won_game());
    assert!(
        super::dimension::all::<GameEvent>(&alex)
            .iter()
            .all(|e| e.event != 4)
    );
    let saved = state.players[&1].save_request(None).unwrap().raw.unwrap();
    assert_eq!(saved.boolean("seenCredits"), Some(true));
}

/// Paper's `misc.disable-end-credits`: the first exit from the End marks the credits seen
/// and travels at once — no credits screen (`game_event` 4), no waiting for the client's
/// respawn request.
#[test]
fn disabled_end_credits_skip_the_credits_screen() {
    use plank_protocol::packets::play::GameEvent;

    let (mut state, storage, rx, alex) = alex_recorded(&[LevelId::NETHER, LevelId::END]);
    Arc::make_mut(&mut state.settings).disable_end_credits = true;
    let end_portal = block("minecraft:end_portal");
    let set = |state: &mut ServerState, level, pos, block| {
        state.in_level(level, false, |state| {
            state
                .level_blocks()
                .set_block_default(pos, block, UpdateFlags(18));
        });
    };
    set(
        &mut state,
        LevelId::OVERWORLD,
        BlockPos::new(0, -60, 0),
        end_portal,
    );
    for _ in 0..40 {
        run(&mut state, &storage, &rx, 1);
        if state.player_level(1) == Some(LevelId::END) {
            break;
        }
    }
    assert_eq!(state.player_level(1), Some(LevelId::END));
    set(&mut state, LevelId::OVERWORLD, BlockPos::new(0, -60, 0), 0);
    assert!(!state.players[&1].seen_credits());
    // Confirm the arrival (the portal cooldown then runs out before the exit).
    confirm_last_teleport(&mut state, &alex);
    run(&mut state, &storage, &rx, 12);
    super::dimension::clear(&alex);
    // The end portal under Alex's feet on the platform.
    set(
        &mut state,
        LevelId::END,
        BlockPos::new(100, 49, 0),
        end_portal,
    );
    for _ in 0..40 {
        run(&mut state, &storage, &rx, 1);
        if state.player_level(1) == Some(LevelId::OVERWORLD) {
            break;
        }
    }
    assert_eq!(
        state.player_level(1),
        Some(LevelId::OVERWORLD),
        "travelled out at once"
    );
    let player = &state.players[&1];
    assert!(
        player.seen_credits(),
        "marked seen, as Paper sets seenCredits"
    );
    assert!(!player.won_game(), "no credits screen");
    assert!(
        super::dimension::all::<GameEvent>(&alex)
            .iter()
            .all(|e| e.event != 4),
        "no WIN_GAME game event"
    );
}

/// A gateway with an exact exit sends the player there in the same level.
#[test]
fn an_end_gateway_with_an_exact_exit() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::END]);
    let mut stored = stored_player();
    stored.pos = Some([0.5, 64.0, 0.5]);
    stored.world_uuid = Some(Uuid::from_u128(super::levels::END_UUID));
    storage.script_player(uuid_of("Alex"), loaded(stored));
    join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 8);
    assert_eq!(state.player_level(1), Some(LevelId::END));
    let exit = BlockPos::new(20, 70, -10);
    state.in_level(LevelId::END, false, |state| {
        let mut world = state.level_blocks();
        let gateway = BlockPos::new(0, 64, 0);
        world.set_block_default(gateway, block("minecraft:end_gateway"), UpdateFlags::ALL);
        plank_game::fire::portal::end::set_exit(&mut world, gateway, exit, true);
        // Past the spawn phase and the first beam, so the gateway is not cooling down.
        if let Some(entity) = world.block_entity_mut(gateway) {
            entity.nbt.insert("Age", 300i64);
        }
    });
    for _ in 0..20 {
        run(&mut state, &storage, &rx, 1);
        if state.players[&1].pos() != Vec3::new(0.5, 64.0, 0.5) {
            break;
        }
    }
    assert_eq!(state.player_level(1), Some(LevelId::END));
    assert_eq!(state.players[&1].pos(), Vec3::new(20.5, 70.0, -9.5));
}

/// A pearl thrown into an end gateway crosses it (an exact exit) and, when it lands, brings
/// its owner: the gateway's teleport of the pearl and then the owner's.
#[test]
fn a_pearl_crosses_a_gateway_and_brings_its_owner() {
    use plank_game::entity::projectile::Projectile;
    use plank_game::entity::{Entity, EntityBase, EntityKind, types};

    let (mut state, storage, rx) = alex_in_overworld(&[LevelId::END]);
    let exit = BlockPos::new(20, -59, -10);
    let type_id = types::type_id("minecraft:ender_pearl").unwrap();
    let info = types::info(type_id).unwrap();
    let mut projectile = Projectile::for_type("minecraft:ender_pearl").unwrap();
    projectile.common.owner = Some(uuid_of("Alex").as_u128());
    let gateway = BlockPos::new(5, -60, 0);
    {
        let mut world = state.level_blocks();
        world.set_block_default(gateway, block("minecraft:end_gateway"), UpdateFlags::ALL);
        for x in 19..=21 {
            for z in -11..=-9 {
                world.set_block_default(
                    BlockPos::new(x, -60, z),
                    block("minecraft:stone"),
                    UpdateFlags::ALL,
                );
            }
        }
        plank_game::fire::portal::end::set_exit(&mut world, gateway, exit, true);
        if let Some(entity) = world.block_entity_mut(gateway) {
            entity.nbt.insert("Age", 300i64);
        }
    }
    let id = state.add_store_entity(Entity {
        base: EntityBase::new(
            0,
            0,
            type_id,
            Vec3::new(5.5, -59.5, 0.5),
            info.width,
            info.height,
        ),
        kind: EntityKind::Projectile(Box::new(projectile)),
    });
    // The pearl leaves for the exit; the owner follows once it lands there.
    let mut arrived = false;
    for _ in 0..40 {
        run(&mut state, &storage, &rx, 1);
        let pos = state.players[&1].pos();
        if (pos.x - 20.5).abs() < 1.5 && (pos.z + 9.5).abs() < 1.5 {
            arrived = true;
            break;
        }
    }
    assert!(arrived, "the owner followed: {:?}", state.players[&1].pos());
    assert!(
        state.block_changes.context.entities.get(id).is_none(),
        "the pearl is gone after its hit"
    );
}

/// A boat loaded with a rider crossing a nether portal: the copy itself carries no rider
/// list (vanilla ejects the riders before copying, so the stored list of the source record
/// must not be copied with the vehicle and materialize as an extra entity there), and the
/// ejected rider then crosses as its own arrival and rides the new boat again (vanilla's
/// `teleportCrossDimension`), exactly once.
#[test]
fn a_vehicle_crossing_a_portal_carries_no_rider_list() {
    use plank_game::entity::nbt::{Decoded, encode_root};
    use plank_game::fire::portal::process::PortalKind;
    use plank_nbt::{Compound, Tag};

    let (mut state, storage, rx) = alex_in_overworld(&[LevelId::NETHER]);
    put_portal(&mut state, LevelId::OVERWORLD, BlockPos::new(4, -60, 4));
    let pig = Compound::new()
        .with("id", "minecraft:pig")
        .with(
            "Pos",
            Tag::List(vec![Tag::Double(5.0), Tag::Double(-59.0), Tag::Double(4.5)]),
        )
        .with("UUID", Tag::IntArray(vec![7, 7, 7, 7]));
    let boat = Compound::new()
        .with("id", "minecraft:oak_boat")
        .with(
            "Pos",
            Tag::List(vec![Tag::Double(5.0), Tag::Double(-59.5), Tag::Double(4.5)]),
        )
        .with("UUID", Tag::IntArray(vec![1, 1, 1, 1]))
        .with("Passengers", Tag::List(vec![Tag::Compound(pig)]));
    let Decoded::Record(record) = plank_game::entity::nbt::decode(&boat) else {
        panic!("a boat");
    };
    let mut added = Vec::new();
    let boat_id = state
        .add_with_passengers(*record, None, &mut added)
        .expect("the boat is added");
    assert_eq!(added.len(), 2, "the loaded boat and its rider");
    state.entity_portal(boat_id, PortalKind::Nether, BlockPos::new(5, -59, 4));
    let boat_type = i32::from(plank_data::entities::entity_type_id("minecraft:oak_boat").unwrap());
    let pig_type = i32::from(plank_data::entities::entity_type_id("minecraft:pig").unwrap());
    let mut arrived = false;
    for _ in 0..40 {
        run(&mut state, &storage, &rx, 1);
        let both = state
            .in_level(LevelId::NETHER, false, |state| {
                let store = &state.block_changes.context.entities;
                store.iter().any(|e| e.base.type_id == boat_type)
                    && store.iter().any(|e| e.base.type_id == pig_type)
            })
            .unwrap_or(false);
        if both {
            arrived = true;
            break;
        }
    }
    assert!(arrived, "the boat and its rider arrived in the nether");
    let (count, boat_id, pig_id) = state
        .in_level(LevelId::NETHER, false, |state| {
            let store = &state.block_changes.context.entities;
            let boat = store.iter().find(|e| e.base.type_id == boat_type).unwrap();
            let pig = store.iter().find(|e| e.base.type_id == pig_type).unwrap();
            (store.len(), boat.base.id, pig.base.id)
        })
        .unwrap();
    assert_eq!(
        count, 2,
        "boat and rider only: no duplicate materialized from a copied rider list"
    );
    let (riders, pig_vehicle, saved_passengers) = state
        .in_level(LevelId::NETHER, false, |state| {
            let store = &state.block_changes.context.entities;
            let boat = store.get(boat_id).unwrap();
            (
                boat.base.passenger_ids.clone(),
                store.get(pig_id).unwrap().base.vehicle,
                encode_root(boat, &|id| store.get(id))
                    .and_then(|saved| saved.get("Passengers").cloned()),
            )
        })
        .unwrap();
    assert_eq!(pig_vehicle, Some(boat_id), "the rider rides the new boat");
    assert_eq!(
        riders,
        vec![pig_id],
        "the new boat lists the crossed rider exactly once"
    );
    let Some(Tag::List(saved_riders)) = saved_passengers else {
        panic!("the saved boat names its rider: {saved_passengers:?}");
    };
    assert_eq!(saved_riders.len(), 1, "saved Passengers: {saved_riders:?}");
    let Tag::Compound(saved_rider) = &saved_riders[0] else {
        panic!("a saved rider: {saved_riders:?}");
    };
    assert_eq!(
        saved_rider.get("id"),
        Some(&Tag::String("minecraft:pig".into())),
        "the saved rider is the crossed pig, not a copied list entry"
    );
}

/// While a non-player traveller's journey waits for its destination chunks, the traveller
/// does not tick in the source level: a falling item keeps its place until the copy lands,
/// instead of falling on (and possibly landing or being picked up) meanwhile.
#[test]
fn a_waiting_traveller_does_not_tick_in_the_source() {
    use plank_game::fire::portal::process::PortalKind;

    let (mut state, storage, rx) = alex_in_overworld(&[LevelId::NETHER]);
    put_portal(&mut state, LevelId::OVERWORLD, BlockPos::new(4, -60, 4));
    let stack = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 3);
    let spec = plank_game::entity::item::SpawnSpec {
        pos: [5.0, -59.5, 4.5],
        motion: [0.0, -0.3, 0.0],
        pickup_delay: 40,
        thrower: None,
    };
    let id = state.spawn_item(stack, &spec).unwrap();
    state.entity_portal(id, PortalKind::Nether, BlockPos::new(5, -59, 4));
    let spawn_pos = Vec3::new(5.0, -59.5, 4.5);
    let mut seen = Vec::new();
    for _ in 0..40 {
        run(&mut state, &storage, &rx, 1);
        match state.block_changes.context.entities.get(id) {
            Some(entity) => seen.push(entity.base.pos),
            None => break,
        }
    }
    assert!(seen.len() >= 2, "the journey waited: {seen:?}");
    assert!(
        seen.iter().all(|pos| *pos == spawn_pos),
        "the traveller held its place while waiting: {seen:?}"
    );
    let arrived = state
        .in_level(LevelId::NETHER, false, |state| {
            state.block_changes.context.entities.len()
        })
        .unwrap_or(0);
    assert_eq!(arrived, 1, "the item still crossed");
}

/// A leashed cow crossing a nether portal: when its holder is loaded in the source level
/// (Alex), the lead drops there and the cow arrives unleashed; when the holder cannot be
/// resolved, no lead drops and the copy keeps the link.
#[test]
fn a_leashed_cow_drops_its_lead_at_the_source_portal() {
    use plank_game::entity::leash::Holder;
    use plank_game::fire::portal::process::PortalKind;

    let (mut state, storage, rx) = alex_in_overworld(&[LevelId::NETHER]);
    put_portal(&mut state, LevelId::OVERWORLD, BlockPos::new(4, -60, 4));
    // Alex is loaded in the source level holding the cow: the lead drops at the portal.
    let cow1 = add_leashed_cow(
        &mut state,
        &leashed_cow(uuid_of("Alex").as_u128(), 0x1111_1111_1111_1111),
    );
    state.entity_portal(cow1, PortalKind::Nether, BlockPos::new(5, -59, 4));
    for _ in 0..40 {
        run(&mut state, &storage, &rx, 1);
        if cows_with_leash(&mut state, LevelId::NETHER).len() == 1 {
            break;
        }
    }
    assert_eq!(
        cows_with_leash(&mut state, LevelId::NETHER),
        [None],
        "the cow arrives unleashed"
    );
    assert_eq!(
        items_in(&mut state, LevelId::OVERWORLD),
        1,
        "the lead dropped in the source"
    );
    // An unresolved holder: no lead drops and the copy keeps the link. (The dropped lead
    // itself stands in the portal and crosses behind the second cow: one lead anywhere.)
    let stray = 0x7777_7777_7777_7777;
    let cow2 = add_leashed_cow(&mut state, &leashed_cow(stray, 0x2222_2222_2222_2222));
    state.entity_portal(cow2, PortalKind::Nether, BlockPos::new(5, -59, 4));
    for _ in 0..40 {
        run(&mut state, &storage, &rx, 1);
        if cows_with_leash(&mut state, LevelId::NETHER).len() == 2 {
            break;
        }
    }
    let leashes = cows_with_leash(&mut state, LevelId::NETHER);
    assert_eq!(leashes.len(), 2, "both cows arrived");
    assert!(
        leashes.contains(&Some(Holder::Entity(stray))),
        "the unresolved link was kept: {leashes:?}"
    );
    assert_eq!(
        items_in(&mut state, LevelId::OVERWORLD) + items_in(&mut state, LevelId::NETHER),
        1,
        "no second lead dropped"
    );
}

/// `ThrownEnderpearl.onInsideBlock`'s forwarding, drained by the game loop: with 26.4's
/// `reset_fall` (an end gateway is a fall-damage-resetting portal) the owner's fall distance
/// resets; without it (26.3) it stays. The owner's `enter_block` trigger runs either way.
#[test]
fn a_forwarded_gateway_resets_the_owner_fall_distance() {
    use plank_game::entity::events::EntityEvent;

    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::END]);
    let mut stored = stored_player();
    stored.pos = Some([0.5, 64.0, 0.5]);
    stored.world_uuid = Some(Uuid::from_u128(super::levels::END_UUID));
    storage.script_player(uuid_of("Alex"), loaded(stored));
    join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 8);
    let gateway = block("minecraft:end_gateway");
    state.in_level(LevelId::END, false, |state| {
        let id = state.players[&1].entity_id();
        let forward = |state: &mut ServerState, reset_fall| {
            state
                .players
                .get_mut(&1)
                .unwrap()
                .living_mut()
                .fall_distance = 5.0;
            state
                .block_changes
                .context
                .events
                .entities
                .push(EntityEvent::PlayerInsideBlock {
                    player: id,
                    state: gateway,
                    reset_fall,
                });
            state.drain_entity_events();
            state.players[&1].living().fall_distance
        };
        assert_eq!(forward(state, false), 5.0, "26.3: no reset");
        assert_eq!(forward(state, true), 0.0, "26.4: the gateway resets it");
    });
}

/// Tracking review 4: a vehicle that crosses a portal carries its passengers with it
/// (vanilla's `teleportCrossDimension` teleports each passenger as a passenger and mounts
/// it on the new vehicle), a mob rider and a player rider alike. A passenger also does not
/// start a portal journey of its own (`canUsePortal` is false for passengers), so Alex
/// arrives through the cart's journey, still riding it.
#[test]
fn a_boat_carries_its_riders_through_a_nether_portal() {
    let (mut state, storage, rx, _alex) = alex_recorded(&[LevelId::NETHER]);
    put_portal(&mut state, LevelId::OVERWORLD, BlockPos::new(0, -60, 0));
    let at = state.players[&1].pos();
    let passengers = plank_nbt::Compound::new().with(
        "Passengers",
        plank_nbt::Tag::List(vec![plank_nbt::Tag::Compound(
            plank_nbt::Compound::new().with("id", plank_nbt::Tag::String("minecraft:pig".into())),
        )]),
    );
    let cart = state
        .summon_entity("minecraft:oak_boat", at, Some(&passengers))
        .unwrap();
    let alex_id = state.players[&1].entity_id();
    {
        let (mut world, mut players) = state.entity_phase_parts();
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            alex_id,
            cart
        ));
    }
    let cart_type = i32::from(plank_data::entities::entity_type_id("minecraft:oak_boat").unwrap());
    let pig_type = i32::from(plank_data::entities::entity_type_id("minecraft:pig").unwrap());
    let in_nether = |state: &mut ServerState| {
        state
            .in_level(LevelId::NETHER, false, |state| {
                let store = &state.block_changes.context.entities;
                let cart = store.iter().find(|e| e.base.type_id == cart_type)?;
                let pig = store.iter().find(|e| e.base.type_id == pig_type)?;
                Some((
                    cart.base.id,
                    cart.base.passenger_ids.clone(),
                    pig.base.id,
                    pig.base.vehicle,
                ))
            })
            .flatten()
    };
    for _ in 0..80 {
        run(&mut state, &storage, &rx, 1);
        if state.player_level(1) == Some(LevelId::NETHER) && in_nether(&mut state).is_some() {
            break;
        }
    }
    assert_eq!(state.player_level(1), Some(LevelId::NETHER), "Alex crossed");
    let (new_cart, riders, pig, pig_vehicle) = in_nether(&mut state).expect("the cart crossed");
    assert_eq!(
        state.players[&1].vehicle(),
        Some(new_cart),
        "Alex still rides the cart that crossed"
    );
    assert!(
        riders.contains(&alex_id),
        "the new cart lists Alex as a passenger: {riders:?}"
    );
    assert_eq!(pig_vehicle, Some(new_cart), "the pig rides the new cart");
    assert!(
        riders.contains(&pig),
        "the new cart lists the pig: {riders:?}"
    );
}
