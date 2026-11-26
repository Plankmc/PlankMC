//! Beds as spawn points (M10 design D32): using a bed sets the spawn
//! (`block.minecraft.set_spawn`) before the night check, then the sleep attempt fails with
//! vanilla's reason messages (no sleeping, §5).
//!
//! `BedBlock.useWithoutItem` and `ServerPlayer.startSleepInBed` up to the sleep itself: a click
//! on the foot goes to the head (a foot without its head consumes the click); an occupied bed
//! answers `block.minecraft.bed.occupied`; a bed farther than 3 blocks laterally or 2
//! vertically from the user (head and foot) is `too_far_away`; a suffocating block above the
//! head or the foot is `obstructed`; otherwise the spawn is set at the head with the user's
//! angles ([`UseReply::SetRespawn`]), and in daylight the attempt ends with `no_sleep`. At night
//! Plank stops there without a message: nobody sleeps (§5 "Sleeping"). Refusals are shown
//! above the hotbar.

use plank_types::{BlockPos, Vec3};

use crate::blocks::families::state::{self, get_bool, get_dir};
use crate::interaction::place_context::Hit;
use crate::interaction::use_on::{
    InteractionResult, SwingSource, UseContext, UseOutcome, UseReply,
};
use crate::world::BlockWorld;

/// `BlockPos.offset`.
trait Offset {
    fn offset(self, x: i32, y: i32, z: i32) -> BlockPos;
}

impl Offset for BlockPos {
    fn offset(self, x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(self.x + x, self.y + y, self.z + z)
    }
}

/// `BedBlock.useWithoutItem`; `None` for a click it does not take.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let facing = get_dir(state, "facing")?;
    let [fx, _, fz] = state::step(facing);
    let mut pos = hit.pos;
    let mut head = state;
    if state::get(state, "part") != Some("head") {
        pos = pos.offset(fx, 0, fz);
        head = world.state(pos);
        if !state::same_block(head, state) {
            return Some(UseOutcome::of(InteractionResult::Consume));
        }
    }
    let success = InteractionResult::Success(SwingSource::Server);
    if get_bool(head, "occupied") {
        return Some(refused(success, "block.minecraft.bed.occupied"));
    }
    let feet = context.placer.feet;
    let foot = pos.offset(-fx, 0, -fz);
    if !reachable(feet, pos) && !reachable(feet, foot) {
        return Some(refused(success, "block.minecraft.bed.too_far_away"));
    }
    if suffocating(world.state(pos.offset(0, 1, 0)))
        || suffocating(world.state(foot.offset(0, 1, 0)))
    {
        return Some(refused(success, "block.minecraft.bed.obstructed"));
    }
    let mut replies = vec![UseReply::SetRespawn { pos, anchor: false }];
    if !is_dark_outside(world) {
        replies.push(UseReply::Message {
            key: "block.minecraft.bed.no_sleep",
            overlay: true,
        });
    }
    Some(UseOutcome {
        result: success,
        replies,
    })
}

/// A refusal shown above the hotbar.
fn refused(result: InteractionResult, key: &'static str) -> UseOutcome {
    UseOutcome {
        result,
        replies: vec![UseReply::Message { key, overlay: true }],
    }
}

/// `isReachableBedBlock`: the bed block's bottom centre within 3 blocks laterally and 2
/// vertically of the feet.
fn reachable(feet: Vec3, pos: BlockPos) -> bool {
    (feet.x - (f64::from(pos.x) + 0.5)).abs() <= 3.0
        && (feet.y - f64::from(pos.y)).abs() <= 2.0
        && (feet.z - (f64::from(pos.z) + 0.5)).abs() <= 3.0
}

/// `isSuffocating` (`freeAt` is its negation).
fn suffocating(state: u16) -> bool {
    plank_data::physics::state(state).is_some_and(|p| p.suffocating)
}

/// `Level.isDarkOutside`: the sky darkened by 4 or more (night or a thunderstorm), the bed
/// rule's `when_dark` in the overworld.
fn is_dark_outside(world: &dyn BlockWorld) -> bool {
    world.context_ref().environment.sky_darken >= 4
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use plank_data::blocks::block;
    use plank_types::GameMode;

    use super::*;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::Placer;
    use crate::interaction::use_on::ContainerUse;
    use crate::loot::random::LegacyRandom;
    use crate::world::memory::MemoryWorld;
    use crate::world::{Direction, Environment};

    fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    fn use_bed(world: &mut MemoryWorld, clicked: BlockPos, feet: Vec3) -> UseOutcome {
        let placer = Placer {
            entity_id: 1,
            uuid: 1,
            mode: GameMode::Survival,
            yaw: 0.0,
            pitch: 0.0,
            eyes: Vec3::new(feet.x, feet.y + 1.62, feet.z),
            feet,
            secondary_use: false,
            op_level: 0,
        };
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let containers: &mut ContainerUse<'_> = &mut no_containers;
        let mut context = UseContext {
            fall_flying: false,
            placer: &placer,
            signs: &mut signs,
            random: &mut random,
            containers,
            sequences: None,
            hotbar: None,
        };
        let state = world.state(clicked);
        let hit = Hit {
            pos: clicked,
            face: Direction::Up,
            location: Vec3::new(0.5, 0.5, 0.5),
            inside: false,
        };
        use_without_item(world, &mut context, state, hit).unwrap()
    }

    #[test]
    fn bed_spawn_then_sleep_refused() {
        let mut world = MemoryWorld::new();
        world.put(
            BlockPos::new(0, 0, 0),
            sw("red_bed", &[("facing", "south"), ("part", "foot")]),
        );
        world.put(
            BlockPos::new(0, 0, 1),
            sw("red_bed", &[("facing", "south"), ("part", "head")]),
        );
        let near = Vec3::new(1.5, 0.0, 0.5);
        // Daylight: the spawn at the head (clicked on the foot), then `no_sleep`.
        let outcome = use_bed(&mut world, BlockPos::new(0, 0, 0), near);
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Server)
        );
        assert_eq!(
            outcome.replies,
            [
                UseReply::SetRespawn {
                    pos: BlockPos::new(0, 0, 1),
                    anchor: false
                },
                UseReply::Message {
                    key: "block.minecraft.bed.no_sleep",
                    overlay: true
                }
            ]
        );
        // Night: the spawn only.
        world.set_environment(Environment {
            sky_darken: 11,
            ..Environment::default()
        });
        let outcome = use_bed(&mut world, BlockPos::new(0, 0, 1), near);
        assert_eq!(outcome.replies.len(), 1);
        // Too far, then obstructed.
        let outcome = use_bed(&mut world, BlockPos::new(0, 0, 1), Vec3::new(5.0, 0.0, 0.5));
        assert_eq!(
            outcome.replies,
            [UseReply::Message {
                key: "block.minecraft.bed.too_far_away",
                overlay: true
            }]
        );
        world.put(
            BlockPos::new(0, 1, 0),
            plank_data::blocks::default_state("minecraft:stone").unwrap(),
        );
        let outcome = use_bed(&mut world, BlockPos::new(0, 0, 1), near);
        assert_eq!(
            outcome.replies,
            [UseReply::Message {
                key: "block.minecraft.bed.obstructed",
                overlay: true
            }]
        );
        // A foot without its head consumes the click.
        world.put(BlockPos::new(0, 0, 1), 0);
        let outcome = use_bed(&mut world, BlockPos::new(0, 0, 0), near);
        assert_eq!(outcome.result, InteractionResult::Consume);
        assert!(outcome.replies.is_empty());
    }
}
