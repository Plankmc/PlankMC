//! Beds as spawn points (M10 design D32; M12): using a bed applies the dimension's bed rule
//! (`gameplay/bed_rule`, `gameplay/straw_bed_rule` for a straw bed): it explodes, or sets the
//! spawn (`block.minecraft.set_spawn`) before the sleep check, then the sleep attempt fails
//! with vanilla's reason messages (no sleeping, §5).
//!
//! `AbstractBedBlock.useWithoutItem` and `ServerPlayer.startSleepInBed` up to the sleep itself:
//! a click on the foot goes to the head (a foot without its head consumes the click). A rule
//! that destroys the bed on use (the nether's and the end's) destroys it at once: a bed's head
//! and foot are removed and a fire explosion of power 5 goes off at the head's centre with the
//! `bad_respawn_point` source (Paper explodes an occupied bed too, and sends the rule's error
//! message after the explosion; vanilla's rules have none there); a straw bed's head is
//! removed with `block.straw_bed.break_leave`. Otherwise an occupied bed answers
//! `block.minecraft.bed.occupied`; a bed farther than 3 blocks laterally or 2 vertically from
//! the user (head and foot) is `too_far_away`; a suffocating block above the head or the foot
//! is `obstructed`; then the spawn is set at the head with the user's angles when the rule's
//! `can_set_spawn` holds ([`UseReply::SetRespawn`]), and when its `can_sleep` does not hold the
//! attempt ends with the rule's error message (`no_sleep` in daylight in the overworld). When
//! the player could sleep Plank stops there without a message: nobody sleeps (§5
//! "Sleeping"). Refusals are shown above the hotbar.

use plank_types::{BlockPos, Vec3};

use crate::blocks::families::state::{self, get_bool, get_dir};
use crate::blocks::respawn_anchor::bad_respawn_point_explosion;
use crate::blocks::sign::play_block_sound;
use crate::interaction::place_context::Hit;
use crate::interaction::use_on::{
    InteractionResult, SwingSource, UseContext, UseOutcome, UseReply,
};
use crate::living::respawn::bed_rule;
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, remove_block};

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
    let straw = state::name(head) == "minecraft:straw_bed";
    let dimension = world.context_ref().environment.dimension;
    let rule = bed_rule(dimension, straw);
    if rule.destroy_on_use {
        destroy_on_use(world, head, pos, straw);
        let mut outcome = UseOutcome::of(success);
        if let Some(key) = rule.error_message {
            outcome
                .replies
                .push(UseReply::Message { key, overlay: true });
        }
        return Some(outcome);
    }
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
    let mut replies = Vec::new();
    if rule.can_set_spawn.test(world.as_dyn()) {
        replies.push(UseReply::SetRespawn { pos, anchor: false });
    }
    if !rule.can_sleep.test(world.as_dyn())
        && let Some(key) = rule.error_message
    {
        replies.push(UseReply::Message { key, overlay: true });
    }
    Some(UseOutcome {
        result: success,
        replies,
    })
}

/// `destroyOnUse` of the bed whose head is `head` at `pos`: a bed's head, then its foot when
/// it is still there (`removeBlock`), then the fire explosion of power 5 at the head's centre
/// (`BedBlock`); a straw bed's head set to air with `block.straw_bed.break_leave`
/// (`StrawBedBlock`).
fn destroy_on_use(world: &mut dyn BlockWorld, head: u16, pos: BlockPos, straw: bool) {
    if straw {
        play_block_sound(world, pos, "minecraft:block.straw_bed.break_leave");
        world.set_block_default(pos, 0, UpdateFlags::ALL);
        return;
    }
    remove_block(world, pos, false);
    if let Some(facing) = get_dir(head, "facing") {
        let [fx, _, fz] = state::step(facing);
        let foot = pos.offset(-fx, 0, -fz);
        if state::same_block(world.state(foot), head) {
            remove_block(world, foot, false);
        }
    }
    bad_respawn_point_explosion(world, pos);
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
        // M12: in the nether (and the end) the bed explodes, occupied or not, at any distance:
        // both parts go, and nothing sets the spawn.
        world.put(BlockPos::new(0, 1, 0), 0);
        for dimension in ["minecraft:the_nether", "minecraft:the_end"] {
            world.put(
                BlockPos::new(0, 0, 0),
                sw("red_bed", &[("facing", "south"), ("part", "foot")]),
            );
            world.put(
                BlockPos::new(0, 0, 1),
                sw(
                    "red_bed",
                    &[("facing", "south"), ("part", "head"), ("occupied", "true")],
                ),
            );
            world.set_environment(Environment {
                dimension,
                ..Environment::default()
            });
            let outcome = use_bed(&mut world, BlockPos::new(0, 0, 0), Vec3::new(9.0, 0.0, 0.5));
            assert_eq!(
                outcome.result,
                InteractionResult::Success(SwingSource::Server)
            );
            assert!(outcome.replies.is_empty());
            assert!(state::is_air(world.state(BlockPos::new(0, 0, 0))));
            assert!(state::is_air(world.state(BlockPos::new(0, 0, 1))));
        }
        world.set_environment(Environment::default());
        world.put(
            BlockPos::new(0, 0, 0),
            sw("red_bed", &[("facing", "south"), ("part", "foot")]),
        );
        // A foot without its head consumes the click.
        world.put(BlockPos::new(0, 0, 1), 0);
        let outcome = use_bed(&mut world, BlockPos::new(0, 0, 0), near);
        assert_eq!(outcome.result, InteractionResult::Consume);
        assert!(outcome.replies.is_empty());
    }
}
