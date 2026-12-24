//! 26.4's `overrideLookControl`: after a command turned a mob, its look control and the
//! turning of its move control rest until the end of its next tick.

use plank_data::{GameVersion, game_data};
use plank_types::{BlockPos, Vec3};

use crate::entity::EntityKind;
use crate::entity::ai::MobAi;
use crate::entity::players::NoPlayers;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

use super::spawn;

fn cow() -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -4..=4 {
        for z in -4..=4 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let type_id = crate::entity::types::type_id("minecraft:cow").unwrap();
    let mut cow = spawn::create(&mut world, type_id, Vec3::new(0.5, 64.0, 0.5));
    spawn::sync_data(&mut cow);
    let id = crate::entity::add_fresh_entity(&mut world, cow);
    (world, id)
}

/// The cow's yaw and head yaw after one AI step towards a look target and a wanted position
/// to its side, and whether the override outlives its next tick.
fn step_after_command() -> (f32, f32, bool) {
    let (mut world, id) = cow();
    let mut ai = MobAi::default();
    ai.look.set_look_at_default(10.5, 65.0, 0.5);
    ai.moves.set_wanted_position(10.5, 64.0, 0.5, 1.0);
    let body = |world: &mut MemoryWorld| {
        let entity = world.context().entities.get_mut(id).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            unreachable!();
        };
        mob.mob.body
    };
    {
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.yaw = 0.0;
        let EntityKind::Mob(mob) = &mut entity.kind else {
            unreachable!();
        };
        mob.mob.body.head_yaw = 0.0;
        mob.mob.body.body_yaw = 0.0;
        mob.mob.body.disable_look_control_this_tick();
    }
    super::tick::server_ai_step(&mut world, &mut NoPlayers, id, &mut ai);
    let head = body(&mut world).head_yaw;
    let yaw = world.context_ref().entities.get(id).unwrap().base.yaw;
    super::tick::tick(&mut world, &mut NoPlayers, id);
    (yaw, head, body(&mut world).override_look_control)
}

#[test]
fn a_command_turned_mob_keeps_its_rotation_for_one_tick_in_26_4() {
    game_data::with_version(GameVersion::V26_4, || {
        assert_eq!(step_after_command(), (0.0, 0.0, false));
    });
    game_data::with_version(GameVersion::V26_3, || {
        let (yaw, head, held) = step_after_command();
        assert!(yaw != 0.0 && head != 0.0, "yaw {yaw}, head {head}");
        assert!(!held);
    });
}
