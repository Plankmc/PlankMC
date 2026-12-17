//! Fall distance and fall damage from move packets (M10 design D25): `doCheckFallDamage` with
//! the client's delta and ground flag, the supporting block's `fall_on`, the resets, and
//! `causeFallDamage` with `safe_fall_distance` and `fall_damage_multiplier`; the movement
//! exhaustion of each accepted move (swimming, under water, on water, sprinting, jumps).
//!
//! The move handler (`player/movement.rs`) records each accepted move; the packet dispatch
//! then runs [`ServerState::after_move_packet`], which checks the falls in order.
//!
//! The impulse context (M10b B29; `LivingEntity.causeFallDamage`): while a player has an
//! impact position (a wind charge's explosion, the mace's smash), a landing counts at most
//! `impact.y − y` of the fall the block's `fall_on` asked for; landing at or above the impact
//! resets the context, below it only once the grace is spent; any fall damage resets it. Each
//! accepted move that ends on the ground then tries the reset (`tryResetCurrentImpulseContext`:
//! only once the grace is 0).
//!
//! Paper's order for a damaging landing: the hurt first, then (only when it went through) the
//! small or big fall sound and the block's fall sound (volume × 0.5, pitch × 0.75), to the
//! other players only (S13, S11). The landing's block dust (`level_particles` of the landing
//! block) goes to everyone within 32 blocks before the hurt (D31, S11).

use plank_game::attribute::definitions::names::SAFE_FALL_DISTANCE;
use plank_game::entity::EntityRef;
use plank_game::entity::physics::{fluid, inside, support};
use plank_game::living::tick::{self, FallCheck, MoveKind};
use plank_game::world::BlockWorld;
use plank_ports::ConnectionId;
use plank_protocol::encode_packet;
use plank_protocol::packets::play::particles::{
    LevelParticles, ParticleOptions, particle_randomization,
};
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, Vec3};

use super::super::ServerState;
use super::Player;

impl ServerState {
    /// The fall checks and movement exhaustion of the moves `connection`'s last packet made
    /// (called by the packet dispatch after a handled packet).
    pub(in crate::game) fn after_move_packet(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let moves = std::mem::take(&mut player.movement.vitals.fall_moves);
        // M10b FX2: the moves' step sounds to the other players first (`Entity.move` plays
        // them before the fall check).
        for step in player.take_step_sounds() {
            self.send_sound_near(
                Some(connection),
                step.sound,
                step.pos,
                step.volume,
                step.pitch,
            );
        }
        self.flush_player_game_events(connection);
        for (from, to, was_on_ground, on_ground, moved_upwards) in moves {
            // 26.4 `ServerPlayer.fallDamageResettingHack`: a descending client move resets
            // the fall distance on a portal or a clipping `#fall_damage_resetting` block.
            if plank_data::game_data::current() == plank_data::GameVersion::V26_4 && to.y < from.y {
                self.reset_fall_path(connection, from, to);
            }
            self.move_exhaustion(connection, from, to, was_on_ground, on_ground);
            // 26.4: a fluid touched while moving (water) zeroes the fall of this move.
            let fall_multiplier =
                if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
                    self.fall_fluid_multiplier(connection, from, to)
                } else {
                    1.0
                };
            self.check_fall_damage(connection, to.y - from.y, on_ground, fall_multiplier);
            // `handleMovePlayer`: any upward move (a jump, a climb) resets the fall distance.
            if moved_upwards && let Some(player) = self.players.get_mut(&connection) {
                player.living_mut().fall_distance = 0.0;
            }
            if on_ground {
                self.try_reset_impulse(connection);
            }
        }
    }

    /// 26.4's fluid fall multiplier of the move from `from` to `to`: 0 when the player's box
    /// touches water on the way (even leaving it), else 1. Lava's 0.5 while inside is the
    /// fluid-multiplier row, still open.
    fn fall_fluid_multiplier(&mut self, connection: ConnectionId, from: Vec3, to: Vec3) -> f32 {
        let Some(player) = self.players.get(&connection) else {
            return 1.0;
        };
        let box_from = player.pose_box(from);
        let box_to = player.pose_box(to);
        let world = self.level_blocks();
        if inside::touched_zero_fall_fluid(&world, from, to, &box_from, &box_to) {
            0.0
        } else {
            1.0
        }
    }

    /// 26.4 `ServerPlayer.fallDamageResettingHack`: walking the blocks the player's box
    /// overlaps between `from` and `to`, an end portal, an end gateway or a nether portal
    /// (with `players_nether_portal_default_delay` 0), or a `#fall_damage_resetting` block
    /// whose inside shape the position path enters, resets the fall distance.
    fn reset_fall_path(&mut self, connection: ConnectionId, from: Vec3, to: Vec3) {
        // The official reads the box at the end of each move, not of the packet batch.
        let Some(area) = self
            .players
            .get(&connection)
            .map(|player| player.pose_box(to))
        else {
            return;
        };
        let portal_delay_zero = self
            .world
            .level_state
            .rules()
            .get_int("players_nether_portal_default_delay")
            == Some(0);
        let mut reset = false;
        {
            let world = self.level_blocks();
            inside::for_each_block_intersected_between(from, to, &area, &mut |pos, _| {
                let state = world.state(pos);
                let name = plank_game::blocks::families::state::name(state);
                let portal = name == "minecraft:end_portal"
                    || name == "minecraft:end_gateway"
                    || (name == "minecraft:nether_portal" && portal_delay_zero);
                let resets = plank_game::blocks::families::state::in_tag(
                    state,
                    "minecraft:fall_damage_resetting",
                ) && centre_enters(state, pos, from, to);
                if portal || resets {
                    reset = true;
                    return false;
                }
                true
            });
        }
        if reset && let Some(player) = self.players.get_mut(&connection) {
            player.living_mut().fall_distance = 0.0;
        }
    }

    /// Hands the movement game events `connection`'s moves posted to the level's listeners
    /// (the step, swim and bounce events of `Entity.move`).
    pub(in crate::game) fn flush_player_game_events(&mut self, connection: ConnectionId) {
        let events = match self.players.get_mut(&connection) {
            Some(player) => player.take_game_events(),
            None => return,
        };
        if events.is_empty() {
            return;
        }
        let mut world = self.level_blocks();
        for event in events {
            world.post_game_event(event.event, event.origin, &event.context);
        }
    }

    /// `tryResetCurrentImpulseContext` after a move on the ground (B29): the context resets
    /// once its grace is 0.
    fn try_reset_impulse(&mut self, connection: ConnectionId) {
        if let Some(player) = self.players.get_mut(&connection) {
            let impulse = &mut player.living_mut().impulse;
            if impulse.grace == 0 {
                impulse.reset();
            }
        }
    }

    /// `checkMovementStatistics` and the jump (`jumpFromGround`) of one accepted move: food
    /// exhaustion, through `causeFoodExhaustion` (none with the abilities' invulnerability).
    fn move_exhaustion(
        &mut self,
        connection: ConnectionId,
        from: Vec3,
        to: Vec3,
        was_on_ground: bool,
        on_ground: bool,
    ) {
        let sprinting = self.tracking.is_sprinting(connection);
        let facts = self.player_facts();
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let entity_id = player.entity_id();
        let flying = player.is_flying();
        let swimming = player.is_swimming();
        let invulnerable = player.abilities.invulnerable;
        let (eyes_in_water, in_water) = {
            let mut world = self.level_blocks();
            facts
                .iter()
                .find(|f| f.entity_id == entity_id)
                .map_or((false, false), |own| {
                    let heights =
                        fluid::update_fluid_state(&mut world, EntityRef::Player(entity_id));
                    (fluid::eyes_in_water_at(&world, own.eyes), heights.in_water)
                })
        };
        let delta = Vec3::new(to.x - from.x, to.y - from.y, to.z - from.z);
        let mut exhaustion = tick::movement_exhaustion(
            delta,
            MoveKind {
                swimming,
                eyes_in_water,
                in_water,
                on_ground,
                sprinting,
                flying,
            },
        );
        // `handleMovePlayer`: leaving the ground upwards is a jump.
        if was_on_ground && !on_ground && delta.y > 0.0 {
            exhaustion += tick::jump_exhaustion(sprinting);
        }
        if exhaustion > 0.0
            && !invulnerable
            && let Some(player) = self.players.get_mut(&connection)
        {
            player.living.food.add_exhaustion(exhaustion);
        }
    }

    /// `doCheckFallDamage` for `connection`'s accepted move by `delta_y` with `on_ground`:
    /// the fall distance grows while falling (the landing move's own delta included), resets
    /// in water, while flying and with slow falling or levitation, and a landing runs the
    /// supporting block's `fall_on` and `causeFallDamage`. `fall_multiplier` is 26.4's fluid
    /// multiplier of the move (0 when water was touched on the way).
    pub(in crate::game) fn check_fall_damage(
        &mut self,
        connection: ConnectionId,
        delta_y: f64,
        on_ground: bool,
        fall_multiplier: f32,
    ) {
        let facts = self.player_facts();
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let entity_id = player.entity_id();
        let flying = player.is_flying();
        let Some(own) = facts.iter().find(|f| f.entity_id == entity_id).copied() else {
            return;
        };
        let stepping_carefully = self
            .players
            .get(&connection)
            .is_some_and(Player::shift_key_down);
        let outcome = self.with_player_living(connection, &facts, |state, _body, ctx| {
            let world = ctx.world();
            if !world.is_loaded(tick::block_containing(own.feet)) {
                return None;
            }
            let heights = fluid::update_fluid_state(world, EntityRef::Player(entity_id));
            let in_water = heights.in_water;
            // 26.4: lava halves the fall while the player is in it (water is 0).
            let fall_multiplier = if heights.in_lava {
                fall_multiplier.min(0.5)
            } else {
                fall_multiplier
            };
            let has = |name: &str| {
                plank_items::registry::id_of("minecraft:mob_effect", name)
                    .is_some_and(|effect| state.effects.has(effect))
            };
            let reset = flying || has("minecraft:slow_falling") || has("minecraft:levitation");
            let before = state.fall_distance;
            match tick::check_fall(
                state.fall_distance,
                delta_y,
                on_ground,
                in_water,
                reset,
                fall_multiplier,
            ) {
                FallCheck::Falling(distance) => {
                    state.fall_distance = distance;
                    None
                }
                FallCheck::Landed(distance) => {
                    state.fall_distance = distance;
                    let below = [
                        own.bounding_box[0],
                        own.bounding_box[1] - 1.0E-6,
                        own.bounding_box[2],
                        own.bounding_box[3],
                        own.bounding_box[1],
                        own.bounding_box[5],
                    ];
                    let supporting = support::supporting_block(world.as_dyn(), &below);
                    let pos = support::on_pos(
                        world.as_dyn(),
                        own.feet,
                        supporting,
                        support::LEGACY_OFFSET,
                    );
                    let block = world.state(pos);
                    // `LivingEntity.checkFallDamage`: the dust uses the distance before the
                    // landing move's delta.
                    let safe = state.attributes.value(SAFE_FALL_DISTANCE);
                    let dust = landing_dust(before, safe, block, own.feet, pos);
                    let behaviour = world.behaviour();
                    let mut fall = behaviour.fall_on(
                        world,
                        block,
                        pos,
                        EntityRef::Player(entity_id),
                        distance,
                    );
                    // `Entity.checkFallDamage` after `LivingEntity`'s dust and the block's
                    // `fallOn`: `hit_ground` at the player's position with the supporting
                    // block's state (or the on-state).
                    let hit_state = supporting.map_or(block, |supporting| world.state(supporting));
                    let context = plank_game::world::game_event::GameEventContext::of(
                        EntityRef::Player(entity_id),
                    )
                    .with_flags(plank_game::world::game_event::SourceFlags {
                        spectator: false,
                        stepping_carefully,
                        dampens_vibrations: false,
                    })
                    .with_state(hit_state);
                    world.post_game_event(
                        plank_game::world::game_event::GameEvent::HIT_GROUND,
                        own.feet,
                        &context,
                    );
                    // B29: the impact caps the fall; the landing may reset the context.
                    if state.impulse.impact.is_some() {
                        fall.distance = state.impulse.effective_fall(fall.distance, own.feet.y);
                        state.impulse.on_landing(own.feet.y);
                    }
                    // `causeFallDamage` runs inside `fallOn`, before the reset, so the combat
                    // entry records the fall distance (the fall death messages).
                    let (damage, hurt) = tick::cause_fall_damage(state, ctx, &fall);
                    if damage > 0 {
                        state.impulse.reset();
                    }
                    state.fall_distance = 0.0;
                    Some((damage, hurt, block, dust))
                }
            }
        });
        let Some((landing, events)) = outcome else {
            return;
        };
        if let Some((_, _, _, Some(dust))) = &landing {
            self.send_level_particles(dust);
        }
        self.apply_living_events(connection, events);
        if let Some((damage, true, block, _)) = landing {
            self.fall_sounds(connection, own.feet, damage, block);
        }
    }

    /// `ServerLevel.sendParticles`: `packet` to every player strictly within 32 blocks, in
    /// connection order.
    fn send_level_particles(&mut self, packet: &LevelParticles) {
        let Ok(bytes) = encode_packet(packet).map(bytes::Bytes::from) else {
            return;
        };
        let at = Vec3::new(packet.x, packet.y, packet.z);
        // M12: only the players of the level worked on (a movement packet does not set the
        // other levels' players aside).
        let level = self.world.level;
        let mut targets: Vec<ConnectionId> = self
            .players
            .iter()
            .filter(|(_, p)| p.level() == level)
            .filter(|(_, p)| p.pos().distance_squared(at) < DUST_RANGE * DUST_RANGE)
            .map(|(id, _)| *id)
            .collect();
        targets.sort_unstable();
        for target in targets {
            if let Some(player) = self.players.get_mut(&target) {
                player.send_bytes(&bytes);
            }
        }
    }

    /// The fall sounds of a damaging landing, to the other players: the small or big fall
    /// (1.0, 1.0), then the block's fall sound (volume × 0.5, pitch × 0.75).
    fn fall_sounds(&mut self, connection: ConnectionId, feet: Vec3, damage: i32, block: u16) {
        if let Some(sound) =
            plank_items::registry::id_of("minecraft:sound_event", tick::fall_sound(damage))
        {
            self.send_sound_near(Some(connection), sound, feet, 1.0, 1.0);
        }
        if !plank_data::blocks::is_air(block)
            && let Some(physics) = plank_data::physics::state(block)
        {
            let sound_type = physics.sound_type();
            self.send_sound_near(
                Some(connection),
                sound_type.fall_sound,
                feet,
                sound_type.volume * 0.5,
                sound_type.pitch * 0.75,
            );
        }
    }
}

/// `state.getEntityInsideCollisionShape(...).clip(from, to, pos) != null`: the position path
/// enters the block's inside shape (the full cube unless the block overrides it).
fn centre_enters(state: u16, pos: BlockPos, from: Vec3, to: Vec3) -> bool {
    let at = |b: &[f64; 6]| {
        [
            b[0] + f64::from(pos.x),
            b[1] + f64::from(pos.y),
            b[2] + f64::from(pos.z),
            b[3] + f64::from(pos.x),
            b[4] + f64::from(pos.y),
            b[5] + f64::from(pos.z),
        ]
    };
    match inside::inside_shape(state) {
        None => inside::clip(&at(&[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]), from, to).is_some(),
        Some(boxes) => boxes
            .iter()
            .any(|b| inside::clip(&at(b), from, to).is_some()),
    }
}

/// How far the landing dust reaches (`ServerLevel.sendParticles` without the override).
const DUST_RANGE: f64 = 32.0;

/// The landing dust of `LivingEntity.checkFallDamage`: when the fall power
/// `floor(distance + 1e-6 − safe)` is positive and the landing block is not air, a burst of
/// the block's particles at the feet (pulled to the landing block's edge when it is a
/// neighbour), `150 × min(0.2 + power / 15, 2.5)` of them with speed 0.15.
fn landing_dust(
    distance: f64,
    safe: f64,
    block: u16,
    feet: Vec3,
    pos: BlockPos,
) -> Option<LevelParticles> {
    let power = (distance + 1.0E-6 - safe).floor().max(0.0);
    if distance <= 0.0 || power <= 0.0 || plank_data::blocks::is_air(block) {
        return None;
    }
    let (mut x, mut z) = (feet.x, feet.z);
    #[allow(clippy::cast_possible_truncation, reason = "Java's floor to int")]
    let feet_block = (feet.x.floor() as i32, feet.z.floor() as i32);
    if (pos.x, pos.z) != feet_block {
        let x_diff = x - f64::from(pos.x) - 0.5;
        let z_diff = z - f64::from(pos.z) - 0.5;
        let max_diff = x_diff.abs().max(z_diff.abs());
        x = f64::from(pos.x) + 0.5 + x_diff / max_diff * 0.5;
        z = f64::from(pos.z) + 0.5 + z_diff / max_diff * 0.5;
    }
    let scale = (f64::from(0.2_f32) + power / 15.0).min(2.5);
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's `(int)`")]
    let count = (150.0 * scale) as i32;
    Some(LevelParticles {
        particle: ParticleOptions::Block(VarInt(i32::from(block))),
        override_limiter: false,
        always_show: false,
        x,
        y: feet.y,
        z,
        x_dist: 0.0,
        y_dist: 0.0,
        z_dist: 0.0,
        x_max_speed: 0.15,
        y_max_speed: 0.15,
        z_max_speed: 0.15,
        count: VarInt(count),
        randomization: VarInt(particle_randomization::DEFAULT),
    })
}

#[cfg(test)]
mod tests;
