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
//! removed with `block.straw_bed.break_leave`. Otherwise an occupied bed only kicks a
//! sleeping mob out of it, or answers `block.minecraft.bed.occupied` when a player lies
//! there; a bed farther than 3 blocks laterally or 2 vertically from
//! the user (head and foot) is `too_far_away`; a suffocating block above the head or the foot
//! is `obstructed`; then the spawn is set at the head with the user's angles when the rule's
//! `can_set_spawn` holds ([`UseReply::SetRespawn`]), and when its `can_sleep` does not hold the
//! attempt ends with the rule's error message (`no_sleep` in daylight in the overworld). A
//! survival player then sees `not_safe` while a monster that prevents rest stands within 8
//! blocks horizontally and 5 vertically of the bed's bottom centre (creative players are
//! exempt); otherwise the use asks the application to start the sleep
//! ([`UseReply::StartSleep`]). Refusals are shown above the hotbar.

use plank_types::{BlockPos, GameMode, Vec3};

use crate::blocks::families::state::{self, get_bool, get_dir};
use crate::blocks::respawn_anchor::bad_respawn_point_explosion;
use crate::blocks::sign::play_block_sound;
use crate::entity::EntityKind;
use crate::entity::mob::anger;
use crate::entity::mob::species::Species;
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
            outcome.replies.push(UseReply::Message {
                key,
                args: Vec::new(),
                overlay: true,
            });
        }
        return Some(outcome);
    }
    if get_bool(head, "occupied") {
        // An occupied bed only kicks a sleeping mob out of it (or refuses when another
        // player lies there); the click ends here, with no spawn set and no sleep.
        if wake_sleeping_at(world.as_dyn_mut(), pos) {
            return Some(UseOutcome::of(success));
        }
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
    if !rule.can_sleep.test(world.as_dyn()) {
        if let Some(key) = rule.error_message {
            replies.push(UseReply::Message {
                key,
                args: Vec::new(),
                overlay: true,
            });
        }
        return Some(UseOutcome {
            result: success,
            replies,
        });
    }
    if context.placer.mode != GameMode::Creative
        && monsters_prevent_rest(world.as_dyn_mut(), pos, context.placer.uuid)
    {
        replies.push(UseReply::Message {
            key: "block.minecraft.bed.not_safe",
            args: Vec::new(),
            overlay: true,
        });
        return Some(UseOutcome {
            result: success,
            replies,
        });
    }
    replies.push(UseReply::StartSleep { pos });
    Some(UseOutcome {
        result: success,
        replies,
    })
}

/// `AbstractBedBlock.kickVillagerOutOfBed`: wakes the first villager sleeping in the bed.
/// Returns whether one was woken.
fn wake_sleeping_at(world: &mut dyn BlockWorld, bed: BlockPos) -> bool {
    let Some(id) = world
        .context_ref()
        .entities
        .iter()
        .find(|entity| match &entity.kind {
            // `getEntitiesOfClass(Villager, new AABB(pos), isSleeping)`: by the box, not by
            // the sleeping position.
            EntityKind::Mob(mob) => {
                matches!(mob.species, Species::Villager(_))
                    && mob.mob.sleeping_pos.is_some()
                    && meets_block(&entity.base, bed)
            }
            _ => false,
        })
        .map(|entity| entity.base.id)
    else {
        return false;
    };
    let mut players = crate::entity::players::NoPlayers;
    crate::entity::mob::MobCtx {
        world,
        players: &mut players,
        id,
    }
    .stop_sleeping();
    true
}

/// Whether the box of `entity` overlaps the unit cube of `pos` (`AABB.intersects`).
fn meets_block(entity: &crate::entity::EntityBase, pos: BlockPos) -> bool {
    let half = f64::from(entity.width) / 2.0;
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    entity.pos.x - half < x + 1.0
        && entity.pos.x + half > x
        && entity.pos.y < y + 1.0
        && entity.pos.y + f64::from(entity.height) > y
        && entity.pos.z - half < z + 1.0
        && entity.pos.z + half > z
}

/// `ServerPlayer.startSleepInBed`'s monster scan: a monster within 8 blocks horizontally and
/// 5 vertically of the bed's bottom centre that `isPreventingPlayerRest` accepts. A zombified
/// piglin only prevents rest while angry at the player (its anger target, or every player
/// under `universal_anger`).
fn monsters_prevent_rest(world: &mut dyn BlockWorld, bed: BlockPos, player_uuid: u128) -> bool {
    let center = Vec3::new(
        f64::from(bed.x) + 0.5,
        f64::from(bed.y),
        f64::from(bed.z) + 0.5,
    );
    let area = [
        center.x - 8.0,
        center.y - 5.0,
        center.z - 8.0,
        center.x + 8.0,
        center.y + 5.0,
        center.z + 8.0,
    ];
    let context = world.context_ref();
    let universal_anger = context.rules.universal_anger;
    !context
        .entities
        .entities_in(&area, |entity| {
            let EntityKind::Mob(mob) = &entity.kind else {
                return false;
            };
            if !mob.species.is_monster() {
                return false;
            }
            if matches!(&mob.species, Species::ZombifiedPiglin(_)) {
                let Some(anger) = anger::anger(mob) else {
                    return false;
                };
                if anger.end_time <= 0 {
                    return false;
                }
                return anger.angry_at == Some(player_uuid)
                    || (universal_anger && anger.angry_at.is_none());
            }
            true
        })
        .is_empty()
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
        replies: vec![UseReply::Message {
            key,
            args: Vec::new(),
            overlay: true,
        }],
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
        use_bed_as(world, clicked, feet, GameMode::Survival)
    }

    fn use_bed_as(
        world: &mut MemoryWorld,
        clicked: BlockPos,
        feet: Vec3,
        mode: GameMode,
    ) -> UseOutcome {
        let placer = Placer {
            entity_id: 1,
            uuid: 1,
            mode,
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
            luck: 0.0,
            fall_flying: false,
            placer: &placer,
            signs: &mut signs,
            random: &mut random,
            containers,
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

    /// An overlay message reply.
    fn message(key: &'static str) -> UseReply {
        UseReply::Message {
            key,
            args: Vec::new(),
            overlay: true,
        }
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
                message("block.minecraft.bed.no_sleep")
            ]
        );
        // Night: the spawn, then the sleep.
        world.set_environment(Environment {
            sky_darken: 11,
            ..Environment::default()
        });
        let outcome = use_bed(&mut world, BlockPos::new(0, 0, 1), near);
        assert_eq!(
            outcome.replies,
            [
                UseReply::SetRespawn {
                    pos: BlockPos::new(0, 0, 1),
                    anchor: false
                },
                UseReply::StartSleep {
                    pos: BlockPos::new(0, 0, 1)
                }
            ]
        );
        // Too far, then obstructed.
        let outcome = use_bed(&mut world, BlockPos::new(0, 0, 1), Vec3::new(5.0, 0.0, 0.5));
        assert_eq!(
            outcome.replies,
            [message("block.minecraft.bed.too_far_away")]
        );
        world.put(
            BlockPos::new(0, 1, 0),
            plank_data::blocks::default_state("minecraft:stone").unwrap(),
        );
        let outcome = use_bed(&mut world, BlockPos::new(0, 0, 1), near);
        assert_eq!(outcome.replies, [message("block.minecraft.bed.obstructed")]);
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

    #[test]
    fn monsters_prevent_rest_for_survival_players_only() {
        let mut world = MemoryWorld::new();
        world.put(
            BlockPos::new(0, 0, 0),
            sw("red_bed", &[("facing", "south"), ("part", "foot")]),
        );
        world.put(
            BlockPos::new(0, 0, 1),
            sw("red_bed", &[("facing", "south"), ("part", "head")]),
        );
        world.set_environment(Environment {
            sky_darken: 11,
            ..Environment::default()
        });
        let ty = crate::entity::types::type_id("minecraft:zombie").unwrap();
        let mut zombie =
            crate::entity::mob::spawn::create(&mut world, ty, Vec3::new(0.5, 0.0, 0.5));
        crate::entity::mob::spawn::sync_data(&mut zombie);
        crate::entity::add_fresh_entity(&mut world, zombie);
        let near = Vec3::new(1.5, 0.0, 0.5);
        let outcome = use_bed(&mut world, BlockPos::new(0, 0, 1), near);
        assert_eq!(
            outcome.replies,
            [
                UseReply::SetRespawn {
                    pos: BlockPos::new(0, 0, 1),
                    anchor: false
                },
                UseReply::Message {
                    key: "block.minecraft.bed.not_safe",
                    args: Vec::new(),
                    overlay: true
                }
            ]
        );
        // A creative player ignores the monsters.
        let outcome = use_bed_as(&mut world, BlockPos::new(0, 0, 1), near, GameMode::Creative);
        assert_eq!(
            outcome.replies.last(),
            Some(&UseReply::StartSleep {
                pos: BlockPos::new(0, 0, 1)
            })
        );
    }

    /// A slime is no `Monster`: it lets a survival player sleep.
    #[test]
    fn a_slime_does_not_prevent_rest() {
        let mut world = MemoryWorld::new();
        world.put(
            BlockPos::new(0, 0, 0),
            sw("red_bed", &[("facing", "south"), ("part", "foot")]),
        );
        world.put(
            BlockPos::new(0, 0, 1),
            sw("red_bed", &[("facing", "south"), ("part", "head")]),
        );
        world.set_environment(Environment {
            sky_darken: 11,
            ..Environment::default()
        });
        world.add_mob("minecraft:slime", Vec3::new(0.5, 0.0, 0.5));
        let outcome = use_bed(&mut world, BlockPos::new(0, 0, 1), Vec3::new(1.5, 0.0, 0.5));
        assert_eq!(
            outcome.replies.last(),
            Some(&UseReply::StartSleep {
                pos: BlockPos::new(0, 0, 1)
            })
        );
    }

    #[test]
    fn a_sleeping_villager_is_kicked_out_of_the_bed() {
        let mut world = MemoryWorld::new();
        let foot = BlockPos::new(0, 0, 0);
        let head = BlockPos::new(0, 0, 1);
        world.put(
            foot,
            sw("red_bed", &[("facing", "south"), ("part", "foot")]),
        );
        world.put(
            head,
            sw(
                "red_bed",
                &[("facing", "south"), ("part", "head"), ("occupied", "true")],
            ),
        );
        world.set_environment(Environment {
            sky_darken: 11,
            ..Environment::default()
        });
        let ty = crate::entity::types::type_id("minecraft:villager").unwrap();
        let mut villager =
            crate::entity::mob::spawn::create(&mut world, ty, Vec3::new(0.5, 0.0, 1.5));
        crate::entity::mob::spawn::sync_data(&mut villager);
        let id = crate::entity::add_fresh_entity(&mut world, villager);
        let mut players = crate::entity::players::NoPlayers;
        let mut cx = crate::entity::mob::MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert!(cx.start_sleeping(head));
        let near = Vec3::new(1.5, 0.0, 0.5);
        // The click only kicks the villager out: no spawn is set and no sleep starts
        // on this click (a second click does both).
        world.set_game_time(4242);
        let outcome = use_bed(&mut world, head, near);
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Server)
        );
        assert!(outcome.replies.is_empty(), "{:?}", outcome.replies);
        // The next click sets the spawn and starts the player's sleep.
        let outcome = use_bed(&mut world, head, near);
        assert_eq!(
            outcome.replies,
            [
                UseReply::SetRespawn {
                    pos: head,
                    anchor: false
                },
                UseReply::StartSleep { pos: head }
            ]
        );
        match &world.context_ref().entities.get(id).unwrap().kind {
            EntityKind::Mob(mob) => assert_eq!(mob.mob.sleeping_pos, None),
            _ => panic!("not a mob"),
        }
        // `Villager.stopSleeping`: the wake stamps LAST_WOKEN in the villager's brain.
        let last_woken = match &world.context_ref().entities.get(id).unwrap().kind {
            EntityKind::Mob(mob) => {
                mob.ai
                    .as_ref()
                    .and_then(|ai| ai.brain.as_deref())
                    .and_then(|brain| {
                        brain
                            .memories
                            .long(crate::entity::ai::brain::memory::MemoryId::LastWoken)
                    })
            }
            _ => panic!("not a mob"),
        };
        assert_eq!(last_woken, Some(4242), "the wake time is stamped");
        assert!(!get_bool(world.state(head), "occupied"));
        // An occupied bed with no sleeper in it is still refused (another player).
        world.put(
            head,
            sw(
                "red_bed",
                &[("facing", "south"), ("part", "head"), ("occupied", "true")],
            ),
        );
        let outcome = use_bed(&mut world, head, near);
        assert_eq!(
            outcome.replies,
            [UseReply::Message {
                key: "block.minecraft.bed.occupied",
                args: Vec::new(),
                overlay: true
            }]
        );
    }

    /// `AbstractBedBlock.kickVillagerOutOfBed` wakes one villager, the first found.
    #[test]
    fn a_click_wakes_one_villager_of_two() {
        let mut world = MemoryWorld::new();
        let head = BlockPos::new(0, 0, 0);
        let bed = sw(
            "red_bed",
            &[("facing", "south"), ("part", "head"), ("occupied", "false")],
        );
        world.put(head, bed);
        world.set_environment(Environment {
            sky_darken: 11,
            ..Environment::default()
        });
        let ty = crate::entity::types::type_id("minecraft:villager").unwrap();
        let ids: Vec<i32> = (0..2)
            .map(|_| {
                world.put(head, bed);
                let mut villager =
                    crate::entity::mob::spawn::create(&mut world, ty, Vec3::new(0.5, 0.0, 1.5));
                crate::entity::mob::spawn::sync_data(&mut villager);
                let id = crate::entity::add_fresh_entity(&mut world, villager);
                let mut players = crate::entity::players::NoPlayers;
                let mut cx = crate::entity::mob::MobCtx {
                    world: &mut world,
                    players: &mut players,
                    id,
                };
                assert!(cx.start_sleeping(head));
                id
            })
            .collect();
        use_bed(&mut world, head, Vec3::new(1.5, 0.0, 0.5));
        let asleep = ids
            .iter()
            .filter(
                |id| match &world.context_ref().entities.get(**id).unwrap().kind {
                    EntityKind::Mob(mob) => mob.mob.sleeping_pos.is_some(),
                    _ => false,
                },
            )
            .count();
        assert_eq!(asleep, 1);
    }
}

#[cfg(test)]
mod wake_tests;
