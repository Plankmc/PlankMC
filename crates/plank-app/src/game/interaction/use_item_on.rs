//! `use_item_on`: Paper's `handleUseItemOn` (BI §1.7, §2.1; D13).
//!
//! In order: Paper's spam limiter drops the packet **before** the acknowledgement; a client
//! that has not loaded is ignored; the sequence is acknowledged (a negative one kicks); a
//! non-finite hit, a block out of reach (+1 block) or a hit location more than one block from
//! the clicked block's centre end the handling silently. For a block within the build height,
//! spawn protection sends its overlay and the world border refuses quietly; otherwise the
//! rules run ([`plank_game::interaction::use_on::use_item_on`]): block use, then the item,
//! with Paper's capture and replay.
//!
//! What the player sees, in order: the sign editor (`block_update` of the sign and
//! `open_sign_editor`) when a sign was placed or clicked; the world events of the use right
//! away (the place sound for the others, ...); then, twice (vanilla's handler repeats the
//! block), either the `build.tooHigh` overlay — a top-face click at the build limit with a
//! block item that did nothing — or the arm swing of a successful use; finally the two resync
//! `block_update`s of the clicked block and the block next to the clicked face. The placed
//! block reaches everybody with the next chunk broadcast, then the acknowledgement.
//!
//! Containers (package M) plug in at [`container_use`].

use plank_data::shapes::{Aabb, Face};
use plank_game::interaction::place::block_of_item;
use plank_game::interaction::place_context::{Hand, Hit, Placer};
use plank_game::interaction::rules::{
    DEFAULT_BLOCK_INTERACTION_RANGE, STANDING_EYE_HEIGHT, SpawnProtection,
    within_block_interaction_range, within_world_border,
};
use plank_game::interaction::use_on::{
    self, InteractionResult, SwingSource, UseContext, UseOutcome, UseReply,
};
use plank_game::world::BlockWorld;
use plank_items::ItemStack;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::block::InteractionHand;
use plank_protocol::packets::play::entity::{hand, swing_type};
use plank_protocol::packets::play::{
    BlockUpdate, OpenSignEditor, SignSide, SwingAnimation, SystemChat, UseItemOn,
};
use plank_protocol::types::VarInt;
use plank_types::text::{NamedColor, TextColor, TranslationArg};
use plank_types::{BlockPos, TextComponent, Vec3};

use super::super::ServerState;
use super::super::block_world::LevelBlocks;
use super::dig::spawn_protection_message;
use super::limits::{INCOMING_PACKET_THRESHOLD_MS, check_sequence};

/// Eye height of a crouching player.
const CROUCHING_EYE_HEIGHT: f64 = 1.27;
/// Half the width of a player's bounding box.
const PLAYER_HALF_WIDTH: f64 = 0.3;
/// Height of a standing player's bounding box.
const STANDING_HEIGHT: f64 = 1.8;
/// Height of a crouching player's bounding box.
const CROUCHING_HEIGHT: f64 = 1.5;
/// `ServerGamePacketListenerImpl`'s hit-location tolerance around the clicked block's centre.
const MAX_HIT_DISTANCE_FROM_CENTER: f64 = 1.000_000_1;
/// Duration of the default arm swing.
const SWING_DURATION: i32 = 6;

/// What the handler sends after the use, once per repeated block of vanilla's handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AfterUse {
    /// `build.tooHigh` overlay with the build limit.
    TooHigh,
    /// The arm swing of a successful use.
    Swing(SwingSource),
    /// Nothing.
    Nothing,
}

/// One of the two "build limit or swing" blocks of `handleUseItemOn`.
pub(crate) fn after_use(
    face: Face,
    result: InteractionResult,
    y: i32,
    max_y: i32,
    placement_attempt: bool,
) -> AfterUse {
    if face == Face::Up && !result.consumes_action() && y >= max_y && placement_attempt {
        AfterUse::TooHigh
    } else if result.swing() == SwingSource::None {
        AfterUse::Nothing
    } else {
        AfterUse::Swing(result.swing())
    }
}

/// `wasBlockPlacementAttempt`: a block item or a bucket.
pub(crate) fn was_block_placement_attempt(stack: &ItemStack) -> bool {
    if stack.is_empty() {
        return false;
    }
    let name = stack.item().name();
    block_of_item(stack).is_some() || (name.ends_with("bucket") && name != "minecraft:milk_bucket")
}

/// The `build.tooHigh` overlay (`ServerPlayer.sendBuildLimitMessage`): red, with the limit.
pub(crate) fn too_high_message(max_y: i32) -> TextComponent {
    TextComponent::translatable_with("build.tooHigh", vec![TranslationArg::Int(max_y)])
        .color(TextColor::Named(NamedColor::Red))
}

impl ServerState {
    /// The limiter, the loaded check and the acknowledgement shared by `use_item_on` and
    /// `use_item`. `false` when the packet must not be handled further.
    pub(super) fn admit_use_packet(&mut self, connection: ConnectionId, sequence: i32) -> bool {
        let Some(player) = self.players.get(&connection) else {
            return false;
        };
        // Paper's limiter runs first: a dropped packet is not even acknowledged.
        let now = u64::try_from(super::super::now_ms()).unwrap_or(0);
        let limiter = self.interaction.place_limits.entry(connection).or_default();
        if !limiter.check(now, INCOMING_PACKET_THRESHOLD_MS) {
            return false;
        }
        if !player.client_loaded() {
            return false;
        }
        if !check_sequence(&mut self.block_changes, connection, sequence) {
            if let Some(player) = self.players.get_mut(&connection) {
                player.kick(TextComponent::text("Expected packet sequence nr >= 0"));
            }
            return false;
        }
        true
    }

    /// The rules' view of a player using an item, looking at `yaw`/`pitch`.
    pub(super) fn placer_of(
        &self,
        connection: ConnectionId,
        yaw: f32,
        pitch: f32,
    ) -> Option<Placer> {
        let player = self.players.get(&connection)?;
        let feet = player.pos();
        let crouching = self.tracking.is_crouching(connection);
        let eye_height = if crouching {
            CROUCHING_EYE_HEIGHT
        } else {
            STANDING_EYE_HEIGHT
        };
        let uuid = player.uuid();
        Some(Placer {
            entity_id: player.entity_id(),
            uuid: uuid.as_u128(),
            mode: player.game_mode(),
            yaw,
            pitch,
            eyes: Vec3::new(feet.x, feet.y + eye_height, feet.z),
            feet,
            // `isShiftKeyDown`, read from the crouching pose (a flying player does not crouch).
            secondary_use: crouching,
            op_level: self.op_level(uuid),
        })
    }

    /// The stack in a hand for the rules (a locked stack counts as empty).
    pub(super) fn hand_stack(&self, connection: ConnectionId, hand: Hand) -> ItemStack {
        self.players
            .get(&connection)
            .map_or_else(ItemStack::default, |player| match hand {
                Hand::Main => player.main_hand_stack(),
                Hand::Off => player.off_hand_stack(),
            })
    }

    /// Writes a hand's stack back after a use changed it (locked slots are never written).
    pub(super) fn store_hand_stack(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        stack: ItemStack,
    ) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let items = &mut player.inventory_mut().items;
        match hand {
            Hand::Main => {
                items.set_main_hand(stack);
            }
            Hand::Off => {
                if !items.off_hand().is_locked() {
                    items.set_stack(OFF_HAND_INDEX, stack);
                }
            }
        }
    }

    /// Bounding boxes of the players that block building (not spectators).
    fn building_obstacles(&self) -> Vec<Aabb> {
        self.players
            .values()
            .filter(|p| !p.is_spectator())
            .map(|p| {
                let pos = p.pos();
                let height = if self.tracking.is_crouching(p.connection_id()) {
                    CROUCHING_HEIGHT
                } else {
                    STANDING_HEIGHT
                };
                [
                    pos.x - PLAYER_HALF_WIDTH,
                    pos.y,
                    pos.z - PLAYER_HALF_WIDTH,
                    pos.x + PLAYER_HALF_WIDTH,
                    pos.y + height,
                    pos.z + PLAYER_HALF_WIDTH,
                ]
            })
            .collect()
    }

    /// Sends the world outbox now (sounds and level events of a use reach the other players
    /// before the arm swings, like Paper's immediate sends); item spawns follow.
    pub(super) fn flush_world_events(&mut self) {
        self.prepare_world_outbox();
        let items =
            super::super::broadcast::dispatch_events(&mut self.block_changes, &mut self.players);
        self.spawn_from_events(items);
    }

    /// Runs a use with the rules' context: the level (players block building), the sign
    /// editors, the level random and the container hook.
    pub(super) fn run_use<T>(
        &mut self,
        placer: &Placer,
        f: impl FnOnce(&mut LevelBlocks<'_>, &mut UseContext<'_, '_>) -> T,
    ) -> T {
        let obstacles = self.building_obstacles();
        let game_time = self.game_time();
        let online: Vec<u128> = self.players.values().map(|p| p.uuid().as_u128()).collect();
        let mut world = LevelBlocks::new(
            &mut self.world.chunks,
            &mut self.block_changes,
            game_time,
            obstacles,
        );
        let interaction = &mut self.interaction;
        interaction
            .signs
            .retain_existing(&world, &|uuid| online.contains(&uuid));
        let mut containers = container_use;
        let mut context = UseContext {
            placer,
            signs: &mut interaction.signs,
            random: &mut interaction.random.level,
            containers: &mut containers,
        };
        f(&mut world, &mut context)
    }

    /// Sends the direct replies of a use (the sign editor).
    pub(super) fn send_use_replies(&mut self, connection: ConnectionId, outcome: &UseOutcome) {
        for reply in &outcome.replies {
            match *reply {
                UseReply::OpenSignEditor { pos, front } => {
                    let state = self.block_state_or_void(pos);
                    if let Some(player) = self.players.get_mut(&connection) {
                        player.send(&BlockUpdate {
                            pos,
                            state: VarInt(i32::from(state)),
                        });
                        player.send(&OpenSignEditor {
                            pos,
                            side: if front {
                                SignSide::Front
                            } else {
                                SignSide::Back
                            },
                        });
                    }
                }
            }
        }
    }

    /// `swing(hand, sendToSelf)`: viewers get the swing when one may start; a server-side
    /// swing also goes to the player.
    pub(super) fn swing(&mut self, connection: ConnectionId, hand: Hand, source: SwingSource) {
        if source == SwingSource::None {
            return;
        }
        // The tracker swings the main-hand arm for the viewers (an off-hand swing shows as a
        // main-hand one to them).
        self.tracking.swing_main_hand(connection, &mut self.players);
        if source == SwingSource::Server
            && let Some(player) = self.players.get_mut(&connection)
        {
            let packet = SwingAnimation {
                entity_id: VarInt(player.entity_id()),
                hand: VarInt(match hand {
                    Hand::Main => hand::MAIN_HAND,
                    Hand::Off => hand::OFF_HAND,
                }),
                kind: VarInt(swing_type::WHACK),
                duration: VarInt(SWING_DURATION),
            };
            player.send(&packet);
        }
    }

    /// `level.getBlockState(pos)` for a resync: void air outside the build height.
    pub(super) fn block_state_or_void(&self, pos: BlockPos) -> u16 {
        let dimension = self.world.chunks.dimension();
        let y = pos.y - dimension.min_y;
        if y < 0 || y >= dimension.height {
            return plank_data::blocks::default_state("minecraft:void_air").unwrap_or(0);
        }
        // `& 15` keeps 0..=15.
        #[allow(clippy::cast_sign_loss)]
        let (x, z) = ((pos.x & 15) as usize, (pos.z & 15) as usize);
        self.world
            .chunks
            .get(pos.chunk())
            .map_or(0, |chunk| chunk.block(x, pos.y, z))
    }

    /// Paper's `handleUseItemOn`; see the module documentation.
    pub(in crate::game) fn handle_use_item_on(
        &mut self,
        connection: ConnectionId,
        packet: &UseItemOn,
    ) {
        if !self.admit_use_packet(connection, packet.sequence.0) {
            return;
        }
        let hand = match packet.hand {
            InteractionHand::MainHand => Hand::Main,
            InteractionHand::OffHand => Hand::Off,
        };
        let location = packet.hit.location();
        if !(location.x.is_finite() && location.y.is_finite() && location.z.is_finite()) {
            return;
        }
        let pos = packet.hit.pos;
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let Some(placer) = self.placer_of(connection, player.yaw(), player.pitch()) else {
            return;
        };
        if !within_block_interaction_range(placer.eyes, pos, DEFAULT_BLOCK_INTERACTION_RANGE, 1.0) {
            return;
        }
        let center = [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        ];
        if (location.x - center[0]).abs() >= MAX_HIT_DISTANCE_FROM_CENTER
            || (location.y - center[1]).abs() >= MAX_HIT_DISTANCE_FROM_CENTER
            || (location.z - center[2]).abs() >= MAX_HIT_DISTANCE_FROM_CENTER
        {
            return;
        }
        let face = Face::ALL[usize::from(packet.hit.face.min(5))];
        let dimension = self.world.chunks.dimension();
        let max_y = dimension.min_y + dimension.height - 1;
        if pos.y <= max_y {
            let uuid = player.uuid();
            let protection = SpawnProtection {
                spawn: self.world.level_state.spawn().pos,
                radius: self.settings.spawn_protection,
                any_ops: self.admin.snapshot().ops().next().is_some(),
                is_op: self.is_op(uuid),
                in_spawn_dimension: true,
            };
            if protection.protects(pos) {
                if let Some(player) = self.players.get_mut(&connection) {
                    player.send(&SystemChat {
                        content: spawn_protection_message(pos),
                        overlay: true,
                    });
                }
            } else if within_world_border(pos) {
                self.use_on_block(connection, &placer, hand, face, packet, max_y);
            }
        } else if let Some(player) = self.players.get_mut(&connection) {
            player.send(&SystemChat {
                content: too_high_message(max_y),
                overlay: true,
            });
        }
        let next = plank_game::world::relative(pos, face);
        for resync in [pos, next] {
            let state = self.block_state_or_void(resync);
            if let Some(player) = self.players.get_mut(&connection) {
                player.send(&BlockUpdate {
                    pos: resync,
                    state: VarInt(i32::from(state)),
                });
            }
        }
    }

    /// `gameMode.useItemOn` and what the handler does with its result.
    fn use_on_block(
        &mut self,
        connection: ConnectionId,
        placer: &Placer,
        hand: Hand,
        face: Face,
        packet: &UseItemOn,
        max_y: i32,
    ) {
        let before = self.hand_stack(connection, hand);
        let other_hand_empty = self
            .hand_stack(
                connection,
                if hand == Hand::Main {
                    Hand::Off
                } else {
                    Hand::Main
                },
            )
            .is_empty();
        let hit = Hit {
            pos: packet.hit.pos,
            face,
            location: packet.hit.location(),
            inside: packet.hit.inside,
        };
        let mut stack = before.clone();
        let outcome = self.run_use(placer, |world, context| {
            use_on::use_item_on(world, context, hand, &mut stack, other_hand_empty, hit)
        });
        if stack != before {
            self.store_hand_stack(connection, hand, stack);
        }
        self.send_use_replies(connection, &outcome);
        self.flush_world_events();
        let placement_attempt = was_block_placement_attempt(&before);
        for _ in 0..2 {
            match after_use(face, outcome.result, hit.pos.y, max_y, placement_attempt) {
                AfterUse::TooHigh => {
                    if let Some(player) = self.players.get_mut(&connection) {
                        player.send(&SystemChat {
                            content: too_high_message(max_y),
                            overlay: true,
                        });
                    }
                }
                AfterUse::Swing(source) => self.swing(connection, hand, source),
                AfterUse::Nothing => {}
            }
        }
    }
}

/// The inventory index of the off-hand slot.
const OFF_HAND_INDEX: usize = 40;

/// The container hook of block use (`useWithoutItem` of blocks with a menu): package M's
/// `plank_game::container::use_block` is connected here by the lead. Until then no block
/// opens a menu.
fn container_use(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    pos: BlockPos,
    state: u16,
) -> Option<InteractionResult> {
    let _ = (world, placer, pos, state);
    None
}

#[cfg(test)]
mod tests;
