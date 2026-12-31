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
//! accepted move that ends on the ground, in liquid, on a climbable, gliding or spinning
//! then tries the reset (`tryResetCurrentImpulseContext`: only once the grace is 0).
//!
//! A landing whose calculated damage is above 0 hurts first; a hurt that went through pays
//! the impulse reset, the small or big fall sound and the block's fall sound (volume × 0.5,
//! pitch × 0.75), to the other players only, after the hurt (S13, S11). The landing's block dust
//! (`level_particles` of the landing block) goes to everyone within 32 blocks before the
//! hurt (D31, S11).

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
use plank_types::Vec3;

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
        for (from, to, jumped, on_ground, moved_upwards) in moves {
            // 26.4 `ServerPlayer.fallDamageResettingHack`: a descending client move resets
            // the fall distance on a portal or a clipping `#fall_damage_resetting` block.
            if plank_data::game_data::current() == plank_data::GameVersion::V26_4 && to.y < from.y {
                self.reset_fall_path(connection, from, to);
            }
            self.move_exhaustion(connection, from, to, jumped, on_ground);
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
            // `tryResetCurrentImpulseContext` after the move: on the ground, landed in
            // liquid, on a climbable, a spectator, gliding or spinning (26.4).
            if on_ground || self.impulse_reset_move(connection, to) {
                self.try_reset_impulse(connection);
            }
        }
    }

    /// 26.4's fluid fall multiplier of the move from `from` to `to`: 0 when the player's box
    /// touches water on the way (even leaving it), else 1. The mark stays on the player
    /// until the next fluid update (base tick), so a later packet of the tick still sees it.
    fn fall_fluid_multiplier(&mut self, connection: ConnectionId, from: Vec3, to: Vec3) -> f32 {
        let Some(player) = self.players.get(&connection) else {
            return 1.0;
        };
        let already = player.living.touched_water;
        let box_from = player.pose_box(from);
        let box_to = player.pose_box(to);
        let world = self.level_blocks();
        let touched = inside::touched_zero_fall_fluid(&world, from, to, &box_from, &box_to);
        if touched && let Some(player) = self.players.get_mut(&connection) {
            player.living_mut().touched_water = true;
        }
        if already || touched { 0.0 } else { 1.0 }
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
                let resets = plank_game::blocks::families::state::in_static_tag(
                    state,
                    "minecraft:fall_damage_resetting",
                ) && inside::centre_enters(state, pos, from, to);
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

    /// Whether the move ending at `to` tries the impulse reset beyond the on-ground
    /// case: spinning, gliding, a spectator, landed in liquid (the server motion
    /// settled under 1e-5 while in a liquid), or on a climbable block.
    fn impulse_reset_move(&mut self, connection: ConnectionId, to: Vec3) -> bool {
        let Some(player) = self.players.get(&connection) else {
            return false;
        };
        if player.living.spin_attack_ticks > 0 || player.living.fall_flying || player.is_spectator()
        {
            return true;
        }
        let entity_id = player.entity_id();
        let motion_y = player.vitals().body.motion.y;
        let mut world = self.level_blocks();
        let heights = fluid::update_fluid_state(&mut world, EntityRef::Player(entity_id));
        (motion_y < f64::from(1.0e-5_f32) && (heights.in_water || heights.in_lava))
            || plank_game::living::travel::on_climbable(world.as_dyn(), to)
    }

    /// `tryResetCurrentImpulseContext` after a qualifying move (B29): the context resets
    /// once its grace is 0.
    fn try_reset_impulse(&mut self, connection: ConnectionId) {
        if let Some(player) = self.players.get_mut(&connection) {
            let impulse = &mut player.living_mut().impulse;
            if impulse.grace == 0 {
                impulse.reset();
            }
        }
    }

    /// `checkMovementStatistics` and the jump (`jumpFromGround`) of one accepted move: the
    /// movement statistic, the jump statistic, and food exhaustion through
    /// `causeFoodExhaustion` (none with the abilities' invulnerability).
    fn move_exhaustion(
        &mut self,
        connection: ConnectionId,
        from: Vec3,
        to: Vec3,
        jumped: bool,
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
        let passenger = player.vehicle().is_some();
        let crouching = player.shift_key_down() && !flying;
        let fall_flying = player.living.fall_flying;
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
        // `onClimbable` at the move's end, before the ground branch of
        // `checkMovementStatistics` (the exhaustion branch), and the player's own
        // climbable state for the statistic branch.
        let climbable = {
            let world = self.level_blocks();
            plank_game::living::travel::on_climbable(world.as_dyn(), to)
        };
        let kind = MoveKind {
            swimming,
            eyes_in_water,
            in_water,
            climbable,
            on_ground,
            sprinting,
            flying,
            passenger,
            crouching,
            on_climbable: self.on_climbable(connection),
            fall_flying,
        };
        if let Some((stat, amount)) = tick::movement_stat(delta, kind) {
            self.award_stat(connection, plank_game::stat::StatKey::custom(stat), amount);
        }
        let mut exhaustion = tick::movement_exhaustion(delta, kind);
        // `ServerPlayer.jumpFromGround`: the jump statistic and its exhaustion (the
        // invulnerability only skips the exhaustion, not the statistic).
        if jumped {
            self.award_stat(
                connection,
                plank_game::stat::StatKey::custom(plank_game::stat::custom::JUMP),
                1,
            );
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
    #[allow(
        clippy::too_many_lines,
        reason = "the landing pipeline in vanilla order"
    )]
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
        let outcome = self.with_player_living(connection, &facts, |state, body, ctx| {
            let equipment: Vec<plank_items::ItemStack> = plank_game::enchant::EQUIPMENT_ORDER
                .iter()
                .map(|slot| ctx.equipment(*slot).clone())
                .collect();
            let world = ctx.world();
            if !world.is_loaded(tick::block_containing(own.feet)) {
                return (None, Vec::new());
            }
            // 26.4 reads the fluid trackers of the last base tick (water touched on the
            // way already zeroed the passed multiplier). 26.3's `checkFallDamage`
            // calls `updateFluidInteraction` again when the entity is not in water
            // (LivingEntity 26.3 lines 364-367; Entity.updateFluidInteraction at line
            // 1692 resets the fall distance when it now touches water), so a landing
            // move that ends in water counts no fall there; its lava halving stays in
            // the living tick either way.
            let version_26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
            let mut in_water = body.was_touching_water || body.fluid_heights.in_water;
            if !version_26_4 && !in_water {
                in_water = fluid::update_fluid_state(world, EntityRef::Player(entity_id)).in_water;
            }
            let fall_multiplier = if version_26_4 && body.fluid_heights.lava > 0.0 {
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
                    (None, Vec::new())
                }
                FallCheck::Landed(distance) => {
                    state.fall_distance = distance;
                    // `LivingEntity.checkFallDamage`'s first step: the location-based
                    // enchantment effects rerun on the landing, even in the same block.
                    let mut landing_input = tick::TickInput::standing(own.feet);
                    landing_input.eyes = own.eyes;
                    landing_input.bounding_box = own.bounding_box;
                    landing_input.game_mode = own.game_mode;
                    let item_damage = tick::landing_location_effects(
                        state,
                        body,
                        ctx,
                        &landing_input,
                        &equipment,
                    );
                    let world = ctx.world();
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
                    // `LivingEntity.checkFallDamage`: 26.3's dust uses the distance before
                    // the landing move's delta, 26.4 the updated distance.
                    let dust_distance =
                        if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
                            distance
                        } else {
                            before
                        };
                    let safe = state.attributes.value(SAFE_FALL_DISTANCE);
                    let dust = tick::landing_dust(dust_distance, safe, block, own.feet, pos)
                        .map(landing_particles);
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
                    // B29: `causeFallDamage` runs inside `fallOn`, before the reset, so the
                    // combat entry records the fall distance (the fall death messages). The
                    // player's own rule (mayfly, statistic, impulse, sounds, hurt) is shared
                    // with the rider fall.
                    let _ = tick::cause_player_fall(state, ctx, &mut fall, own.feet.y);
                    state.fall_distance = 0.0;
                    (dust, item_damage)
                }
            }
        });
        let Some(((dust, item_damage), events)) = outcome else {
            return;
        };
        if let Some(dust) = dust {
            self.send_level_particles(&dust);
        }
        self.apply_living_events(connection, events);
        for (slot, amount) in item_damage {
            self.damage_equipment(connection, slot, amount);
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
}

/// How far the landing dust reaches (`ServerLevel.sendParticles` without the override).
const DUST_RANGE: f64 = 32.0;

/// The `level_particles` packet of a landing's dust.
fn landing_particles(dust: tick::LandingDust) -> LevelParticles {
    let speed = 0.15;
    LevelParticles {
        particle: ParticleOptions::Block(VarInt(i32::from(dust.block))),
        override_limiter: false,
        always_show: false,
        x: dust.pos.x,
        y: dust.pos.y,
        z: dust.pos.z,
        x_dist: 0.0,
        y_dist: 0.0,
        z_dist: 0.0,
        x_max_speed: speed,
        y_max_speed: speed,
        z_max_speed: speed,
        count: VarInt(dust.count),
        randomization: VarInt(particle_randomization::DEFAULT),
    }
}

#[cfg(test)]
mod tests;
