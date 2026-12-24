//! Portal travel (M12, package Q2): players and stored entities crossing nether portals, end
//! portals and end gateways, with vanilla's destinations ([`plank_game::fire::portal`]) and
//! Paper's timing.
//!
//! **Timing.** A player's portal is handled at the start of its living tick (vanilla's
//! `baseTick`) and marked by the contact pass of the same tick's `aiStep`; a stored entity's
//! is handled right after its own tick (Paper's `postTick`), which queues
//! [`EntityEvent::Portal`](plank_game::entity::events::EntityEvent::Portal).
//!
//! **Journeys.** Vanilla finds or builds the destination at once, loading and generating the
//! chunks it needs on the spot. Plank never blocks the tick: the source half (the destination
//! level, the scaled position, the entry rectangle and the entity's place in it) is taken when
//! the portal fires, then the journey waits for its destination chunks and resumes once per
//! tick after every level ticked ([`ServerState::tick_portal_journeys`]); while it waits, a
//! stored-entity traveller does not tick in the source level (it stands unticked where the
//! portal fired, instead of falling on or being picked up meanwhile):
//!
//! * nether portal: the chunks within `floorDiv(radius, 16)` of the scaled position are read
//!   into the level's [`PortalIndex`] (vanilla's `ensureLoadedAndValid`: probes that never
//!   generate); the closest portal ([`forcer::find_closest_portal`]) gets a portal ticket and
//!   the chunks within 2 of it must be loaded, or, with none, the scaled position does and a
//!   portal is built there ([`forcer::create_portal`]); the exit follows the entity's place in
//!   the entry portal ([`forcer::exit_position`]); the arrival plays the portal sound and puts
//!   a portal ticket on the found portal or on the arrival block;
//! * end portal into the end: the platform at (100, 49, 0) is built once its chunks are
//!   loaded ([`end::place_end_platform`]); players land one block lower than other entities,
//!   facing west; out of the end: a player goes to its respawn point (an anchor keeps its
//!   charge) or the world spawn; another entity to the world spawn's level and column, above its
//!   motion-blocking (no leaves) height. A player that never saw the end credits does not
//!   start a journey: touching the end portal shows them (`showEndCredits`), and the client's
//!   respawn request after them moves the player (M12 Q3, `game::player::respawn`). A player
//!   waits for the chunks its position is read from out of the end
//!   (`game::player::respawn_hold`);
//! * end gateway: to its stored exit, or, in the end, to the exit found by the chunk walk of
//!   [`end`], which builds the island and the return gateway once the chunks it reads are
//!   loaded; the arrival puts a portal ticket on the arrival block.
//!
//! A journey ends without travelling when its traveller left the level, died or was removed,
//! when the destination level is not loaded, or when no portal can be built (vanilla's
//! "Unable to create a portal" case). One traveller has at most one journey.
//!
//! **Moving.** A player moves through `change_level` (`player::dimension`). A stored entity
//! moves within its level like a command teleport; into another level it is copied the way
//! vanilla's `restoreFrom` does (its saved form read back into a new record with a new id,
//! keeping its portal cooldown and process; the copy carries no rider list, as vanilla
//! ejects the riders before copying, and a leash whose holder is loaded in the source
//! drops its lead there first, as Paper does), removed from the old level as
//! `CHANGED_DIMENSION` and added to the new one. Its passengers cross with it (tracking
//! review 4): vanilla teleports each ejected passenger as its own arrival at its offset
//! against the vehicle, and it rides the new vehicle again, a player passenger through an
//! `asPassenger` level change that keeps the riding link, and a passenger never starts a
//! journey of its own. Ender pearls cross every portal (M12 Q3); leaving the end
//! through its portal needs a player owner that saw the credits (`ThrownEnderpearl.canTeleport`),
//! and a pearl that travelled gets a portal ticket on its arrival block
//! (`ThrownEnderpearl.teleport`). Its owner is looked up in every level
//! (`game::player::pearls`).

mod index;

pub(crate) use index::{PoiKind, PortalIndex};

use plank_game::blocks::families::state::Axis;
use plank_game::entity::events::EntityEvent;
use plank_game::entity::nbt::{Decoded, decode, encode_copy};
use plank_game::entity::physics::inside::is_type;
use plank_game::entity::physics::shapes::CollisionContext;
use plank_game::entity::projectile::ProjectileKind;
use plank_game::entity::{EntityKind, EntityRef, RemovalReason, add_fresh_entity, remove_entity};
use plank_game::fire::portal::end;
use plank_game::fire::portal::forcer::{self, Placement, relative};
use plank_game::fire::portal::process::{
    PLAYER_DELAY, PortalKind, PortalProcess, handle_portal_holding, set_as_inside_portal,
    transition_time,
};
use plank_game::world::BlockWorld;
use plank_ports::{ConnectionId, LevelId};
use plank_types::{BlockPos, ChunkPos, Vec3};
use plank_world::HeightmapKind;
use rustc_hash::FxHashSet;
use tracing::error;

use super::ServerState;
use super::levels::holding_player;
use super::player::{
    AfterTransition, HeldWalk, LevelChange, LevelTransition, Player, RespawnReadiness,
};

/// The portal journeys waiting for their destination; see the module documentation.
#[derive(Debug, Default)]
pub(crate) struct Journeys {
    pending: Vec<Journey>,
}

impl Journeys {
    /// The stored-entity travellers waiting in `from`: their tick is held in the source
    /// level until the journey lands or ends, so a waiting traveller does not fall, land
    /// or get picked up meanwhile (vanilla moves it in the tick the portal fires; Plank
    /// cannot block on the destination loads, so it stands unticked instead).
    pub(crate) fn held_travellers(&self, from: LevelId) -> Vec<i32> {
        self.pending
            .iter()
            .filter(|journey| journey.from == from)
            .filter_map(|journey| match journey.traveller {
                Traveller::Entity(id) => Some(id),
                Traveller::Player(_) => None,
            })
            .collect()
    }
}

/// A passenger snapshot taken before its vehicle leaves the level (tracking review 4):
/// where it stood against the vehicle and how it looked, for its own arrival.
#[derive(Debug, Clone, Copy)]
enum PassengerCap {
    /// A stored passenger record of the source level.
    Stored {
        /// Its record id in the source level.
        id: i32,
        /// Its position against the vehicle's.
        offset: Vec3,
        /// Its yaw and pitch.
        yaw: f32,
        pitch: f32,
    },
    /// A player passenger of the source level.
    Player {
        /// Its connection.
        connection: ConnectionId,
        /// Its entity id.
        entity_id: i32,
        /// Its position against the vehicle's.
        offset: Vec3,
        /// Its yaw and pitch.
        yaw: f32,
        pitch: f32,
    },
}

/// Who travels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Traveller {
    /// A placed player.
    Player(ConnectionId),
    /// A record of the source level's entity store.
    Entity(i32),
}

/// One journey: who, from which level, and where it stands.
#[derive(Debug, Clone)]
struct Journey {
    traveller: Traveller,
    from: LevelId,
    route: Route,
}

/// Why a player whose exit waited is put back into its level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Return {
    /// It goes on playing there.
    Staying,
    /// It is about to quit or the server to stop.
    Leaving,
}

/// The journey's route and progress.
#[derive(Debug, Clone)]
enum Route {
    /// Through a nether portal.
    Nether {
        /// The destination level.
        to: LevelId,
        /// The scaled position, clamped into the border.
        approximate: BlockPos,
        /// The search radius.
        radius: i32,
        /// The entry portal's axis.
        axis: Axis,
        /// The entity's place in the entry portal.
        offset: Vec3,
        /// The entity's box (width, height).
        size: (f32, f32),
        /// The progress.
        stage: NetherStage,
    },
    /// Through an end portal into the end.
    EndInto,
    /// Through an end portal out of the end.
    EndOut {
        /// A player's world spawn walk, once begun while the chunks load.
        walk: Option<HeldWalk>,
    },
    /// Through an end gateway.
    Gateway {
        /// The gateway entered.
        entry: BlockPos,
        /// The progress.
        stage: GatewayStage,
    },
}

/// The progress of a nether portal journey.
#[derive(Debug, Clone, Copy, PartialEq)]
enum NetherStage {
    /// Reading the search area into the index.
    Scan,
    /// Waiting for the chunks around a found portal.
    Found(BlockPos),
    /// Waiting for the chunks around the scaled position, to build a portal. `loaded` marks
    /// the chunks within 2 of the scaled position's chunk that the level had loaded when the
    /// search found no portal ([`create_mask`], vanilla's `hasChunk` at that moment).
    Create { loaded: u32 },
}

/// The chunks within 2 of `center` (row by row, as [`square`] walks them) whose bit is set in
/// `mask`.
fn chunks_of_mask(center: ChunkPos, mask: u32) -> std::collections::HashSet<ChunkPos> {
    square(center, 2)
        .enumerate()
        .filter(|(bit, _)| mask & (1 << bit) != 0)
        .map(|(_, pos)| pos)
        .collect()
}

/// The progress of an end gateway journey.
#[derive(Debug, Clone, Copy, PartialEq)]
enum GatewayStage {
    /// Reading the gateway's exit.
    Start,
    /// Waiting for the chunks around the known exit.
    Known { exit: BlockPos, exact: bool },
    /// Walking the chunks along the gateway's direction.
    Search {
        direction: Vec3,
        pos: Vec3,
        back: i32,
        forward: i32,
        backwards: bool,
        exact: bool,
    },
    /// Waiting for the chunks around the found chunk, to build the exit.
    Build {
        chunk: ChunkPos,
        pos: Vec3,
        exact: bool,
    },
}

/// Where a journey lands.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Arrival {
    level: LevelId,
    pos: Vec3,
    yaw: f32,
    pitch: f32,
    relatives: i32,
    missing_respawn_block: bool,
    after: AfterTransition,
}

/// What one step of a journey did.
enum Step {
    /// Waiting for chunks.
    Wait,
    /// The journey ends without travelling.
    Done,
    /// The traveller goes.
    Arrive(Arrival),
}

/// The chunks within `radius` of `center`.
fn square(center: ChunkPos, radius: i32) -> impl Iterator<Item = ChunkPos> {
    (center.x - radius..=center.x + radius).flat_map(move |x| {
        (center.z - radius..=center.z + radius).map(move |z| ChunkPos::new(x, z))
    })
}

/// Paper's configurable portal search radius (`environment.portal-search-radius` of the
/// destination, narrowed by `portal-search-vanilla-dimension-scaling` on the way into the
/// nether only): the configured radius, divided by the destination's coordinate scale
/// when scaling applies.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "Paper narrows the quotient to int"
)]
pub(in crate::game) fn portal_search_radius(
    configured: i32,
    scaling: bool,
    to_nether: bool,
    destination_scale: f64,
) -> i32 {
    if scaling && to_nether {
        (f64::from(configured) / destination_scale) as i32
    } else {
        configured
    }
}

/// `BlockPos.containing(pos)`.
#[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
fn containing(pos: Vec3) -> BlockPos {
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

impl ServerState {
    /// `handlePortal` of the player on `connection`, at the start of its living tick: the
    /// cooldown counts down (held while the player changes level) and a fired portal starts
    /// a journey.
    pub(in crate::game) fn handle_player_portal(&mut self, connection: ConnectionId) {
        let rules = self.world.level_state.rules();
        let creative = rules
            .get_int("players_nether_portal_creative_delay")
            .unwrap_or(0);
        let default = rules
            .get_int("players_nether_portal_default_delay")
            .unwrap_or(80);
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        // `canUsePortal(false)` of a player: alive, not sleeping, not a passenger (its
        // vehicle carries it; the carry itself is tracked with the riding work).
        let can_use =
            !player.is_dead() && player.sleeping().is_none() && player.vehicle().is_none();
        let invulnerable = player.is_invulnerable();
        let changing_level = player.is_changing_level();
        let (cooldown, process) = player.portal_state();
        if process.is_none() && *cooldown <= 0 {
            return;
        }
        let time = process.map_or(0, |p| {
            transition_time(p.kind, Some(invulnerable), creative, default)
        });
        if let Some(fired) = handle_portal_holding(
            cooldown,
            process,
            can_use,
            time,
            PLAYER_DELAY,
            changing_level,
        ) {
            self.start_journey(Traveller::Player(connection), fired);
        }
    }

    /// The portal blocks the living tick's contact pass found the player on `connection`
    /// inside (`setAsInsidePortal`, in call order). In the end, an end portal shows a player
    /// that never saw them the credits instead (`EndPortalBlock.entityInside`), which takes
    /// the player out of the level.
    pub(in crate::game) fn mark_player_portals(
        &mut self,
        connection: ConnectionId,
        portals: &[(PortalKind, BlockPos)],
    ) {
        let in_end = self.world.level == LevelId::END;
        for &(kind, pos) in portals {
            let Some(player) = self.players.get_mut(&connection) else {
                return;
            };
            if player.body_removed() || player.sleeping().is_some() {
                // `canUsePortal`: a removed player is not alive, and a sleeping living
                // entity does not travel.
                return;
            }
            if in_end && kind == PortalKind::End && !player.seen_credits() {
                if self.settings.disable_end_credits {
                    // Paper: `seenCredits = true` and return — no portal mark this tick,
                    // so the next contact starts the travel like any later exit.
                    player.mark_credits_seen();
                    continue;
                }
                self.show_end_credits(connection);
                continue;
            }
            let (cooldown, process) = player.portal_state();
            set_as_inside_portal(cooldown, process, kind, pos, PLAYER_DELAY);
        }
    }

    /// `ServerPlayer.showEndCredits` (M12 Q3): the player leaves its level
    /// (`removePlayerImmediately`) and, the first time, gets `game_event` 4 (`WIN_GAME`) and
    /// remembers it saw the credits. It waits outside every level until the client asks to
    /// respawn (`client_command` `PERFORM_RESPAWN`, `game::player::respawn`).
    fn show_end_credits(&mut self, connection: ConnectionId) {
        self.leave_level(connection);
        if let Some(uuid) = self.players.get(&connection).map(Player::uuid) {
            self.leash_holder_gone(uuid);
        }
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        if !player.won_game() {
            player.start_credits();
        }
    }

    /// A stored entity's portal fired (the entity outbox's `Portal`).
    pub(in crate::game) fn entity_portal(&mut self, id: i32, kind: PortalKind, entry: BlockPos) {
        let process = PortalProcess::new(kind, entry);
        self.start_journey(Traveller::Entity(id), process);
    }

    /// The owner of the stored entity `id` when it is an ender pearl of the level worked on.
    fn pearl_owner(&self, id: i32) -> Option<u128> {
        let entity = self.block_changes.context.entities.get(id)?;
        match &entity.kind {
            EntityKind::Projectile(projectile)
                if matches!(projectile.kind, ProjectileKind::EnderPearl(_)) =>
            {
                projectile.common.owner
            }
            _ => None,
        }
    }

    /// Whether the traveller drops its place across the portal (`getRelativePortalPosition`'s
    /// `resetForwardDirectionOfRelativePortalPosition`): living entities (players included),
    /// boats and minecarts.
    fn resets_portal_forward(&self, traveller: Traveller) -> bool {
        let Traveller::Entity(id) = traveller else {
            return true;
        };
        let Some(entity) = self.block_changes.context.entities.get(id) else {
            return false;
        };
        let type_id = entity.base.type_id;
        let living = plank_game::entity::types::info(type_id).is_some_and(|i| i.living);
        let vehicle = plank_game::entity::types::type_name(type_id).is_some_and(|name| {
            name.ends_with("boat") || name.ends_with("raft") || name.ends_with("minecart")
        });
        living || vehicle
    }

    /// The traveller's position and box in the level worked on.
    fn traveller_body(&mut self, traveller: Traveller) -> Option<(Vec3, (f32, f32))> {
        match traveller {
            Traveller::Player(connection) => {
                let entity_id = self.players.get(&connection)?.entity_id();
                let facts = self.player_facts();
                let own = facts.iter().find(|f| f.entity_id == entity_id)?;
                let b = own.bounding_box;
                #[allow(clippy::cast_possible_truncation, reason = "box sizes are floats")]
                let size = ((b[3] - b[0]) as f32, (b[4] - b[1]) as f32);
                Some((own.feet, size))
            }
            Traveller::Entity(id) => {
                let base = &self.block_changes.context.entities.get(id)?.base;
                Some((base.pos, (base.width, base.height)))
            }
        }
    }

    /// Starts a journey for `traveller` in the level worked on (see the module documentation).
    fn start_journey(&mut self, traveller: Traveller, fired: PortalProcess) {
        let from = self.world.level;
        let journeys = &self.levels.journeys.pending;
        if journeys.iter().any(|j| j.traveller == traveller) {
            return;
        }
        if let Traveller::Entity(id) = traveller
            && fired.kind == PortalKind::End
            && from == LevelId::END
            && let Some(owner) = self.pearl_owner(id)
            && let Some(connection) = self.connection_of_uuid(owner)
        {
            // `ThrownEnderpearl.canTeleport`: out of the end only for an owner that saw the
            // credits.
            let seen = self
                .players
                .get(&connection)
                .or_else(|| self.levels.away.get(&connection))
                .is_some_and(Player::seen_credits);
            if !seen {
                return;
            }
        }
        let route = match fired.kind {
            PortalKind::Nether => {
                let to = if from == LevelId::NETHER {
                    LevelId::OVERWORLD
                } else {
                    LevelId::NETHER
                };
                let Some(destination) = self.level_world(to) else {
                    return;
                };
                let destination_scale = destination.chunks.dimension().coordinate_scale;
                let scale = self.world.chunks.dimension().coordinate_scale / destination_scale;
                let destination_border = destination.border();
                let Some((pos, size)) = self.traveller_body(traveller) else {
                    return;
                };
                let approximate = forcer::clamp_to_border(
                    &destination_border,
                    pos.x * scale,
                    pos.y,
                    pos.z * scale,
                );
                let radius = portal_search_radius(
                    self.settings.portal_search_radius,
                    self.settings.portal_search_vanilla_dimension_scaling,
                    to == LevelId::NETHER,
                    destination_scale,
                );
                let view = self.level_blocks();
                let (axis, mut offset) =
                    forcer::entry_offset(&view, fired.entry, pos, size.0, size.1);
                if self.resets_portal_forward(traveller) {
                    offset.z = 0.0;
                }
                Route::Nether {
                    to,
                    approximate,
                    radius,
                    axis,
                    offset,
                    size,
                    stage: NetherStage::Scan,
                }
            }
            PortalKind::End if from == LevelId::END => Route::EndOut { walk: None },
            PortalKind::End => {
                if !self.has_level(LevelId::END) {
                    return;
                }
                Route::EndInto
            }
            PortalKind::Gateway => Route::Gateway {
                entry: fired.entry,
                stage: GatewayStage::Start,
            },
        };
        self.levels.journeys.pending.push(Journey {
            traveller,
            from,
            route,
        });
    }

    /// Advances every journey once, after every level ticked (see the module documentation).
    pub(in crate::game) fn tick_portal_journeys(&mut self) {
        if self.levels.journeys.pending.is_empty() {
            return;
        }
        let journeys = std::mem::take(&mut self.levels.journeys.pending);
        let mut waiting = Vec::new();
        for mut journey in journeys {
            if !self.traveller_present(&journey) {
                // An exit that ends here (the traveller died) no longer holds its player.
                if let Traveller::Player(connection) = journey.traveller
                    && self
                        .players
                        .get(&connection)
                        .is_some_and(Player::awaiting_exit)
                {
                    self.cancel_exit_wait(connection);
                }
                continue;
            }
            match self.advance(&mut journey) {
                Step::Wait => waiting.push(journey),
                Step::Done => {}
                Step::Arrive(arrival) => self.arrive(&journey, arrival),
            }
        }
        waiting.append(&mut self.levels.journeys.pending);
        self.levels.journeys.pending = waiting;
    }

    /// Whether the traveller is still alive in the journey's source level.
    fn traveller_present(&mut self, journey: &Journey) -> bool {
        match journey.traveller {
            Traveller::Player(connection) => {
                self.is_placed(connection)
                    && self.player_level(connection) == Some(journey.from)
                    && self
                        .players
                        .get(&connection)
                        .is_some_and(|p| !p.is_dead() && (!p.body_removed() || p.awaiting_exit()))
            }
            Traveller::Entity(id) => self
                .in_level(journey.from, false, |state| {
                    state
                        .block_changes
                        .context
                        .entities
                        .get(id)
                        .is_some_and(plank_game::entity::portal_alive)
                })
                .unwrap_or(false),
        }
    }

    /// Whether every chunk of `chunks` of the level worked on is `Ready`; the missing ones get
    /// travel tickets (when `travel`) and their loads start at once.
    fn chunks_ready(&mut self, chunks: impl IntoIterator<Item = ChunkPos>, travel: bool) -> bool {
        let mut ready = true;
        for pos in chunks {
            if travel {
                self.world.chunks.add_travel_ticket(pos);
            }
            ready &= self.world.chunks.is_ready(pos);
        }
        if !ready {
            self.world.chunks.issue_loads_now(self.storage.as_ref());
        }
        ready
    }

    /// One step of `journey` (see the module documentation).
    fn advance(&mut self, journey: &mut Journey) -> Step {
        let player = matches!(journey.traveller, Traveller::Player(_));
        let from = journey.from;
        match &mut journey.route {
            Route::Nether {
                to,
                approximate,
                radius,
                axis,
                offset,
                size,
                stage,
            } => {
                let (to, approximate, radius, axis, offset, size) =
                    (*to, *approximate, *radius, *axis, *offset, *size);
                let context = self.exit_context(journey.traveller, from);
                self.in_level(to, false, |state| {
                    state.nether_step(stage, approximate, radius, axis, offset, size, &context)
                })
                .unwrap_or(Step::Done)
            }
            Route::EndInto => {
                let (pitch, spectator) = match journey.traveller {
                    Traveller::Player(connection) => {
                        let player = self.players.get(&connection);
                        (
                            player.map(super::player::Player::pitch),
                            player.is_some_and(super::player::Player::is_spectator),
                        )
                    }
                    Traveller::Entity(_) => (None, false),
                };
                // 26.4 `EndPortalBlock.getPortalDestination`: no platform for a spectator.
                let builds = !(spectator
                    && plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4));
                self.in_level(LevelId::END, false, |state| {
                    state.end_into_step(player, pitch, builds)
                })
                .unwrap_or(Step::Done)
            }
            Route::EndOut { walk } => match journey.traveller {
                Traveller::Player(connection) => {
                    // The official server loads what the respawn position is read from on
                    // the spot; here the journey waits for it.
                    let walk = match self.respawn_reads_ready(connection, *walk) {
                        RespawnReadiness::Go(walk) => walk,
                        RespawnReadiness::Hold(drawn) => {
                            *walk = drawn;
                            self.hold_exit(connection, from);
                            return Step::Wait;
                        }
                    };
                    let transition = self.portal_respawn_transition(connection, walk);
                    Step::Arrive(Arrival {
                        level: transition.level,
                        pos: transition.pos,
                        yaw: transition.yaw,
                        pitch: transition.pitch,
                        relatives: 0,
                        missing_respawn_block: transition.missing_respawn_block,
                        after: AfterTransition::Nothing,
                    })
                }
                Traveller::Entity(_) => {
                    let level = self.spawn_level();
                    self.in_level(level, false, ServerState::end_out_step)
                        .unwrap_or(Step::Done)
                }
            },
            Route::Gateway { entry, stage } => {
                let entry = *entry;
                let pearl = match journey.traveller {
                    Traveller::Entity(id) => self
                        .in_level(from, false, |state| {
                            state
                                .block_changes
                                .context
                                .entities
                                .get(id)
                                .is_some_and(|e| is_type(e.base.type_id, "minecraft:ender_pearl"))
                        })
                        .unwrap_or(false),
                    Traveller::Player(_) => false,
                };
                self.in_level(from, false, |state| state.gateway_step(stage, entry, pearl))
                    .unwrap_or(Step::Done)
            }
        }
    }

    /// The collision context the exit's free-spot search uses for the traveller.
    fn exit_context(&mut self, traveller: Traveller, from: LevelId) -> CollisionContext {
        match traveller {
            Traveller::Player(_) => CollisionContext::empty(),
            Traveller::Entity(id) => self
                .in_level(from, false, |state| {
                    state
                        .block_changes
                        .context
                        .entities
                        .get(id)
                        .map(|e| CollisionContext::of_entity(EntityRef::Stored(id), &e.base, false))
                })
                .flatten()
                .unwrap_or_else(CollisionContext::empty),
        }
    }

    /// A nether portal journey's step, in the destination level.
    #[allow(clippy::too_many_arguments, reason = "the journey's fixed fields")]
    fn nether_step(
        &mut self,
        stage: &mut NetherStage,
        approximate: BlockPos,
        radius: i32,
        axis: Axis,
        offset: Vec3,
        size: (f32, f32),
        context: &CollisionContext,
    ) -> Step {
        if *stage == NetherStage::Scan {
            let mut missing = false;
            for pos in square(approximate.chunk(), radius.div_euclid(16)) {
                missing |= !self.world.chunks.probe(pos);
            }
            if missing {
                self.world.chunks.issue_loads_now(self.storage.as_ref());
                return Step::Wait;
            }
            let candidates = self.world.chunks.portals.in_square(approximate, radius);
            // Paper's ceiling filter applies in the destination nether only.
            let ceiling = (self.world.level == LevelId::NETHER)
                .then_some(
                    self.block_changes
                        .context
                        .environment
                        .nether_ceiling_void_damage_height,
                )
                .flatten();
            *stage = match forcer::find_closest_portal(
                &self.world.border(),
                candidates,
                approximate,
                radius,
                ceiling,
            ) {
                Some(found) => NetherStage::Found(found),
                None => NetherStage::Create {
                    loaded: self.create_mask(approximate.chunk()),
                },
            };
        }
        match *stage {
            NetherStage::Found(found) => {
                self.world.chunks.add_portal_ticket(found.chunk());
                if !self.chunks_ready(square(found.chunk(), 2), false) {
                    return Step::Wait;
                }
                let view = self.level_blocks();
                if forcer::portal_axis(view.state(found)).is_none() {
                    // The portal is gone: search again.
                    *stage = NetherStage::Scan;
                    return Step::Wait;
                }
                let (rectangle, _) = forcer::portal_rectangle(&view, found);
                let exit = forcer::exit_position(&view, rectangle, axis, offset, size, context);
                Step::Arrive(Arrival {
                    level: self.world.level,
                    pos: exit.pos,
                    yaw: exit.yaw,
                    pitch: 0.0,
                    relatives: relative::DELTA | relative::ROTATION,
                    missing_respawn_block: false,
                    after: AfterTransition::PortalSoundAndTicketAt(found),
                })
            }
            NetherStage::Create { loaded } => {
                self.world.chunks.add_portal_ticket(approximate.chunk());
                // Paper's `portal-create-radius`: the spiral reads columns this far out,
                // so the chunks they span (plus one, as before) must be ready.
                let create_radius = self.settings.portal_create_radius;
                let wait = create_radius.div_euclid(16) + 1;
                if !self.chunks_ready(square(approximate.chunk(), wait), false) {
                    return Step::Wait;
                }
                let logical = self.world.chunks.dimension().logical_height;
                let mut view = self.level_blocks();
                let mut loaded = chunks_of_mask(approximate.chunk(), loaded);
                let Some(rectangle) = forcer::create_portal(
                    &mut view,
                    approximate,
                    axis,
                    create_radius,
                    logical,
                    &mut loaded,
                ) else {
                    error!("Unable to create a portal, likely target out of worldborder");
                    return Step::Done;
                };
                let exit = forcer::exit_position(&view, rectangle, axis, offset, size, context);
                Step::Arrive(Arrival {
                    level: self.world.level,
                    pos: exit.pos,
                    yaw: exit.yaw,
                    pitch: 0.0,
                    relatives: relative::DELTA | relative::ROTATION,
                    missing_respawn_block: false,
                    after: AfterTransition::PortalSoundAndTicket,
                })
            }
            NetherStage::Scan => Step::Wait,
        }
    }

    /// The chunks within 2 of `center` the level worked on has loaded (`Ready`), as a mask
    /// ([`chunks_of_mask`]).
    fn create_mask(&self, center: ChunkPos) -> u32 {
        square(center, 2)
            .enumerate()
            .filter(|(_, pos)| self.world.chunks.is_ready(*pos))
            .fold(0, |mask, (bit, _)| mask | (1 << bit))
    }

    /// An end portal journey into the end, in the end: the platform, then the arrival.
    ///
    /// A player's arrival (`pitch` is its own) is Paper's: the portal event folds the rotation
    /// flags into absolute angles (the yaw west, the pitch kept), so only the motion stays
    /// relative. Another traveller keeps vanilla's relative pitch, which lands the same.
    /// `builds`: whether the arrival places the platform.
    fn end_into_step(&mut self, player: bool, pitch: Option<f32>, builds: bool) -> Step {
        let spawn = end::END_SPAWN_POINT;
        let platform = BlockPos::new(spawn.x, spawn.y - 1, spawn.z);
        self.world.chunks.add_portal_ticket(platform.chunk());
        let chunks = [
            BlockPos::new(platform.x - 2, 0, platform.z - 2).chunk(),
            BlockPos::new(platform.x + 2, 0, platform.z - 2).chunk(),
            BlockPos::new(platform.x - 2, 0, platform.z + 2).chunk(),
            BlockPos::new(platform.x + 2, 0, platform.z + 2).chunk(),
        ];
        if !self.chunks_ready(chunks, false) {
            return Step::Wait;
        }
        if builds {
            end::place_end_platform(&mut self.level_blocks(), platform);
        }
        let lower = if player { 1.0 } else { 0.0 };
        Step::Arrive(Arrival {
            level: LevelId::END,
            pos: Vec3::new(
                f64::from(spawn.x) + 0.5,
                f64::from(spawn.y) - lower,
                f64::from(spawn.z) + 0.5,
            ),
            // `Direction.WEST.toYRot()`.
            yaw: 90.0,
            pitch: pitch.unwrap_or(0.0),
            relatives: if pitch.is_some() {
                relative::DELTA
            } else {
                relative::DELTA | relative::X_ROT
            },
            missing_respawn_block: false,
            after: AfterTransition::PortalSoundAndTicket,
        })
    }

    /// An end portal journey of a stored entity out of the end, in the world spawn's level:
    /// the world spawn's column above its motion-blocking (no leaves) height
    /// (`adjustSpawnLocation`).
    fn end_out_step(&mut self) -> Step {
        let spawn = self.world.level_state.spawn();
        let chunk = spawn.pos.chunk();
        self.world.chunks.add_portal_ticket(chunk);
        if !self.chunks_ready([chunk], false) {
            return Step::Wait;
        }
        let Some(stored) = self.world.chunks.get(chunk) else {
            return Step::Wait;
        };
        #[allow(clippy::cast_sign_loss, reason = "masked to 0..256")]
        let index = ((spawn.pos.x & 15) | ((spawn.pos.z & 15) << 4)) as usize;
        let height = match stored
            .heightmaps()
            .get(HeightmapKind::MotionBlockingNoLeaves)
        {
            Some(map) if !stored.heightmaps_stale() => map.get(index),
            _ => stored
                .primed_heightmap(HeightmapKind::MotionBlockingNoLeaves)
                .get(index),
        };
        // The stored heightmap value is already the first free Y above the highest
        // motion-blocking block, counted from the world's bottom (`adjustSpawnLocation`
        // adds one to the highest block's Y, which is that same first free Y).
        let top = stored.min_y() + i32::try_from(height).unwrap_or(0);
        Step::Arrive(Arrival {
            level: self.world.level,
            pos: Vec3::new(
                f64::from(spawn.pos.x) + 0.5,
                f64::from(top),
                f64::from(spawn.pos.z) + 0.5,
            ),
            yaw: spawn.yaw,
            pitch: spawn.pitch,
            relatives: relative::DELTA | relative::ROTATION,
            missing_respawn_block: false,
            after: AfterTransition::PortalSoundAndTicket,
        })
    }

    /// An end gateway journey's step, in the gateway's level.
    fn gateway_step(&mut self, stage: &mut GatewayStage, entry: BlockPos, pearl: bool) -> Step {
        loop {
            match *stage {
                GatewayStage::Start => {
                    let view = self.level_blocks();
                    if view.block_entity(entry).is_none() {
                        return Step::Done;
                    }
                    let (exit, exact) = end::stored_exit(&view, entry);
                    *stage = match exit {
                        Some(exit) => GatewayStage::Known { exit, exact },
                        None if self.world.level == LevelId::END => {
                            let (direction, pos) = end::exit_search_start(entry);
                            GatewayStage::Search {
                                direction,
                                pos,
                                back: 16,
                                forward: 16,
                                backwards: true,
                                exact,
                            }
                        }
                        None => return Step::Done,
                    };
                }
                GatewayStage::Known { exit, exact } => {
                    if !self.chunks_ready(square(exit.chunk(), 1), true) {
                        return Step::Wait;
                    }
                    let view = self.level_blocks();
                    let pos = end::landing(&view, exit, exact);
                    return Step::Arrive(self.gateway_arrival(pos, pearl));
                }
                GatewayStage::Search {
                    direction,
                    pos,
                    back,
                    forward,
                    backwards,
                    exact,
                } => {
                    let chunk = end::search_chunk(pos);
                    if !self.chunks_ready([chunk], true) {
                        return Step::Wait;
                    }
                    let empty = end::is_chunk_empty(&self.level_blocks(), chunk);
                    let step =
                        |k: f64| Vec3::new(pos.x + direction.x * k, pos.y, pos.z + direction.z * k);
                    *stage = match (backwards, empty) {
                        (true, false) if back > 0 => GatewayStage::Search {
                            direction,
                            pos: step(-16.0),
                            back: back - 1,
                            forward,
                            backwards,
                            exact,
                        },
                        (true, _) => GatewayStage::Search {
                            direction,
                            pos,
                            back,
                            forward,
                            backwards: false,
                            exact,
                        },
                        (false, true) if forward > 0 => GatewayStage::Search {
                            direction,
                            pos: step(16.0),
                            back,
                            forward: forward - 1,
                            backwards,
                            exact,
                        },
                        (false, _) => GatewayStage::Build { chunk, pos, exact },
                    };
                }
                GatewayStage::Build { chunk, pos, exact } => {
                    if !self.chunks_ready(square(chunk, 2), true) {
                        return Step::Wait;
                    }
                    let mut view = self.level_blocks();
                    let spot = end::find_valid_spawn_in_chunk(&view, chunk).unwrap_or_else(|| {
                        let island = containing(Vec3::new(pos.x + 0.5, 75.0, pos.z + 0.5));
                        end::place_end_island(&mut view, island);
                        island
                    });
                    let tallest = end::find_tallest_block(&view, spot, 16, true);
                    let gateway = BlockPos::new(tallest.x, tallest.y + 10, tallest.z);
                    end::spawn_gateway(&mut view, gateway, entry);
                    end::set_exit(&mut view, entry, gateway, exact);
                    let landing = end::landing(&view, gateway, exact);
                    return Step::Arrive(self.gateway_arrival(landing, pearl));
                }
            }
        }
    }

    /// `EndGatewayBlock.getPortalDestination`'s transition to `pos` in the gateway's level:
    /// the rotation and motion kept (an ender pearl's reset), a portal ticket on arrival.
    fn gateway_arrival(&self, pos: Vec3, pearl: bool) -> Arrival {
        Arrival {
            level: self.world.level,
            pos,
            yaw: 0.0,
            pitch: 0.0,
            relatives: if pearl {
                0
            } else {
                relative::DELTA | relative::ROTATION
            },
            missing_respawn_block: false,
            after: AfterTransition::PortalTicket,
        }
    }

    /// Moves the journey's traveller to `arrival` (see the module documentation).
    ///
    /// `Entity.teleportToPortalDestination` first asks the source level
    /// (`ServerLevel.isAllowedToEnterPortal`): a portal to the nether is refused while the
    /// `allow_entering_nether_using_portals` rule is off, and the traveller stays where it is.
    fn arrive(&mut self, journey: &Journey, arrival: Arrival) {
        let refused = arrival.level == LevelId::NETHER
            && self.level_world(journey.from).is_some_and(|world| {
                !world
                    .level_state
                    .rules()
                    .get_bool("allow_entering_nether_using_portals")
            });
        if refused {
            // A player waiting for this exit is still where it was: back into the level.
            if let Traveller::Player(connection) = journey.traveller {
                self.cancel_exit_wait(connection);
            }
            return;
        }
        match journey.traveller {
            Traveller::Player(connection) => {
                let mut transition =
                    LevelTransition::new(arrival.level, arrival.pos, arrival.yaw, arrival.pitch)
                        .with_relatives(arrival.relatives)
                        .with_after(arrival.after);
                transition.missing_respawn_block = arrival.missing_respawn_block;
                self.change_level(connection, transition);
            }
            Traveller::Entity(id) => self.move_entity(journey.from, id, arrival),
        }
    }

    /// Takes the player whose exit waits for chunks out of its level, once.
    fn hold_exit(&mut self, connection: ConnectionId, level: LevelId) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        if player.awaiting_exit() {
            return;
        }
        self.in_level(level, true, |state| {
            let seen = state.leave_level_keeping_view(connection);
            if let Some(player) = state.players.get_mut(&connection) {
                player.await_exit(seen);
            }
        });
    }

    /// Forgets the exit journey of `connection`'s player.
    pub(in crate::game) fn drop_exit_journey(&mut self, connection: ConnectionId) {
        self.levels
            .journeys
            .pending
            .retain(|journey| journey.traveller != Traveller::Player(connection));
    }

    /// Ends the wait of `connection`'s player, if any, where it stands: the journey goes and
    /// the player is back in its level.
    pub(in crate::game) fn cancel_exit_wait(&mut self, connection: ConnectionId) {
        if !self
            .players
            .get(&connection)
            .is_some_and(Player::awaiting_exit)
        {
            return;
        }
        self.drop_exit_journey(connection);
        if let Some(level) = self.player_level(connection) {
            self.return_to_level(connection, level, Return::Staying);
        }
    }

    /// Before a waiting player is saved for good (a quit or a stop): it is back in the end's
    /// portal with no portal cooldown, so the next join leaves again, and the stacks on its
    /// cursor and in its 2x2 grid are back in its inventory, to travel with it.
    pub(in crate::game) fn end_exit_wait_for_save(&mut self, connection: ConnectionId) {
        if !self
            .players
            .get(&connection)
            .is_some_and(Player::awaiting_exit)
        {
            return;
        }
        self.drop_exit_journey(connection);
        if let Some(level) = self.player_level(connection) {
            self.return_to_level(connection, level, Return::Leaving);
            self.in_level(level, false, |state| {
                if let Some(player) = state.players.get_mut(&connection) {
                    *player.portal_state().0 = 0;
                }
                super::inventory::return_held_stacks(state, connection);
            });
        }
    }

    /// Puts a player whose exit waited back into `level`, where it stood.
    /// A player that is leaving only gets its chunk tickets back: nobody is paired with it
    /// and its client is sent nothing.
    fn return_to_level(&mut self, connection: ConnectionId, level: LevelId, how: Return) {
        let tick = self.tick_count;
        self.in_level(level, true, |state| {
            let Some(mut player) = state.players.remove(&connection) else {
                return;
            };
            let seen = player.end_exit_wait();
            if how == Return::Staying {
                for id in seen {
                    player.send(&plank_protocol::packets::play::RemoveEntities::single(id));
                }
                player.resend_after_wait();
            }
            let center = player.ticket_chunk();
            let ignored = player.is_spectator()
                && !state
                    .world
                    .level_state
                    .rules()
                    .get_bool("spectators_generate_chunks");
            holding_player(
                state,
                |s| &mut s.players,
                connection,
                player,
                |s, player| {
                    if how == Return::Staying {
                        s.tracking.add_player(player, &s.players);
                    }
                },
            );
            state
                .world
                .chunks
                .add_player_with(connection, center, tick, ignored);
        });
    }

    /// Moves the stored entity `id` of level `from` to `arrival` (see the module
    /// documentation).
    fn move_entity(&mut self, from: LevelId, id: i32, arrival: Arrival) {
        let change = Placement {
            pos: arrival.pos,
            motion: Vec3::ZERO,
            yaw: arrival.yaw,
            pitch: arrival.pitch,
        };
        if arrival.level == from {
            self.in_level(from, false, |state| {
                let pearl = state
                    .block_changes
                    .context
                    .entities
                    .get(id)
                    .is_some_and(|e| is_type(e.base.type_id, "minecraft:ender_pearl"));
                state.teleport_stored(id, change, arrival.relatives);
                if let Some(chunk) = arrival.after.ticket(arrival.pos) {
                    state.world.chunks.add_portal_ticket(chunk);
                }
                if pearl {
                    state.pearl_arrival_ticket(id);
                }
            });
            return;
        }
        self.move_entity_cross(from, id, &arrival, change);
    }

    /// The cross-level half of [`Self::move_entity`]: the entity and, before it, every
    /// passenger it carries (vanilla's `teleportCrossDimension` teleports each passenger
    /// with an `asPassenger` transition and mounts it on the new vehicle again; a
    /// passenger's own passengers ride along the same way) are removed from `from` as
    /// changed dimension and a copy (its saved form read back, as `restoreFrom`) is
    /// placed in the arrival level at the absolute placement; a static record snaps to
    /// the arrival block and its stored keys follow. Returns the copy's id in the arrival
    /// level.
    #[allow(
        clippy::too_many_lines,
        reason = "one vanilla cross-dimension teleport, kept in its order"
    )]
    fn move_entity_cross(
        &mut self,
        from: LevelId,
        id: i32,
        arrival: &Arrival,
        change: Placement,
    ) -> Option<i32> {
        // Capture the passengers before the removal below dismounts them.
        let captured = self
            .in_level(from, false, |state| {
                let store = &state.block_changes.context.entities;
                let entity = store.get(id)?;
                let base_pos = entity.base.pos;
                let mut passengers = Vec::new();
                for pid in &entity.base.passenger_ids {
                    let pid = *pid;
                    if let Some(connection) = state
                        .connection_of(pid)
                        .filter(|c| state.player_level(*c) == Some(from))
                        && let Some(player) = state.players.get(&connection)
                    {
                        let pos = player.pos();
                        passengers.push(PassengerCap::Player {
                            connection,
                            entity_id: pid,
                            offset: Vec3::new(
                                pos.x - base_pos.x,
                                pos.y - base_pos.y,
                                pos.z - base_pos.z,
                            ),
                            yaw: player.yaw(),
                            pitch: player.pitch(),
                        });
                    } else if let Some(passenger) = store.get(pid) {
                        let pos = passenger.base.pos;
                        passengers.push(PassengerCap::Stored {
                            id: pid,
                            offset: Vec3::new(
                                pos.x - base_pos.x,
                                pos.y - base_pos.y,
                                pos.z - base_pos.z,
                            ),
                            yaw: passenger.base.yaw,
                            pitch: passenger.base.pitch,
                        });
                    }
                }
                Some((passengers, entity.base.yaw, entity.base.pitch))
            })
            .flatten()?;
        let (passengers, old_yaw, old_pitch) = captured;
        let copied = self
            .in_level(from, false, |state| {
                let mut view = state.level_blocks();
                // Paper drops the lead at the source when the holder is loaded there, so
                // the copy arrives unleashed; an unresolved holder is kept on the copy.
                plank_game::entity::mob::leash::drop_leash_at_dimension_change(&mut view, id);
                let removed = remove_entity(&mut view, id, RemovalReason::ChangedDimension)?;
                // What it held and stays behind drops its lead: the copy is a new holder.
                plank_game::entity::mob::leash::holders_gone(
                    &mut view.context().entities,
                    &FxHashSet::from_iter([removed.base.uuid]),
                );
                let saved = encode_copy(&removed)?;
                let Decoded::Record(mut copy) = decode(&saved) else {
                    return None;
                };
                let source = Placement {
                    pos: removed.base.pos,
                    motion: removed.base.motion,
                    yaw: removed.base.yaw,
                    pitch: removed.base.pitch,
                };
                let placed = forcer::calculate_absolute(source, change, arrival.relatives);
                if let EntityKind::Static(stored) = &mut copy.kind {
                    let (pos, block) = stored.teleport_target(source.pos, placed.pos);
                    let placed = Placement { pos, ..placed };
                    place_base(&mut copy.base, placed);
                    stored.write_base(&copy.base, block);
                } else {
                    place_base(&mut copy.base, placed);
                }
                copy.base.portal_cooldown = removed.base.portal_cooldown;
                copy.base.portal = removed.base.portal;
                // The passengers travel as their own arrivals and ride again below; the
                // decoded copy carries neither the old links nor its own vehicle.
                copy.base.vehicle = None;
                copy.base.passenger_ids.clear();
                Some((copy, placed.pos))
            })
            .flatten()?;
        let (mut copy, placed_pos) = copied;
        // `PrimedTnt.teleport` marks the arriving TNT as having used a portal.
        plank_game::entity::tnt::mark_used_portal(&mut copy);
        let pearl = is_type(copy.base.type_id, "minecraft:ender_pearl");
        let new_id = self.in_level(arrival.level, false, |state| {
            let mut view = state.level_blocks();
            let new_id = view.context().entity_ids.next();
            copy.base.id = new_id;
            add_fresh_entity(&mut view, *copy);
            if let Some(chunk) = arrival.after.ticket(arrival.pos) {
                state.world.chunks.add_portal_ticket(chunk);
            }
            if pearl {
                state.pearl_arrival_ticket(new_id);
            }
            state.refresh_store_records();
            Some(new_id)
        })??;
        // `calculatePassengerTransition`: the passenger's offset against the vehicle's old
        // place, masked by the relative axes, and its angles turned by the vehicle's turn
        // unless the rotation itself is relative.
        let pass_arrival = |offset: Vec3, yaw: f32, pitch: f32| {
            let rel = arrival.relatives;
            Arrival {
                level: arrival.level,
                pos: Vec3::new(
                    if rel & relative::X != 0 {
                        placed_pos.x
                    } else {
                        placed_pos.x + offset.x
                    },
                    if rel & relative::Y != 0 {
                        placed_pos.y
                    } else {
                        placed_pos.y + offset.y
                    },
                    if rel & relative::Z != 0 {
                        placed_pos.z
                    } else {
                        placed_pos.z + offset.z
                    },
                ),
                yaw: arrival.yaw
                    + if rel & relative::Y_ROT != 0 {
                        0.0
                    } else {
                        yaw - old_yaw
                    },
                pitch: arrival.pitch
                    + if rel & relative::X_ROT != 0 {
                        0.0
                    } else {
                        pitch - old_pitch
                    },
                relatives: arrival.relatives,
                missing_respawn_block: false,
                after: AfterTransition::Nothing,
            }
        };
        for passenger in passengers {
            match passenger {
                PassengerCap::Stored {
                    id: pid,
                    offset,
                    yaw,
                    pitch,
                } => {
                    let pass = pass_arrival(offset, yaw, pitch);
                    let pass_change = Placement {
                        pos: pass.pos,
                        motion: Vec3::ZERO,
                        yaw: pass.yaw,
                        pitch: pass.pitch,
                    };
                    let Some(new_passenger) = self.move_entity_cross(from, pid, &pass, pass_change)
                    else {
                        continue;
                    };
                    self.in_level(arrival.level, false, |state| {
                        let store = &mut state.block_changes.context.entities;
                        if let Some(record) = store.get_mut(new_passenger) {
                            record.base.vehicle = Some(new_id);
                        }
                        if let Some(vehicle) = store.get_mut(new_id)
                            && !vehicle.base.passenger_ids.contains(&new_passenger)
                        {
                            vehicle.base.passenger_ids.push(new_passenger);
                        }
                    });
                }
                PassengerCap::Player {
                    connection,
                    entity_id,
                    offset,
                    yaw,
                    pitch,
                } => {
                    let target = pass_arrival(offset, yaw, pitch);
                    let mut transition =
                        LevelTransition::new(target.level, target.pos, target.yaw, target.pitch)
                            .with_relatives(target.relatives);
                    transition.as_passenger = true;
                    if self.change_level(connection, transition) != LevelChange::Moved {
                        continue;
                    }
                    if let Some(player) = self.players.get_mut(&connection) {
                        player.set_vehicle(Some(new_id));
                    }
                    self.in_level(arrival.level, false, |state| {
                        // `addPassenger`'s order: a player goes first unless the first
                        // passenger already is one.
                        let first_is_player = state
                            .block_changes
                            .context
                            .entities
                            .get(new_id)
                            .and_then(|vehicle| vehicle.base.passenger_ids.first().copied())
                            .is_some_and(|first| {
                                state.players.values().any(|p| p.entity_id() == first)
                            });
                        state.block_changes.context.entities.note_player(entity_id);
                        if let Some(vehicle) = state.block_changes.context.entities.get_mut(new_id)
                            && !vehicle.base.passenger_ids.contains(&entity_id)
                        {
                            if vehicle.base.passenger_ids.is_empty() || first_is_player {
                                vehicle.base.passenger_ids.push(entity_id);
                            } else {
                                vehicle.base.passenger_ids.insert(0, entity_id);
                            }
                        }
                    });
                }
            }
        }
        let transition =
            LevelTransition::new(arrival.level, arrival.pos, arrival.yaw, arrival.pitch)
                .with_relatives(arrival.relatives)
                .with_after(arrival.after);
        self.teleport_spectators(from, id, transition);
        Some(new_id)
    }

    /// A command teleport of the stored entity `id` of level `from` into `level`
    /// (`TeleportCommand.performTeleport` with `Entity.teleportCrossDimension`): the
    /// absolute placement from `pos` and the angles (each an offset from the entity's own
    /// when its flag is in `relatives`) and the portal copy of [`Self::move_entity_cross`].
    /// `performTeleport`'s tail (motion, on the ground) is not applied to the copy: official
    /// 26.3 and 26.4 run it on the removed original. Returns the copy's id in `level`,
    /// `None` when the entity or the level is missing.
    #[allow(
        clippy::too_many_arguments,
        reason = "the command transition's fixed fields"
    )]
    pub(in crate::game) fn teleport_stored_across(
        &mut self,
        from: LevelId,
        id: i32,
        level: LevelId,
        pos: Vec3,
        yaw: f32,
        pitch: f32,
        relatives: i32,
    ) -> Option<i32> {
        let arrival = Arrival {
            level,
            pos,
            yaw,
            pitch,
            relatives,
            missing_respawn_block: false,
            after: AfterTransition::Nothing,
        };
        let change = Placement {
            pos,
            motion: Vec3::ZERO,
            yaw,
            pitch,
        };
        self.move_entity_cross(from, id, &arrival, change)
    }

    /// `ThrownEnderpearl.teleport`'s `placePortalTicket` on the block the pearl `id` of the
    /// level worked on arrived at.
    fn pearl_arrival_ticket(&mut self, id: i32) {
        if let Some(entity) = self.block_changes.context.entities.get(id) {
            let chunk = containing(entity.base.pos).chunk();
            self.world.chunks.add_portal_ticket(chunk);
        }
    }

    /// `teleportSameDimension` of the stored entity `id` in the level worked on: the new
    /// placement, then `teleport_entity` to its viewers (none for an unsimulated living one).
    fn teleport_stored(&mut self, id: i32, change: Placement, relatives: i32) {
        let context = &mut self.block_changes.context;
        let Some(entity) = context.entities.get_mut(id) else {
            return;
        };
        let source = Placement {
            pos: entity.base.pos,
            motion: entity.base.motion,
            yaw: entity.base.yaw,
            pitch: entity.base.pitch,
        };
        let placed = forcer::calculate_absolute(source, change, relatives);
        place_base(&mut entity.base, placed);
        // `PrimedTnt.teleport`: a TNT the portal moved remembers it.
        plank_game::entity::tnt::mark_used_portal(entity);
        let living = plank_game::entity::types::info(entity.base.type_id).is_some_and(|i| i.living);
        context.entities.moved(id);
        if !living {
            context
                .events
                .entities
                .push(EntityEvent::TeleportEntity { id });
        }
        self.drain_entity_events();
    }
}

/// `teleportSetPosition`: the position, angles and motion, with the old position and angles
/// following.
fn place_base(base: &mut plank_game::entity::EntityBase, placed: Placement) {
    base.pos = placed.pos;
    base.old_pos = placed.pos;
    base.forget_known_position();
    if placed.yaw.is_finite() {
        base.yaw = placed.yaw;
    }
    if placed.pitch.is_finite() {
        base.pitch = placed.pitch;
    }
    base.old_yaw = base.yaw;
    base.old_pitch = base.pitch;
    base.motion = placed.motion;
}
