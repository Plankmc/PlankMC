//! Fall distance and fall damage from move packets (M10 design D25): `doCheckFallDamage` with
//! the client's delta and ground flag, the supporting block's `fall_on`, the resets, and
//! `causeFallDamage` with `safe_fall_distance` and `fall_damage_multiplier`; the movement
//! exhaustion of each accepted move (swimming, under water, on water, sprinting, jumps).
//!
//! The move handler (`player/movement.rs`) records each accepted move; the packet dispatch
//! then runs [`ServerState::after_move_packet`], which checks the falls in order.
//!
//! Paper's order for a damaging landing: the hurt first, then (only when it went through) the
//! small or big fall sound and the block's fall sound (volume × 0.5, pitch × 0.75), to the
//! other players only (S13, S11). The landing's block particles are not sent yet.

use plank_game::entity::EntityRef;
use plank_game::entity::physics::{fluid, support};
use plank_game::living::tick::{self, FallCheck, MoveKind};
use plank_ports::ConnectionId;
use plank_types::Vec3;

use super::super::ServerState;

impl ServerState {
    /// The fall checks and movement exhaustion of the moves `connection`'s last packet made
    /// (called by the packet dispatch after a handled packet).
    pub(in crate::game) fn after_move_packet(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let moves = std::mem::take(&mut player.movement.vitals.fall_moves);
        for (from, to, was_on_ground, on_ground) in moves {
            self.move_exhaustion(connection, from, to, was_on_ground, on_ground);
            self.check_fall_damage(connection, to.y - from.y, on_ground);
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
                swimming: false,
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
    /// supporting block's `fall_on` and `causeFallDamage`.
    pub(in crate::game) fn check_fall_damage(
        &mut self,
        connection: ConnectionId,
        delta_y: f64,
        on_ground: bool,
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
        let outcome = self.with_player_living(connection, &facts, |state, _body, ctx| {
            let world = ctx.world();
            if !world.is_loaded(tick::block_containing(own.feet)) {
                return None;
            }
            let in_water = fluid::update_fluid_state(world, EntityRef::Player(entity_id)).in_water;
            let has = |name: &str| {
                plank_items::registry::id_of("minecraft:mob_effect", name)
                    .is_some_and(|effect| state.effects.has(effect))
            };
            let reset = flying || has("minecraft:slow_falling") || has("minecraft:levitation");
            match tick::check_fall(state.fall_distance, delta_y, on_ground, in_water, reset) {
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
                    let behaviour = world.behaviour();
                    let fall = behaviour.fall_on(
                        world,
                        block,
                        pos,
                        EntityRef::Player(entity_id),
                        distance,
                    );
                    state.fall_distance = 0.0;
                    let (damage, hurt) = tick::cause_fall_damage(state, ctx, &fall);
                    Some((damage, hurt, block))
                }
            }
        });
        let Some((landing, events)) = outcome else {
            return;
        };
        self.apply_living_events(connection, events);
        if let Some((damage, true, block)) = landing {
            self.fall_sounds(connection, own.feet, damage, block);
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
