//! `player_action` digging (actions 0–3): the rules' [`DigState`] driven from the packet
//! handler and the tick, its direct replies sent, every packet acknowledged (D12, BI §1.3).

use std::time::Instant;

use plank_game::interaction::dig::{DigAction, DigOutcome, DigReply, DigState, TickWork};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{BlockChangedAck, BlockUpdate, SystemChat};
use plank_protocol::types::VarInt;
use plank_types::text::{NamedColor, TextColor, TranslationArg};
use plank_types::{BlockPos, TextComponent};
use tracing::debug;

use super::super::ServerState;
use super::super::broadcast::block_entity_packet;
use super::limits::check_sequence;
use super::{crack_blocks, dig_blocks};

impl ServerState {
    /// One digging packet: Paper's `handlePlayerAction` for actions 0–3.
    pub(super) fn handle_dig(
        &mut self,
        connection: ConnectionId,
        action: DigAction,
        pos: BlockPos,
        face: u8,
        sequence: i32,
    ) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        // `hasClientLoaded`: nothing happens, not even the acknowledgement.
        if !player.client_loaded() {
            return;
        }
        let now_tick = self.lag_tick(Instant::now());
        let main_hand = self.main_hand(connection);
        let Some(digger) = self.digger_of(connection, &main_hand) else {
            return;
        };
        let mut dig = self
            .interaction
            .digs
            .remove(&connection)
            .unwrap_or_else(|| DigState::new(now_tick));
        let outcome = {
            let (mut view, random) = dig_blocks(self);
            dig.handle(&mut view, random, &digger, action, pos, face)
        };
        self.interaction.digs.insert(connection, dig);
        self.apply_debug_stick(
            connection,
            outcome.held_item.clone(),
            outcome.message.clone(),
        );
        let ack_now = self.send_replies(connection, &outcome);
        self.damage_main_hand(connection, outcome.tool_damage);
        self.break_exhaustion(connection, outcome.exhaustion);
        // `ackBlockChangesUpTo` after the action (also for ignored packets); a negative
        // sequence kicks (Paper).
        if !check_sequence(&mut self.block_changes, connection, sequence) {
            if let Some(player) = self.players.get_mut(&connection) {
                player.kick(TextComponent::text("Expected packet sequence nr >= 0"));
            }
            return;
        }
        if let Some(pos) = ack_now {
            self.ack_now_with_block_entity(connection, pos);
        }
    }

    /// One player's digging tick.
    pub(super) fn tick_dig(&mut self, connection: ConnectionId, now_tick: i32) {
        let Some(state) = self.interaction.digs.get_mut(&connection) else {
            return;
        };
        let work = state.tick_work();
        // Most players who ever dug are idle: their tick reads no world.
        if work == TickWork::Idle {
            state.tick_idle(now_tick);
            return;
        }
        let Some(mut dig) = self.interaction.digs.remove(&connection) else {
            return;
        };
        let main_hand = self.main_hand(connection);
        let Some(digger) = self.digger_of(connection, &main_hand) else {
            return;
        };
        let outcome = {
            let (mut view, random) = if work == TickWork::Delayed {
                dig_blocks(self)
            } else {
                crack_blocks(self)
            };
            dig.tick(&mut view, random, &digger, now_tick)
        };
        self.interaction.digs.insert(connection, dig);
        self.apply_debug_stick(
            connection,
            outcome.held_item.clone(),
            outcome.message.clone(),
        );
        self.send_replies(connection, &outcome);
        self.damage_main_hand(connection, outcome.tool_damage);
        self.break_exhaustion(connection, outcome.exhaustion);
    }

    /// The debug stick's left-click: its message above the hotbar, and the held stack it
    /// changed (the component is persistent only, so nothing is resent).
    fn apply_debug_stick(
        &mut self,
        connection: ConnectionId,
        held: Option<plank_items::ItemStack>,
        message: Option<(&'static str, Vec<String>)>,
    ) {
        if let Some((key, args)) = message {
            self.send_player_message(connection, key, &args, true);
        }
        if let Some(stack) = held
            && let Some(player) = self.players.get_mut(&connection)
        {
            player.inventory_mut().items.set_main_hand(stack);
        }
    }

    /// `Block.playerDestroy`'s 0.005 of food exhaustion for the digger (creative and
    /// spectator players are spared, as in `causeFoodExhaustion`).
    fn break_exhaustion(&mut self, connection: ConnectionId, amount: f32) {
        if amount <= 0.0 {
            return;
        }
        if let Some(player) = self.players.get_mut(&connection) {
            let invulnerable = matches!(
                player.game_mode(),
                plank_types::GameMode::Creative | plank_types::GameMode::Spectator
            );
            plank_game::living::food::cause_food_exhaustion(
                player.living_mut(),
                invulnerable,
                amount,
            );
        }
    }

    /// Sends the digger's direct replies in order; returns the position whose block entity
    /// must follow an immediate acknowledgement (Paper), if any.
    fn send_replies(&mut self, connection: ConnectionId, outcome: &DigOutcome) -> Option<BlockPos> {
        let mut ack_now = None;
        for reply in &outcome.replies {
            match *reply {
                DigReply::BlockUpdate(pos) => {
                    let state = self.block_state(pos);
                    if let Some(player) = self.players.get_mut(&connection) {
                        player.send(&BlockUpdate {
                            pos,
                            state: VarInt(i32::from(state)),
                        });
                    }
                }
                DigReply::SpawnProtection(pos) => {
                    if let Some(player) = self.players.get_mut(&connection) {
                        player.send(&SystemChat {
                            content: spawn_protection_message(pos),
                            overlay: true,
                        });
                    }
                }
                DigReply::AckNowWithBlockEntity(pos) => ack_now = Some(pos),
                DigReply::BlockEntity(pos) => self.send_block_entity(connection, pos),
            }
        }
        ack_now
    }

    /// The `block_entity_data` of `pos` to the player, when its block entity has an update
    /// packet.
    fn send_block_entity(&mut self, connection: ConnectionId, pos: BlockPos) {
        let packet = self
            .world
            .chunks
            .get(pos.chunk())
            .and_then(|chunk| block_entity_packet(chunk, pos, self.block_state(pos)));
        if let (Some(packet), Some(player)) = (packet, self.players.get_mut(&connection)) {
            player.send(&packet);
        }
    }

    /// Paper's "send block entities after destroy prediction": the pending acknowledgement now
    /// (instead of at the end of the tick), then the block entity data of `pos`.
    fn ack_now_with_block_entity(&mut self, connection: ConnectionId, pos: BlockPos) {
        let mut acks = self.block_changes.take_acks();
        let sequence = acks.remove(&connection);
        for (other, sequence) in acks {
            self.block_changes.ack(other, sequence);
        }
        let packet = self
            .world
            .chunks
            .get(pos.chunk())
            .and_then(|chunk| block_entity_packet(chunk, pos, self.block_state(pos)));
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        if let Some(sequence) = sequence {
            player.send(&BlockChangedAck {
                sequence: VarInt(sequence),
            });
        }
        if let Some(packet) = packet {
            player.send(&packet);
        } else {
            debug!("no block entity data to resend at {pos}");
        }
    }

    /// The state at `pos` (air when not loaded).
    fn block_state(&self, pos: BlockPos) -> u16 {
        // `& 15` keeps 0..=15.
        #[allow(clippy::cast_sign_loss)]
        let (x, z) = ((pos.x & 15) as usize, (pos.z & 15) as usize);
        self.world
            .chunks
            .get(pos.chunk())
            .map_or(0, |chunk| chunk.block(x, pos.y, z))
    }
}

/// `ServerPlayer.sendSpawnProtectionMessage`: `build.spawn_protection` with the position as
/// `x, y, z`, red.
pub(crate) fn spawn_protection_message(pos: BlockPos) -> TextComponent {
    TextComponent::translatable_with(
        "build.spawn_protection",
        vec![TranslationArg::Component(TextComponent::text(format!(
            "{}, {}, {}",
            pos.x, pos.y, pos.z
        )))],
    )
    .color(TextColor::Named(NamedColor::Red))
}
