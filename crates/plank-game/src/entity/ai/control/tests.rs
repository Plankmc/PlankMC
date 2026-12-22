//! The controls' math (A4) and their wiring to the mob.

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::test_support::Harness;

#[test]
fn wrap_and_rotlerp() {
    assert_eq!(wrap_degrees(180.0), -180.0);
    assert_eq!(wrap_degrees(-180.0), -180.0);
    assert_eq!(wrap_degrees(540.0), -180.0);
    assert_eq!(wrap_degrees(-190.0), 170.0);
    // rotlerp wraps its result into [0, 360].
    assert_eq!(rotlerp(350.0, 10.0, 90.0), 10.0);
    assert_eq!(rotlerp(10.0, 350.0, 90.0), 350.0);
    assert_eq!(rotlerp(0.0, 180.0, 90.0), 270.0);
    assert_eq!(rotlerp(0.0, -90.0, 90.0), 270.0);
    assert_eq!(rotlerp(0.0, 30.0, 90.0), 30.0);
    // rotateTowards does not wrap.
    assert_eq!(rotate_towards(170.0, -170.0, 10.0), 180.0);
    assert_eq!(rotate_towards(0.0, 5.0, 10.0), 5.0);
}

#[test]
fn head_clamp_75() {
    assert_eq!(rotate_if_necessary(100.0, 0.0, 75.0), 75.0);
    assert_eq!(rotate_if_necessary(-100.0, 0.0, 75.0), -75.0);
    assert_eq!(rotate_if_necessary(30.0, 0.0, 75.0), 30.0);
    // Across the seam: 200 is 170 from 10 the short way round.
    assert_eq!(rotate_if_necessary(200.0, 10.0, 75.0), -65.0);
    let mut body = MobBody {
        head_yaw: 120.0,
        body_yaw: 0.0,
        ..MobBody::default()
    };
    clamp_head_rotation_to_body(&mut body, 75.0);
    assert_eq!(body.head_yaw, 75.0);
    clamp_head_rotation_to_body(&mut body, 0.0);
    assert_eq!(body.head_yaw, 0.0);
}

#[test]
fn look_control_turns_the_head_then_returns_to_the_body() {
    let mut look = LookControl::default();
    let pos = Vec3::new(0.5, 64.0, 0.5);
    look.set_look_at(10.5, 65.0 + 1.74, 0.5, 10.0, 40.0);
    assert!(look.is_looking_at_target());
    let mut rot = LookRotations {
        pitch: 12.0,
        head_yaw: 0.0,
        body_yaw: 0.0,
    };
    // Facing +x is yaw -90: the head turns 10 per tick; the pitch resets to 0 first and
    // then aims up (negative) by at most 40.
    look.step(&mut rot, pos, 65.74, true, 75.0);
    assert_eq!(rot.head_yaw, -10.0);
    assert!(rot.pitch < 0.0 && rot.pitch > -40.0, "{}", rot.pitch);
    look.step(&mut rot, pos, 65.74, true, 75.0);
    assert_eq!(rot.head_yaw, -20.0);
    assert!(!look.is_looking_at_target());
    // The cooldown is over: the head goes back toward the body by 10, the pitch is 0.
    look.step(&mut rot, pos, 65.74, true, 75.0);
    assert_eq!(rot.head_yaw, -10.0);
    assert_eq!(rot.pitch, 0.0);
}

#[test]
fn look_control_keeps_the_pitch_without_reset() {
    let mut look = LookControl::default();
    // A point straight above: the wanted pitch is -90.
    look.set_look_at(0.5, 80.0, 0.5, 10.0, 40.0);
    let pos = Vec3::new(0.5, 64.0, 0.5);
    // Without `resetXRotOnTick` the pitch turns from 20 toward -90 by at most 40.
    let mut rot = LookRotations {
        pitch: 20.0,
        ..LookRotations::default()
    };
    look.step_with_reset(&mut rot, pos, 65.0, true, 75.0, false);
    assert_eq!(rot.pitch, -20.0);
    // With it, the pitch starts from 0 and is clamped.
    let mut rot = LookRotations {
        pitch: 20.0,
        ..LookRotations::default()
    };
    look.step_with_reset(&mut rot, pos, 65.0, true, 75.0, true);
    assert_eq!(rot.pitch, -40.0);
}

#[test]
fn look_control_clamps_to_the_body_while_navigating() {
    let mut look = LookControl::default();
    look.set_look_at(-10.0, 64.0, 0.5, 90.0, 40.0);
    let mut rot = LookRotations {
        pitch: 0.0,
        head_yaw: 0.0,
        body_yaw: 0.0,
    };
    // Facing -x is yaw 90; navigating, the head stays within 75 of the body.
    look.step(&mut rot, Vec3::new(0.5, 64.0, 0.5), 65.0, false, 75.0);
    assert_eq!(rot.head_yaw, 75.0);
    // A point straight above changes the pitch only.
    let mut look = LookControl::default();
    look.set_look_at(0.5, 80.0, 0.5, 10.0, 40.0);
    let mut rot = LookRotations::default();
    look.step(&mut rot, Vec3::new(0.5, 64.0, 0.5), 65.0, true, 75.0);
    assert_eq!(rot.head_yaw, 0.0);
    assert_eq!(rot.pitch, -40.0);
}

#[test]
fn body_rotation_timers() {
    let mut control = BodyRotationControl::default();
    let mut body = MobBody {
        head_yaw: 100.0,
        body_yaw: 0.0,
        ..MobBody::default()
    };
    // Moving: the body takes the yaw, the head is clamped to it.
    control.tick(&mut body, 10.0, true, 75.0);
    assert_eq!(body.body_yaw, 10.0);
    assert_eq!(body.head_yaw, 85.0);
    assert_eq!(control.last_stable_head_yaw, 85.0);
    assert_eq!(control.head_stable_time, 0);

    // Standing, head turned 60 from the body: the head moved more than 15 since the last
    // stable value, so the timer resets and the body is clamped to the head (no change).
    let mut control = BodyRotationControl::default();
    let mut body = MobBody {
        head_yaw: 60.0,
        body_yaw: 0.0,
        ..MobBody::default()
    };
    control.tick(&mut body, 0.0, false, 75.0);
    assert_eq!(control.head_stable_time, 0);
    assert_eq!(body.body_yaw, 0.0);
    // Ten still ticks: nothing moves.
    for _ in 0..10 {
        control.tick(&mut body, 0.0, false, 75.0);
    }
    assert_eq!(control.head_stable_time, 10);
    assert_eq!(body.body_yaw, 0.0);
    // Then the allowed gap shrinks from 75 to 0 over ten ticks.
    let mut bodies = Vec::new();
    for _ in 0..10 {
        control.tick(&mut body, 0.0, false, 75.0);
        bodies.push(body.body_yaw);
    }
    assert_eq!(bodies[0], 0.0); // gap 67.5 > 60
    assert_eq!(bodies[4], 22.5); // gap 37.5
    assert_eq!(bodies[9], 60.0); // gap 0
    // A head swing above 15 degrees restarts the timer and clamps the body.
    body.head_yaw = 170.0;
    control.tick(&mut body, 0.0, false, 75.0);
    assert_eq!(control.head_stable_time, 0);
    assert_eq!(body.body_yaw, 95.0);
}

#[test]
fn body_moved_threshold() {
    let old = Vec3::new(0.0, 64.0, 0.0);
    assert!(!body_moved(old, Vec3::new(0.0004, 70.0, 0.0)));
    assert!(body_moved(old, Vec3::new(0.0006, 64.0, 0.0)));
}

fn input(pos: Vec3) -> MoveInput {
    MoveInput {
        pos,
        yaw: 0.0,
        movement_speed: 0.25,
        max_up_step: 0.6,
        width: 0.6,
        on_ground: true,
        in_liquid: false,
        obstacle_top: None,
    }
}

#[test]
fn move_to_turns_at_most_90_and_sets_the_speed() {
    let mut moves = MoveControl::default();
    let pos = Vec3::new(0.5, 64.0, 0.5);
    moves.set_wanted_position(10.5, 64.0, 0.5, 1.2);
    assert!(moves.has_wanted());
    let out = moves.step(&input(pos), &mut |_| true);
    assert_eq!(out.yaw, Some(270.0));
    #[allow(clippy::cast_possible_truncation)] // the control's float math
    let speed = (1.2_f64 * 0.25) as f32;
    assert_eq!(out.speed, Some(speed));
    assert!(!out.jump);
    assert_eq!(moves.operation, MoveOperation::Wait);
    // WAIT: zza 0.
    let out = moves.step(&input(pos), &mut |_| true);
    assert_eq!(out.zza, Some(0.0));
    assert_eq!(out.speed, None);
    // Arrived: zza 0 and no turn.
    moves.set_wanted_position(0.5, 64.0, 0.5, 1.0);
    let out = moves.step(&input(pos), &mut |_| true);
    assert_eq!(out.zza, Some(0.0));
    assert_eq!(out.yaw, None);
}

#[test]
fn move_to_jumps_up_steps_and_obstacles() {
    let pos = Vec3::new(0.5, 64.0, 0.5);
    let mut moves = MoveControl::default();
    moves.set_wanted_position(0.9, 65.0, 0.5, 1.0);
    let out = moves.step(&input(pos), &mut |_| true);
    assert!(out.jump);
    assert_eq!(moves.operation, MoveOperation::Jumping);
    // A new wanted position does not leave JUMPING.
    moves.set_wanted_position(5.0, 64.0, 0.5, 1.0);
    assert_eq!(moves.operation, MoveOperation::Jumping);
    let mut airborne = input(pos);
    airborne.on_ground = false;
    let out = moves.step(&airborne, &mut |_| true);
    assert_eq!(out.speed, Some(0.25));
    assert_eq!(moves.operation, MoveOperation::Jumping);
    let out = moves.step(&input(pos), &mut |_| true);
    assert_eq!(out.speed, Some(0.25));
    assert_eq!(moves.operation, MoveOperation::Wait);
    // Far away but one block up: no step-up jump.
    moves.set_wanted_position(5.0, 65.0, 0.5, 1.0);
    assert!(!moves.step(&input(pos), &mut |_| true).jump);
    // Standing inside a block shape whose top is above the feet: jump.
    let mut blocked = input(pos);
    blocked.obstacle_top = Some(64.5);
    moves.set_wanted_position(5.0, 64.0, 0.5, 1.0);
    assert!(moves.step(&blocked, &mut |_| true).jump);
}

#[test]
fn strafe_falls_back_to_forward_on_unwalkable_cells() {
    let pos = Vec3::new(0.5, 64.0, 0.5);
    let mut moves = MoveControl::default();
    moves.strafe(-0.5, 0.5);
    assert_eq!(moves.speed_modifier, 0.25);
    let mut asked = Vec::new();
    let out = moves.step(&input(pos), &mut |cell| {
        asked.push(cell);
        true
    });
    assert_eq!(out.speed, Some(0.0625));
    assert_eq!(out.zza, Some(-0.5));
    assert_eq!(out.xxa, Some(0.5));
    assert_eq!(asked.len(), 1);
    assert_eq!(moves.operation, MoveOperation::Wait);
    moves.strafe(-0.5, 0.5);
    let out = moves.step(&input(pos), &mut |_| false);
    assert_eq!(out.zza, Some(1.0));
    assert_eq!(out.xxa, Some(0.0));
}

#[test]
fn jump_control_hands_the_flag_over_once() {
    let mut jump = JumpControl::default();
    assert!(!jump.step());
    jump.jump();
    assert!(jump.step());
    assert!(!jump.step());
}

#[test]
fn ticks_write_the_mob() {
    let mut h = Harness::new("minecraft:zombie", Vec3::new(0.5, 64.0, 0.5));
    let stone = plank_data::blocks::default_state("minecraft:stone").expect("stone");
    let fence = plank_data::blocks::default_state("minecraft:oak_fence").expect("fence");
    h.world.put(BlockPos::new(0, 64, 0), stone);
    h.run(|cx| {
        // The constructor drew a random spawn yaw (design D5): face +z first.
        cx.mob.base_mut().yaw = 0.0;
        cx.moves.set_wanted_position(5.5, 64.0, 0.5, 1.0);
        cx.moves.tick(cx.mob, cx.nav, cx.jump);
        assert_eq!(cx.mob.base().yaw, 270.0);
        // Inside a full block: the step-up jump goes to the jump control.
        assert!(cx.jump.jump);
        cx.jump.tick(cx.mob);
        assert!(cx.mob.mob().mob.body.jumping);
        cx.jump.tick(cx.mob);
        assert!(!cx.mob.mob().mob.body.jumping);
    });
    h.world.put(BlockPos::new(0, 64, 0), fence);
    h.run(|cx| {
        cx.moves.operation = MoveOperation::Wait;
        cx.moves.set_wanted_position(5.5, 64.0, 0.5, 1.0);
        cx.moves.tick(cx.mob, cx.nav, cx.jump);
        // Fences never make a mob jump.
        assert!(!cx.jump.jump);
        cx.look.set_look_at(0.5, 64.0, 10.5, 10.0, 40.0);
        cx.mob.base_mut().pitch = 30.0;
        cx.look.tick(cx.mob, true);
        // Facing +z is yaw 0: the head was already there.
        assert!(cx.mob.mob().mob.body.head_yaw.abs() < 1.0e-3);
        assert_ne!(cx.mob.base().pitch, 30.0);
    });
}

/// The smooth swimming control of the frog, tadpole, dolphin and nautilus kinds.
fn smooth_control() -> SmoothSwimming {
    SmoothSwimming::new(85.0, 10.0, 0.02, 0.1, true)
}

fn smooth_input(pos: Vec3, in_water: bool) -> SmoothInput {
    SmoothInput {
        pos,
        yaw: 0.0,
        pitch: 0.0,
        movement_speed: 0.25,
        in_water,
    }
}

#[test]
fn smooth_swimming_buoyancy_needs_water_and_gravity() {
    let pos = Vec3::new(0.5, 64.0, 0.5);
    let mut moves = MoveControl::default();
    assert_eq!(
        smooth_control()
            .step(&mut moves, &smooth_input(pos, false), false)
            .lift,
        0.0
    );
    assert_eq!(
        smooth_control()
            .step(&mut moves, &smooth_input(pos, true), false)
            .lift,
        0.005
    );
    // The axolotl's control has no buoyancy.
    let axolotl = SmoothSwimming::new(85.0, 10.0, 0.1, 0.5, false);
    assert_eq!(
        axolotl
            .step(&mut moves, &smooth_input(pos, true), false)
            .lift,
        0.0
    );
}

#[test]
fn smooth_swimming_idle_zeroes_every_input() {
    let pos = Vec3::new(0.5, 64.0, 0.5);
    let mut moves = MoveControl::default();
    let out = smooth_control().step(&mut moves, &smooth_input(pos, true), false);
    assert_eq!(out.yaw, None);
    assert_eq!(out.pitch, None);
    assert_eq!(out.speed, Some(0.0));
    assert_eq!(out.zza, Some(0.0));
    assert_eq!(out.yya, Some(0.0));
    assert_eq!(out.xxa, Some(0.0));
    // A finished navigation idles even with a wanted position, and the operation stays.
    moves.set_wanted_position(10.5, 64.0, 0.5, 1.0);
    let out = smooth_control().step(&mut moves, &smooth_input(pos, true), true);
    assert_eq!(out.speed, Some(0.0));
    assert_eq!(moves.operation, MoveOperation::MoveTo);
}

#[test]
fn smooth_swimming_in_water_turns_pitches_and_sets_the_swim_inputs() {
    let pos = Vec3::new(0.5, 64.0, 0.5);
    let mut moves = MoveControl::default();
    moves.set_wanted_position(10.5, 65.0, 0.5, 1.0);
    let out = smooth_control().step(&mut moves, &smooth_input(pos, true), false);
    // Facing +x is yaw -90: the turn is capped at 10 the long way round (350).
    assert_eq!(out.yaw, Some(350.0));
    // The target is one above ten ahead: the pitch turns toward -5.71 by at most 5.
    assert_eq!(out.pitch, Some(-5.0));
    let speed = 0.25_f32;
    assert!((out.speed.unwrap() - speed * 0.02).abs() < 1.0e-9);
    let radians = -5.0 * (std::f32::consts::PI / 180.0);
    assert_eq!(out.zza, Some(crate::util::mth::cos(radians) * speed));
    assert_eq!(out.yya, Some(-crate::util::mth::sin(radians) * speed));
    // Not consumed: the next tick keeps driving.
    assert_eq!(moves.operation, MoveOperation::MoveTo);
}

#[test]
fn smooth_swimming_out_of_water_slows_by_the_turn_left() {
    let pos = Vec3::new(0.5, 64.0, 0.5);
    let mut moves = MoveControl::default();
    moves.set_wanted_position(10.5, 64.0, 0.5, 1.0);
    let mut facing = smooth_input(pos, false);
    facing.yaw = 270.0;
    let out = smooth_control().step(&mut moves, &facing, false);
    assert_eq!(out.yaw, Some(270.0));
    assert_eq!(out.speed, Some(0.025));
    assert_eq!(out.zza, Some(0.025));
    assert_eq!(out.yya, None);
    // 20 degrees left to turn: the factor is 1 - (20 - 10) / 50 = 0.8.
    let mut moves = MoveControl::default();
    moves.set_wanted_position(10.5, 64.0, 0.5, 1.0);
    let mut turning = smooth_input(pos, false);
    turning.yaw = 290.0;
    let out = smooth_control().step(&mut moves, &turning, false);
    assert_eq!(out.yaw, Some(280.0));
    assert!((out.speed.unwrap() - 0.02).abs() < 1.0e-8);
}

#[test]
fn smooth_swimming_tiny_distance_only_zeroes_the_forward_input() {
    let pos = Vec3::new(0.5, 64.0, 0.5);
    let mut moves = MoveControl::default();
    // A wanted spot a hair away: the forward input is zeroed and nothing else is set.
    moves.set_wanted_position(0.5 + 1.0e-7, 64.0, 0.5, 1.0);
    let out = smooth_control().step(&mut moves, &smooth_input(pos, true), false);
    assert_eq!(out.zza, Some(0.0));
    assert_eq!(out.yaw, None);
    assert_eq!(out.pitch, None);
    assert_eq!(out.speed, None);
    assert_eq!(out.yya, None);
    assert_eq!(out.xxa, None);
}

#[test]
fn smooth_swimming_tick_writes_the_mob() {
    let mut h = Harness::new("minecraft:tadpole", Vec3::new(0.5, 64.0, 0.5));
    h.run(|cx| {
        cx.mob.base_mut().physics.in_water = true;
        cx.mob.base_mut().yaw = 0.0;
        cx.mob.base_mut().motion = Vec3::new(0.0, -0.0005, 0.0);
        cx.moves.set_wanted_position(10.5, 65.0, 0.5, 1.0);
        smooth_control().tick(cx.moves, cx.mob, false);
        assert!((cx.mob.base().motion.y - 0.0045).abs() < 1.0e-12);
        assert_eq!(cx.mob.base().yaw, 350.0);
        assert_eq!(cx.mob.base().pitch, -5.0);
        assert_eq!(cx.mob.mob().mob.body.head_yaw, 350.0);
        assert_eq!(cx.mob.mob().mob.body.body_yaw, 350.0);
        assert!(cx.mob.mob().mob.body.yya > 0.0);
        assert_eq!(cx.moves.operation, MoveOperation::MoveTo);
    });
}
