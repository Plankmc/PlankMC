//! The end's dragon fight (M11c2 DF): the M12 arena scan and exit portal, now the start of
//! the full fight manager in [`fight`].
//!
//! Vanilla's `EnderDragonFight` is saved data (`ender_dragon_fight`) that the end level holds
//! from the moment it loads. This module owns the saved state and the arena:
//!
//! * **Init.** The gateway list is filled with the numbers 0 to 19, shuffled with a legacy
//!   random seeded from the world seed, when the stored list is empty (a new end). The values
//!   are saved with the end level.
//! * **Players.** Every 20 ticks the players of the end that are alive and within 192 blocks
//!   of `(0, 128, 0)` are counted. While there are some, the arena (a 19 by 19 chunk square
//!   around the origin, vanilla's `DRAGON` ticket of radius 9) is kept loaded.
//! * **Scan.** Once the arena is loaded and the fight still `needs_state_scanning`, the state
//!   is scanned once: an end portal block entity in the 17 by 17 chunks around the origin
//!   means the dragon was killed before (`previously_killed`); otherwise the exit portal is
//!   searched (its block pattern, around every portal block entity and then down the column
//!   at the origin) and, when none exists, the inactive podium is built at the surface. The
//!   position is saved as `exit_portal_location`. With no dragon to adopt, `dragon_killed`
//!   ends up equal to `previously_killed`, and a world that never killed one spawns it again.
//!
//! The running fight is [`fight::EndFight`]'s: the dragon, the boss bar, the crystals, the
//! respawn ritual, the exit portal's activation, the gateways and the egg.
//!
//! The podium is placed through the game's
//! [`FeaturePlacer`](plank_game::world::features::FeaturePlacer) port, the configured
//! feature `minecraft:end_podium_inactive`, so the same code that generates terrain builds
//! it.

use plank_data::blocks::default_state;
use plank_data::registry::static_registry;
use plank_game::entity::mob::kinds::ender_dragon;
use plank_game::loot::random::{LegacyRandom, RandomSource};
use plank_game::world::BlockWorld;
use plank_ports::EndFightState;
use plank_types::{BlockPos, ChunkPos};
use plank_world::HeightmapKind;
use tracing::info;
use uuid::Uuid;

use super::ServerState;

mod fight;

pub(crate) use fight::EndFight;

/// `GATEWAY_COUNT`: the gateways of the end, numbered 0 to 19.
const GATEWAY_COUNT: i32 = 20;
/// `GATEWAY_DISTANCE`: the gateways sit on a circle of this radius.
const GATEWAY_DISTANCE: i32 = 96;
/// The gateways' Y.
const GATEWAY_Y: i32 = 75;
/// The arena's radius in chunks for the scans (`-8..=8` around the origin chunk).
const SCAN_RADIUS: i32 = 8;
/// The distance in blocks from `(0, 128, 0)` within which a player takes part in the fight.
const PLAYER_RANGE: f64 = 192.0;
/// The configured feature that builds the inactive exit portal.
const PODIUM_INACTIVE: &str = "minecraft:end_podium_inactive";
/// The configured feature that builds the active exit portal.
const PODIUM_ACTIVE: &str = "minecraft:end_podium_active";

/// The gateways 0 to 19 shuffled as `Util.shuffle` does with `RandomSource
/// .createThreadLocalInstance(seed)` (a legacy-style linear congruential random).
fn shuffled_gateways(seed: i64) -> Vec<i32> {
    let mut gateways: Vec<i32> = (0..GATEWAY_COUNT).collect();
    let mut random = LegacyRandom::new(seed);
    for i in (2..=gateways.len()).rev() {
        let swap_to = random.next_int_bounded(i32::try_from(i).unwrap_or(i32::MAX));
        gateways.swap(i - 1, usize::try_from(swap_to).unwrap_or(0));
    }
    gateways
}

/// Whether the chunks the scan reads are loaded: the 17 by 17 around the origin. Vanilla
/// checks one row of them and loads the rest on demand; Plank cannot load on demand, so it
/// waits for all of them.
fn arena_loaded(state: &ServerState) -> bool {
    (-SCAN_RADIUS..=SCAN_RADIUS).all(|x| {
        (-SCAN_RADIUS..=SCAN_RADIUS).all(|z| state.world.chunks.get(ChunkPos::new(x, z)).is_some())
    })
}

/// `EnderDragonFight.scanState`: records whether the dragon was killed before, adopts (or
/// discards) a dragon already in the world, and makes sure an exit portal exists.
fn scan_state(world: &mut dyn BlockWorld, state: &mut EndFightState) {
    info!("Scanning for legacy world dragon fight...");
    let portal_active = record_past_kill_from_portal(world, state);
    adopt_first_dragon(world, state, portal_active);
    // A dragon found alive above already cleared this; with none adopted, a world
    // that never killed one keeps the dragon alive by clearing the killed flag.
    state.dragon_killed = state.dragon_killed && state.previously_killed;
}

/// Record whether the dragon was killed before from the exit portal's presence,
/// building the inactive portal first when it is missing; returns the portal verdict.
fn record_past_kill_from_portal(world: &mut dyn BlockWorld, state: &mut EndFightState) -> bool {
    let portal_active = has_active_exit_portal(world);
    if portal_active {
        info!("Found that the dragon has been killed in this world already.");
        state.previously_killed = true;
    } else {
        info!("Found that the dragon has not yet been killed in this world.");
        state.previously_killed = false;
        if find_exit_portal(world, state).is_none() {
            spawn_exit_portal(world, state, false);
        }
    }
    portal_active
}

/// Adopt the first living dragon in the world, discarding it again when there is no
/// active portal for it to guard; with no dragon, the fight counts as killed.
fn adopt_first_dragon(world: &mut dyn BlockWorld, state: &mut EndFightState, portal_active: bool) {
    let living_dragons: Vec<i32> = world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| entity.base.is_alive() && ender_dragon::record::is_dragon(entity))
        .map(|entity| entity.base.id)
        .collect();
    match living_dragons.first() {
        Some(&first_id) => {
            state.dragon_uuid = world
                .context_ref()
                .entities
                .get(first_id)
                .map(|entity| Uuid::from_u128(entity.base.uuid));
            info!("Found that there's a dragon still alive ({first_id})");
            state.dragon_killed = false;
            if !portal_active {
                info!("But we didn't have a portal, let's remove it.");
                ender_dragon::remove_dragon(world, first_id);
                state.dragon_uuid = None;
            }
        }
        None => state.dragon_killed = true,
    }
}

/// The id of the `minecraft:end_portal` block entity type.
fn end_portal_kind() -> Option<u32> {
    static_registry("minecraft:block_entity_type")?.id_of("minecraft:end_portal")
}

/// The positions of the end portal block entities of the chunk at `chunk`.
fn portal_entities(world: &dyn BlockWorld, chunk: ChunkPos, kind: u32) -> Vec<BlockPos> {
    world.chunk_at(chunk).map_or_else(Vec::new, |loaded| {
        loaded
            .block_entities()
            .live()
            .iter()
            .filter(|(_, entity)| entity.kind == kind)
            .map(|(local, _)| {
                BlockPos::new(
                    chunk.x * 16 + i32::from(local.x),
                    local.y,
                    chunk.z * 16 + i32::from(local.z),
                )
            })
            .collect()
    })
}

/// `hasActiveExitPortal`: whether an end portal block entity exists in the 17 by 17 chunks
/// around the origin.
fn has_active_exit_portal(world: &dyn BlockWorld) -> bool {
    let Some(kind) = end_portal_kind() else {
        return false;
    };
    (-SCAN_RADIUS..=SCAN_RADIUS).any(|x| {
        (-SCAN_RADIUS..=SCAN_RADIUS)
            .any(|z| !portal_entities(world, ChunkPos::new(x, z), kind).is_empty())
    })
}

/// A matched exit portal: where the pattern matched, its orientation, and the frame's centre
/// (the pattern block `(3, 3, 3)`).
pub(super) struct PortalMatch {
    /// The centre of the portal frame.
    pub(super) center: BlockPos,
    /// The position the pattern matched at.
    pub(super) origin: BlockPos,
    /// The pattern's forwards direction.
    pub(super) forwards: [i32; 3],
    /// The pattern's up direction.
    pub(super) up: [i32; 3],
}

/// `findExitPortal`: the exit portal's frame, found around an end portal block entity of the
/// chunks near the origin and then down the column at the origin. The first time one is
/// found it becomes the fight's `exit_portal_location`.
fn find_exit_portal(world: &dyn BlockWorld, state: &mut EndFightState) -> Option<PortalMatch> {
    if let Some(kind) = end_portal_kind() {
        for x in -SCAN_RADIUS..=SCAN_RADIUS {
            for z in -SCAN_RADIUS..=SCAN_RADIUS {
                for portal in portal_entities(world, ChunkPos::new(x, z), kind) {
                    if let Some(found) = find_pattern_match(world, portal) {
                        state.exit_portal_location.get_or_insert(found.center);
                        return Some(found);
                    }
                }
            }
        }
    }
    let top = height_at_origin(world, HeightmapKind::MotionBlocking);
    for y in (world.min_y()..=top).rev() {
        if let Some(found) = find_pattern_match(world, BlockPos::new(0, y, 0)) {
            state.exit_portal_location.get_or_insert(found.center);
            return Some(found);
        }
    }
    None
}

/// `spawnExitPortal(activated)`: picks the portal's position when it is not known yet (the
/// block under the surface at the origin, below any bedrock above y 63, and at least one
/// block over the bottom of the level) and builds the inactive or active podium there.
fn spawn_exit_portal(world: &mut dyn BlockWorld, state: &mut EndFightState, activated: bool) {
    let location = if let Some(known) = state.exit_portal_location {
        known
    } else {
        let bedrock = default_state("minecraft:bedrock");
        let mut y = height_at_origin(world, HeightmapKind::MotionBlockingNoLeaves) - 1;
        while Some(world.state(BlockPos::new(0, y, 0))) == bedrock && y > 63 {
            y -= 1;
        }
        let picked = BlockPos::new(0, y.max(world.min_y() + 1), 0);
        state.exit_portal_location = Some(picked);
        picked
    };
    let features = std::sync::Arc::clone(&world.context_ref().features);
    let feature = if activated {
        PODIUM_ACTIVE
    } else {
        PODIUM_INACTIVE
    };
    features.place_configured(
        world,
        feature,
        location,
        plank_game::world::features::FeatureRandom::Level,
    );
}

/// `Level.getHeight(kind, 0, 0)`: the first free Y above the highest block the heightmap
/// counts in the column at the origin (the minimum Y in an empty or unloaded column).
fn height_at_origin(world: &dyn BlockWorld, kind: HeightmapKind) -> i32 {
    let Some(chunk) = world.chunk_at(ChunkPos::new(0, 0)) else {
        return world.min_y();
    };
    let stored = match chunk.heightmaps().get(kind) {
        Some(map) if !chunk.heightmaps_stale() => map.get(0),
        _ => chunk.primed_heightmap(kind).get(0),
    };
    chunk.min_y() + i32::try_from(stored).unwrap_or(0)
}

// --- the exit portal's block pattern ----------------------------------------------------------

/// `exitPortalPattern`, aisle by aisle (the forwards direction), then row (down), then column
/// (right). `#` is bedrock; anything else matches every block.
const PATTERN: [[&str; 7]; 5] = [
    [
        "       ", "       ", "       ", "   #   ", "       ", "       ", "       ",
    ],
    [
        "       ", "       ", "       ", "   #   ", "       ", "       ", "       ",
    ],
    [
        "       ", "       ", "       ", "   #   ", "       ", "       ", "       ",
    ],
    [
        "  ###  ", " #   # ", "#     #", "#  #  #", "#     #", " #   # ", "  ###  ",
    ],
    [
        "       ", "  ###  ", " ##### ", " ##### ", " ##### ", "  ###  ", "       ",
    ],
];

/// `Direction.values()`: down, up, north, south, west, east, as unit vectors.
const DIRECTIONS: [[i32; 3]; 6] = [
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
    [-1, 0, 0],
    [1, 0, 0],
];

/// `a × b`.
const fn cross(a: [i32; 3], b: [i32; 3]) -> [i32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// `BlockPattern.translateAndRotate`.
fn translate(
    origin: BlockPos,
    forwards: [i32; 3],
    up: [i32; 3],
    right: i32,
    down: i32,
    ahead: i32,
) -> BlockPos {
    let side = cross(forwards, up);
    BlockPos::new(
        origin.x + up[0] * -down + side[0] * right + forwards[0] * ahead,
        origin.y + up[1] * -down + side[1] * right + forwards[1] * ahead,
        origin.z + up[2] * -down + side[2] * right + forwards[2] * ahead,
    )
}

/// `BlockPattern.matches` for one orientation.
fn pattern_matches(
    world: &dyn BlockWorld,
    bedrock: u16,
    origin: BlockPos,
    forwards: [i32; 3],
    up: [i32; 3],
) -> bool {
    for (ahead, aisle) in (0..).zip(PATTERN) {
        for (down, row) in (0..).zip(aisle) {
            for (right, cell) in (0..).zip(row.bytes()) {
                if cell == b'#'
                    && world.state(translate(origin, forwards, up, right, down, ahead)) != bedrock
                {
                    return false;
                }
            }
        }
    }
    true
}

/// `BlockPattern.find`: the first orientation that matches at a position of the 7 by 7 by 7
/// box from `origin` (x fastest, then y, then z, as `BlockPos.betweenClosed` walks it).
fn find_pattern_match(world: &dyn BlockWorld, origin: BlockPos) -> Option<PortalMatch> {
    let bedrock = default_state("minecraft:bedrock")?;
    for dz in 0..7 {
        for dy in 0..7 {
            for dx in 0..7 {
                let test = BlockPos::new(origin.x + dx, origin.y + dy, origin.z + dz);
                for forwards in DIRECTIONS {
                    for up in DIRECTIONS {
                        let parallel = forwards == up || forwards.map(|v| -v) == up;
                        if !parallel && pattern_matches(world, bedrock, test, forwards, up) {
                            return Some(PortalMatch {
                                center: translate(test, forwards, up, 3, 3, 3),
                                origin: test,
                                forwards,
                                up,
                            });
                        }
                    }
                }
            }
        }
    }
    None
}
