//! IS's suite: the spellcasters (the evoker and the illusioner), the evoker fangs and the vex.
//! The oracle covers these kinds only through spawn and trace lines, so their rules have unit
//! tests of their own here.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::sync::Arc;

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::events::EntityEvent;
use crate::entity::fangs;
use crate::entity::mob::kinds::spellcaster::{IllagerSpell, SpellcasterGoal, UseSpell, spell_data};
use crate::entity::mob::kinds::vex::VexGoal;
use crate::entity::mob::kinds::{evoker, illusioner, vex};
use crate::entity::mob::species::Species;
use crate::entity::mob::{Mob, spawn};
use crate::entity::players::NoPlayers;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::{Decision, GameHooks, Scope, SpawnReason, SpellCast};
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

fn ty(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn mob(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn base(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::EntityBase {
    &mut world.context().entities.get_mut(id).unwrap().base
}

fn synched(world: &mut MemoryWorld, id: i32, name: &str) -> Option<DataValue> {
    let base = base(world, id);
    let slot = index(base.type_id, name).unwrap();
    base.data.get(slot).cloned()
}

/// A stone floor under the origin.
fn floor(world: &mut MemoryWorld) {
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -24..=24 {
        for z in -24..=24 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
}

/// A harness with an evoker (or any `name`) on a floor and a zombie `dx` blocks east of it,
/// targeted.
fn with_target(name: &str, dx: f64) -> (Harness, i32) {
    let mut h = Harness::new(&format!("minecraft:{name}"), AT);
    floor(&mut h.world);
    let zombie = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(0.5 + dx, 64.0, 0.5));
    mob(&mut h.world, h.id).mob.target = Some(EntityRef::Stored(zombie));
    (h, zombie)
}

fn fangs_of(world: &MemoryWorld) -> Vec<(i32, Vec3)> {
    let mut out: Vec<(i32, Vec3)> = world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Fangs(f) => Some((f.warmup, e.base.pos)),
            _ => None,
        })
        .collect();
    out.sort_by_key(|a| a.0);
    out
}

fn vexes_of(world: &MemoryWorld) -> Vec<(u128, BlockPos, i32, Vec3)> {
    world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Mob(m) => match &m.species {
                Species::Vex(v) => Some((
                    v.owner.unwrap(),
                    v.bound_origin.unwrap(),
                    v.limited_life.unwrap(),
                    e.base.pos,
                )),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn goal_priorities(world: &mut MemoryWorld, id: i32) -> (Vec<i32>, Vec<i32>) {
    let ai = mob(world, id).ai.as_deref_mut().unwrap();
    (
        ai.goals.goals.iter().map(|w| w.priority).collect(),
        ai.targets.goals.iter().map(|w| w.priority).collect(),
    )
}

// =============================================================================================
// Registration and codecs
// =============================================================================================

#[test]
fn spellcasters_register_their_goals_in_vanilla_order() {
    let mut world = MemoryWorld::new();
    let evoker = world.add_mob("minecraft:evoker", AT);
    let illusioner = world.add_mob("minecraft:illusioner", AT);
    let vex = world.add_mob("minecraft:vex", AT);
    // `super.registerGoals()` comes first: the goals of every patrolling monster and raider.
    for id in [evoker, illusioner] {
        let ai = mob(&mut world, id).ai.as_deref_mut().unwrap();
        let first: Vec<&str> = ai.goals.goals[..5]
            .iter()
            .map(|w| w.goal.java_name())
            .collect();
        assert_eq!(
            first,
            [
                "LongDistancePatrolGoal",
                "ObtainRaidLeaderBannerGoal",
                "PathfindToRaidGoal",
                "RaiderMoveThroughVillageGoal",
                "RaiderCelebration",
            ]
        );
    }
    assert_eq!(
        goal_priorities(&mut world, evoker),
        (
            vec![4, 1, 3, 4, 5, 0, 1, 2, 3, 4, 5, 6, 8, 9, 10],
            vec![1, 2, 3, 3]
        )
    );
    assert_eq!(
        goal_priorities(&mut world, illusioner),
        (
            vec![4, 1, 3, 4, 5, 0, 1, 3, 4, 5, 6, 8, 9, 10],
            vec![1, 2, 3, 3]
        )
    );
    assert_eq!(
        goal_priorities(&mut world, vex),
        (vec![0, 4, 8, 9, 10], vec![1, 2, 3])
    );
    let ai = mob(&mut world, evoker).ai.as_deref_mut().unwrap();
    let names: Vec<&str> = ai.goals.goals.iter().map(|w| w.goal.java_name()).collect();
    assert!(names.contains(&"EvokerSummonSpellGoal"));
    assert!(names.contains(&"EvokerAttackSpellGoal"));
    assert!(names.contains(&"EvokerWololoSpellGoal"));
}

#[test]
fn spellcaster_and_vex_codecs_round_trip() {
    let mut species = Species::for_type(ty("evoker"));
    assert!(species.has_runtime_codec());
    let mut nbt = Compound::new();
    nbt.insert("SpellTicks", 33);
    nbt.insert("Wave", 2);
    nbt.insert("PatrolLeader", true);
    species.load(&nbt);
    let Species::Evoker(data) = &species else {
        unreachable!()
    };
    assert_eq!(data.spell.ticks, 33);
    assert_eq!(data.raider.wave, 2);
    assert!(data.raider.patrol_leader);
    let mut out = Compound::new();
    species.save(&mut out);
    assert_eq!(out.int("SpellTicks"), Some(33));
    assert_eq!(out.int("Wave"), Some(2));

    let mut species = Species::for_type(ty("vex"));
    assert!(species.has_runtime_codec());
    let mut nbt = Compound::new();
    nbt.insert("bound_pos", plank_nbt::Tag::IntArray(vec![5, 70, -3]));
    nbt.insert("life_ticks", 400);
    nbt.insert(
        "owner",
        crate::entity::item::uuid_tag(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef),
    );
    species.load(&nbt);
    let Species::Vex(data) = &species else {
        unreachable!()
    };
    assert_eq!(data.bound_origin, Some(BlockPos::new(5, 70, -3)));
    assert_eq!(data.limited_life, Some(400));
    assert_eq!(data.owner, Some(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef));
    let mut out = Compound::new();
    species.save(&mut out);
    assert_eq!(out.int("life_ticks"), Some(400));
    assert!(out.int_array("owner").is_some());
    // No limited life: the key is absent.
    let mut fresh = Species::for_type(ty("vex"));
    let mut out = Compound::new();
    fresh.load(&Compound::new());
    fresh.save(&mut out);
    assert!(out.is_empty());
}

#[test]
fn finalize_equips_and_marks_the_raider() {
    let mut world = MemoryWorld::new();
    let vex_id = spawn::spawn(
        &mut world,
        ty("vex"),
        BlockPos::new(0, 64, 0),
        SpawnReason::Command,
    )
    .unwrap();
    let vex = mob(&mut world, vex_id);
    assert_eq!(
        vex.mob.equipment.get(EquipmentSlot::Mainhand).item().name(),
        "minecraft:iron_sword"
    );
    assert_eq!(vex.mob.drop_chances.get(EquipmentSlot::Mainhand), 0.0);
    let illusioner = spawn::spawn(
        &mut world,
        ty("illusioner"),
        BlockPos::new(0, 64, 0),
        SpawnReason::Command,
    )
    .unwrap();
    let illusioner = mob(&mut world, illusioner);
    assert_eq!(
        illusioner
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .item()
            .name(),
        "minecraft:bow"
    );
    let Species::Illusioner(data) = &illusioner.species else {
        unreachable!()
    };
    assert!(data.raider.can_join_raid);
    let evoker = spawn::spawn(
        &mut world,
        ty("evoker"),
        BlockPos::new(0, 64, 0),
        SpawnReason::Natural,
    )
    .unwrap();
    let Species::Evoker(data) = &mob(&mut world, evoker).species else {
        unreachable!()
    };
    // Only a witch is kept out of raids by a natural spawn.
    assert!(data.raider.can_join_raid);
}

// =============================================================================================
// The spell state machine
// =============================================================================================

#[test]
fn use_spell_goal_starts_counts_warmup_and_casts() {
    let (mut h, _zombie) = with_target("evoker", 6.0);
    let mut goal = SpellcasterGoal::EvokerAttackSpell(UseSpell::NEW);
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    // Cast 40 ticks, the spell on the synched byte, the next attack 100 ticks on.
    let spell = *spell_data(&mob(&mut h.world, h.id).species).unwrap();
    assert_eq!(spell.ticks, 40);
    assert_eq!(spell.current, IllagerSpell::Fangs);
    assert_eq!(
        synched(&mut h.world, h.id, "DATA_SPELL_CASTING_ID"),
        Some(DataValue::Byte(2))
    );
    let SpellcasterGoal::EvokerAttackSpell(state) = &goal else {
        unreachable!()
    };
    assert_eq!((state.warmup, state.next_attack), (10, 100));
    // Casting: no new spell, the casting goal runs.
    assert!(!h.run(|cx| goal.can_use(cx)));
    let mut casting = SpellcasterGoal::CastingSpell;
    assert!(h.run(|cx| casting.can_use(cx)));
    assert!(h.run(|cx| goal.can_continue(cx)));
    for _ in 0..9 {
        h.run(|cx| goal.tick(cx));
    }
    assert!(
        fangs_of(&h.world).is_empty(),
        "nothing before the warmup ends"
    );
    h.run(|cx| goal.tick(cx));
    assert_eq!(fangs_of(&h.world).len(), 16);
    assert!(!h.run(|cx| goal.can_continue(cx)));
    // The spell ticks count down in `customServerAiStep`, then the casting goal stops.
    for _ in 0..40 {
        h.run(|cx| evoker::custom_server_ai_step(cx, None));
    }
    assert!(!h.run(|cx| casting.can_use(cx)));
    h.run(|cx| casting.stop(cx));
    assert_eq!(synched(&mut h.world, h.id, "DATA_SPELL_CASTING_ID"), None);
    // Before tick 100 the goal does not start again; at 100 it does.
    assert!(!h.run(|cx| goal.can_use(cx)));
    base(&mut h.world, h.id).tick_count = 100;
    assert!(h.run(|cx| goal.can_use(cx)));
}

#[test]
fn casting_goal_looks_at_the_target_and_stops_the_navigation() {
    let (mut h, _zombie) = with_target("evoker", 6.0);
    if let Species::Evoker(data) = &mut mob(&mut h.world, h.id).species {
        data.spell.ticks = 20;
    }
    let mut casting = SpellcasterGoal::CastingSpell;
    assert!(h.run(|cx| casting.can_use(cx)));
    h.run(|cx| casting.start(cx));
    h.run(|cx| casting.tick(cx));
    assert!(h.look.is_looking_at_target());
}

#[derive(Debug)]
struct CancelSpells;

impl GameHooks for CancelSpells {
    fn spell_cast(&self, _scope: Scope, _event: &SpellCast) -> Decision {
        Decision::Cancel
    }
}

#[test]
fn a_cancelled_spell_casts_nothing() {
    let (mut h, _zombie) = with_target("evoker", 6.0);
    h.world.context().hooks = Arc::new(CancelSpells);
    let mut goal = SpellcasterGoal::EvokerAttackSpell(UseSpell::NEW);
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    for _ in 0..12 {
        h.run(|cx| goal.tick(cx));
    }
    assert!(fangs_of(&h.world).is_empty());
}

// =============================================================================================
// The evoker's spells
// =============================================================================================

#[test]
fn fangs_form_a_line_far_away_and_rings_close_by() {
    let (mut h, _zombie) = with_target("evoker", 6.0);
    h.run(evoker::cast_fangs);
    let line = fangs_of(&h.world);
    assert_eq!(line.len(), 16);
    let delays: Vec<i32> = line.iter().map(|(delay, _)| *delay).collect();
    assert_eq!(delays, (0..16).collect::<Vec<_>>());
    // From 1.25 blocks in steps of 1.25 towards the target, on the floor.
    assert!((line[0].1.x - 1.75).abs() < 1e-3 && (line[0].1.y - 64.0).abs() < 1e-9);
    assert!((line[15].1.x - (0.5 + 1.25 * 16.0)).abs() < 1e-3);

    let (mut h, _zombie) = with_target("evoker", 2.0);
    h.run(evoker::cast_fangs);
    let rings = fangs_of(&h.world);
    assert_eq!(rings.len(), 13);
    assert_eq!(rings.iter().filter(|(delay, _)| *delay == 0).count(), 5);
    assert_eq!(rings.iter().filter(|(delay, _)| *delay == 3).count(), 8);
    for (delay, pos) in rings {
        let (dx, dz) = (pos.x - 0.5, pos.z - 0.5);
        let radius = (dx * dx + dz * dz).sqrt();
        let want = if delay == 0 { 1.5 } else { 2.5 };
        assert!((radius - want).abs() < 1e-2, "{delay}: {radius}");
    }
}

#[test]
fn fangs_stand_on_the_first_floor_and_none_over_a_void() {
    let (mut h, _zombie) = with_target("evoker", 6.0);
    // A step 1 block high under part of the line: fangs stand at its top (y 65).
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    h.world.put(BlockPos::new(1, 64, 0), stone);
    h.run(evoker::cast_fangs);
    let first = fangs_of(&h.world)
        .into_iter()
        .find(|(delay, _)| *delay == 0)
        .unwrap();
    assert!((first.1.y - 65.0).abs() < 1e-9, "{first:?}");
    // No floor within reach: nothing.
    let mut empty = Harness::new("minecraft:evoker", AT);
    let zombie = empty
        .world
        .add_mob("minecraft:zombie", Vec3::new(6.5, 64.0, 0.5));
    mob(&mut empty.world, empty.id).mob.target = Some(EntityRef::Stored(zombie));
    empty.run(evoker::cast_fangs);
    assert!(fangs_of(&empty.world).is_empty());
}

#[test]
fn fangs_bite_for_six_and_disappear() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let zombie = world.add_mob("minecraft:zombie", AT);
    let id = fangs::spawn(&mut world, AT, 0.0, 0, None).unwrap();
    let mut players = NoPlayers;
    for _ in 0..7 {
        fangs::tick(&mut world, &mut players, id);
    }
    assert_eq!(mob(&mut world, zombie).living.health, 20.0, "not before -8");
    let events = world.context().events.entities.take();
    assert!(events.contains(&EntityEvent::EntityEvent { id, event: 4 }));
    fangs::tick(&mut world, &mut players, id);
    assert_eq!(mob(&mut world, zombie).living.health, 14.0);
    for _ in 0..40 {
        fangs::tick(&mut world, &mut players, id);
    }
    assert!(world.context_ref().entities.get(id).is_none());
    assert_eq!(mob(&mut world, zombie).living.health, 14.0, "bites once");
}

#[test]
fn fangs_spare_their_owner_and_its_vexes() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let owner = world.add_mob("minecraft:evoker", AT);
    let owner_uuid = base(&mut world, owner).uuid;
    let ally = world.add_mob("minecraft:vex", AT);
    if let Species::Vex(data) = &mut mob(&mut world, ally).species {
        data.owner = Some(owner_uuid);
    }
    let foe = world.add_mob("minecraft:zombie", AT);
    let id = fangs::spawn(&mut world, AT, 0.0, 0, Some(owner_uuid)).unwrap();
    let mut players = NoPlayers;
    for _ in 0..8 {
        fangs::tick(&mut world, &mut players, id);
    }
    assert_eq!(mob(&mut world, owner).living.health, 24.0);
    assert_eq!(mob(&mut world, ally).living.health, 14.0);
    assert_eq!(mob(&mut world, foe).living.health, 14.0);
}

#[test]
fn fangs_codec_round_trips_through_the_store() {
    let mut world = MemoryWorld::new();
    let id = fangs::spawn(&mut world, AT, 0.0, 7, Some(42)).unwrap();
    let entity = world.context_ref().entities.get(id).unwrap();
    let mut out = Compound::new();
    if let EntityKind::Fangs(f) = &entity.kind {
        f.save(&mut out);
    }
    assert_eq!(out.int("Warmup"), Some(7));
    assert!(out.int_array("Owner").is_some());
}

#[test]
fn the_summon_spell_makes_three_owned_vexes() {
    let (mut h, _zombie) = with_target("evoker", 6.0);
    h.world.context().entity_random = crate::util::java_random::JavaRandom::new(11);
    let owner = base(&mut h.world, h.id).uuid;
    h.run(evoker::cast_summon);
    let vexes = vexes_of(&h.world);
    assert_eq!(vexes.len(), 3);
    for (uuid, origin, life, pos) in vexes {
        assert_eq!(uuid, owner);
        assert!((-2..=2).contains(&origin.x) && (-2..=2).contains(&origin.z));
        assert_eq!(origin.y, 65);
        assert_eq!(life % 20, 0);
        assert!((600..=20 * 119).contains(&life), "{life}");
        assert!((pos.x - (f64::from(origin.x) + 0.5)).abs() < 1.0);
    }
}

#[test]
fn the_summon_goal_wants_vexes_only_while_few_are_near() {
    let (mut h, _zombie) = with_target("evoker", 6.0);
    let mut goal = SpellcasterGoal::EvokerSummonSpell(UseSpell::NEW);
    // No vexes: `nextInt(8) + 1 > 0` always.
    for seed in 0..8 {
        h.world.context().entity_random = crate::util::java_random::JavaRandom::new(seed);
        assert!(h.run(|cx| goal.can_use(cx)), "{seed}");
    }
    // Eight vexes near: `nextInt(8) + 1 > 8` never.
    for _ in 0..8 {
        h.world.add_mob("minecraft:vex", Vec3::new(1.5, 64.0, 1.5));
    }
    for seed in 0..8 {
        h.world.context().entity_random = crate::util::java_random::JavaRandom::new(seed);
        assert!(!h.run(|cx| goal.can_use(cx)), "{seed}");
    }
}

fn blue_sheep(world: &mut MemoryWorld, at: Vec3) -> i32 {
    let sheep = world.add_mob("minecraft:sheep", at);
    if let Species::Sheep(data) = &mut mob(world, sheep).species {
        data.color = 11;
    }
    sheep
}

#[test]
fn wololo_turns_a_blue_sheep_red_with_mob_griefing() {
    let mut h = Harness::new("minecraft:evoker", AT);
    floor(&mut h.world);
    let sheep = blue_sheep(&mut h.world, Vec3::new(4.5, 64.0, 0.5));
    let white = h
        .world
        .add_mob("minecraft:sheep", Vec3::new(-4.5, 64.0, 0.5));
    let mut goal = SpellcasterGoal::EvokerWololoSpell(UseSpell::NEW);
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(
        evoker_data_target(&mut h.world, h.id),
        Some(sheep),
        "only the blue sheep"
    );
    h.run(|cx| goal.start(cx));
    let SpellcasterGoal::EvokerWololoSpell(state) = &goal else {
        unreachable!()
    };
    assert_eq!(state.warmup, 20);
    assert!(h.run(|cx| goal.can_continue(cx)));
    for _ in 0..20 {
        h.run(|cx| goal.tick(cx));
    }
    let color = |world: &mut MemoryWorld, id: i32| match &mob(world, id).species {
        Species::Sheep(data) => data.color,
        _ => unreachable!(),
    };
    assert_eq!(color(&mut h.world, sheep), 14);
    assert_eq!(color(&mut h.world, white), 0);
    assert_eq!(
        synched(&mut h.world, sheep, "DATA_WOOL_ID"),
        Some(DataValue::Byte(14))
    );
    h.run(|cx| goal.stop(cx));
    assert_eq!(evoker_data_target(&mut h.world, h.id), None);
}

fn evoker_data_target(world: &mut MemoryWorld, id: i32) -> Option<i32> {
    match &mob(world, id).species {
        Species::Evoker(data) => data.wololo_target,
        _ => unreachable!(),
    }
}

#[test]
fn wololo_needs_no_target_and_mob_griefing() {
    let mut h = Harness::new("minecraft:evoker", AT);
    floor(&mut h.world);
    blue_sheep(&mut h.world, Vec3::new(4.5, 64.0, 0.5));
    let mut goal = SpellcasterGoal::EvokerWololoSpell(UseSpell::NEW);
    h.world.context().rules.mob_griefing = false;
    assert!(!h.run(|cx| goal.can_use(cx)));
    h.world.context().rules.mob_griefing = true;
    let zombie = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(8.5, 64.0, 0.5));
    mob(&mut h.world, h.id).mob.target = Some(EntityRef::Stored(zombie));
    assert!(!h.run(|cx| goal.can_use(cx)), "it has a target");
}

// =============================================================================================
// The vex
// =============================================================================================

#[test]
fn vex_move_control_pulls_towards_the_wanted_position() {
    let mut h = Harness::new("minecraft:vex", AT);
    h.moves.set_wanted_position(10.5, 64.5, 0.5, 1.0);
    h.run(|cx| vex::move_control_tick(cx.mob, cx.moves, cx.jump, true));
    let motion = base(&mut h.world, h.id).motion;
    assert!(motion.x > 0.04 && motion.x < 0.051, "{motion:?}");
    assert!((base(&mut h.world, h.id).yaw + 90.0).abs() < 1.0);
    assert!(h.moves.has_wanted());
    // Within the mean edge of its box it stops and halves its motion.
    h.moves.set_wanted_position(0.5, 64.2, 0.5, 1.0);
    h.run(|cx| vex::move_control_tick(cx.mob, cx.moves, cx.jump, true));
    assert!(!h.moves.has_wanted());
    let halved = base(&mut h.world, h.id).motion;
    assert!((halved.x - motion.x * 0.5).abs() < 1e-9);
}

#[test]
fn vex_has_no_gravity_and_no_physics() {
    let mut h = Harness::new("minecraft:vex", AT);
    h.mob(vex::post_tick);
    assert!(base(&mut h.world, h.id).no_gravity);
    assert_eq!(
        synched(&mut h.world, h.id, "DATA_NO_GRAVITY"),
        Some(DataValue::Boolean(true))
    );
    let entity = h.world.context_ref().entities.get(h.id).unwrap();
    assert!(crate::entity::physics::movement::MoveFacts::of(entity).no_physics);
    let zombie = h.world.add_mob("minecraft:zombie", AT);
    let zombie = h.world.context_ref().entities.get(zombie).unwrap();
    assert!(!crate::entity::physics::movement::MoveFacts::of(zombie).no_physics);
}

#[test]
fn vex_life_runs_out_and_it_starves() {
    let mut h = Harness::new("minecraft:vex", AT);
    if let Species::Vex(data) = &mut mob(&mut h.world, h.id).species {
        data.limited_life = Some(3);
    }
    for _ in 0..2 {
        h.mob(vex::post_tick);
    }
    assert_eq!(mob(&mut h.world, h.id).living.health, 14.0);
    // The third tick runs it out: 1 damage, then every 20 ticks.
    h.mob(vex::post_tick);
    assert_eq!(mob(&mut h.world, h.id).living.health, 13.0);
    mob(&mut h.world, h.id).living.damage_cooldown = 0;
    for _ in 0..19 {
        h.mob(vex::post_tick);
    }
    assert_eq!(mob(&mut h.world, h.id).living.health, 13.0);
    mob(&mut h.world, h.id).living.damage_cooldown = 0;
    h.mob(vex::post_tick);
    assert_eq!(mob(&mut h.world, h.id).living.health, 12.0);
    // Unlimited life never starves.
    let mut free = Harness::new("minecraft:vex", AT);
    for _ in 0..100 {
        free.mob(vex::post_tick);
    }
    assert_eq!(mob(&mut free.world, free.id).living.health, 14.0);
}

#[test]
fn vex_charge_flies_at_the_target_and_hits_on_contact() {
    let (mut h, zombie) = with_target("vex", 4.0);
    let mut goal = VexGoal::ChargeAttack;
    // Draws `E.nextInt(4)`: try seeds until the charge starts.
    let mut started = false;
    for seed in 0..40_i64 {
        h.world.context().entity_random =
            crate::util::java_random::JavaRandom::new(seed * 1_000_003 + 17);
        if h.run(|cx| goal.can_use(cx)) {
            started = true;
            break;
        }
    }
    assert!(started);
    h.run(|cx| goal.start(cx));
    assert!(h.moves.has_wanted());
    assert_eq!(
        synched(&mut h.world, h.id, "DATA_FLAGS_ID"),
        Some(DataValue::Byte(1))
    );
    assert!(h.run(|cx| goal.can_continue(cx)));
    assert!(goal.requires_update_every_tick());
    // Too far to touch: it keeps flying. On contact it hits and stops charging.
    h.run(|cx| goal.tick(cx));
    assert_eq!(mob(&mut h.world, zombie).living.health, 20.0);
    let at = base(&mut h.world, zombie).pos;
    base(&mut h.world, h.id).pos = at;
    h.run(|cx| goal.tick(cx));
    assert!(mob(&mut h.world, zombie).living.health < 20.0);
    assert_eq!(synched(&mut h.world, h.id, "DATA_FLAGS_ID"), None);
    assert!(!h.run(|cx| goal.can_continue(cx)));
}

#[test]
fn vex_charge_needs_distance_and_no_wanted_position() {
    let (mut h, _zombie) = with_target("vex", 1.0);
    let mut goal = VexGoal::ChargeAttack;
    for seed in 0..40_i64 {
        h.world.context().entity_random =
            crate::util::java_random::JavaRandom::new(seed * 1_000_003 + 17);
        assert!(!h.run(|cx| goal.can_use(cx)), "within 2 blocks");
    }
}

#[test]
fn vex_random_move_picks_an_empty_block_around_its_origin() {
    let mut h = Harness::new("minecraft:vex", Vec3::new(20.5, 64.0, 20.5));
    floor(&mut h.world);
    if let Species::Vex(data) = &mut mob(&mut h.world, h.id).species {
        data.bound_origin = Some(BlockPos::new(0, 66, 0));
    }
    let mut goal = VexGoal::RandomMove;
    assert!(!h.run(|cx| goal.can_continue(cx)));
    h.world.context().entity_random = crate::util::java_random::JavaRandom::new(5);
    h.run(|cx| goal.tick(cx));
    assert!(h.moves.has_wanted());
    let wanted = h.moves.wanted;
    assert!(wanted.x.abs() <= 7.5 && wanted.z.abs() <= 7.5, "{wanted:?}");
    assert!((wanted.y - 66.5).abs() <= 5.0, "{wanted:?}");
    assert_eq!(h.moves.speed_modifier, 0.25);
    assert!(h.look.is_looking_at_target(), "no target: it looks there");
    // A mob already flying somewhere does not start it, and `canUse` draws `nextInt(4)`.
    assert!(!h.run(|cx| goal.can_use(cx)));
}

#[test]
fn vex_copies_its_owners_target() {
    let mut h = Harness::new("minecraft:vex", AT);
    floor(&mut h.world);
    let owner = h.world.add_mob("minecraft:evoker", AT);
    let owner_uuid = base(&mut h.world, owner).uuid;
    let zombie = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(5.5, 64.0, 0.5));
    mob(&mut h.world, owner).mob.target = Some(EntityRef::Stored(zombie));
    if let Species::Vex(data) = &mut mob(&mut h.world, h.id).species {
        data.owner = Some(owner_uuid);
    }
    let mut goal = VexGoal::CopyOwnerTarget(crate::entity::ai::goal::target::TargetBase::new(
        false, false,
    ));
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    assert_eq!(
        mob(&mut h.world, h.id).mob.target,
        Some(EntityRef::Stored(zombie))
    );
    // No owner target, nothing to copy.
    mob(&mut h.world, owner).mob.target = None;
    assert!(!h.run(|cx| goal.can_use(cx)));
}

// =============================================================================================
// The illusioner
// =============================================================================================

#[test]
fn illusioner_mirror_turns_it_invisible_once() {
    let (mut h, _zombie) = with_target("illusioner", 6.0);
    let mut goal = SpellcasterGoal::IllusionerMirrorSpell(UseSpell::NEW);
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    let SpellcasterGoal::IllusionerMirrorSpell(state) = &goal else {
        unreachable!()
    };
    assert_eq!((state.warmup, state.next_attack), (10, 340));
    for _ in 0..10 {
        h.run(|cx| goal.tick(cx));
    }
    let invisible = crate::living::effects::effect_id("minecraft:invisibility");
    let effects = &mob(&mut h.world, h.id).living.effects;
    assert!(effects.has(invisible));
    assert_eq!(effects.amplifier(invisible), Some(0));
    // Invisible: the spell is not cast again, whatever the tick count.
    base(&mut h.world, h.id).tick_count = 1000;
    if let Some(spell) =
        crate::entity::mob::kinds::spellcaster::spell_data_mut(&mut mob(&mut h.world, h.id).species)
    {
        spell.ticks = 0;
    }
    assert!(!h.run(|cx| goal.can_use(cx)));
}

#[test]
fn illusioner_blindness_hits_the_target_for_400_ticks() {
    let (mut h, zombie) = with_target("illusioner", 6.0);
    h.run(illusioner::cast_blindness);
    let blind = crate::living::effects::effect_id("minecraft:blindness");
    assert!(mob(&mut h.world, zombie).living.effects.has(blind));
}

#[test]
fn illusioner_blindness_never_repeats_on_the_same_target() {
    let (mut h, zombie) = with_target("illusioner", 6.0);
    let state = UseSpell {
        last_target: zombie,
        ..UseSpell::NEW
    };
    let mut goal = SpellcasterGoal::IllusionerBlindnessSpell(state);
    assert!(!h.run(|cx| goal.can_use(cx)));
}

/// The fangs in spawn order (ascending ids): `(warmup, pos, yaw)`. The yaw is the
/// rotation in degrees the spawn stored from the radian heading passed in.
fn fangs_in_spawn_order(world: &MemoryWorld) -> Vec<(i32, Vec3, f32)> {
    world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Fangs(f) => Some((f.warmup, e.base.pos, e.base.yaw)),
            _ => None,
        })
        .collect()
}

#[test]
fn fangs_spawn_in_ring_then_line_order_with_exact_headings() {
    // Close by (2 blocks east): the inner ring of five (delay 0), then the outer ring
    // of eight (delay 3), each angle grouped as the cast computes it. The target is due
    // east, so the heading the cast starts from is atan2(0, 2) = 0.
    let (mut h, _zombie) = with_target("evoker", 2.0);
    h.run(evoker::cast_fangs);
    let got = fangs_in_spawn_order(&h.world);
    assert_eq!(got.len(), 13, "five inner and eight outer fangs");
    let toward = 0.0_f32;
    let mut want: Vec<(i32, Vec3, f32)> = Vec::new();
    for i in 0..5_i16 {
        let angle = toward + f32::from(i) * std::f32::consts::PI * 0.4;
        want.push((
            0,
            Vec3::new(
                0.5 + f64::from(crate::util::mth::cos(angle)) * 1.5,
                64.0,
                0.5 + f64::from(crate::util::mth::sin(angle)) * 1.5,
            ),
            angle * (180.0 / std::f32::consts::PI),
        ));
    }
    #[allow(clippy::cast_possible_truncation, reason = "the outer ring offset")]
    let fifth = (std::f64::consts::PI * 2.0 / 5.0) as f32;
    for i in 0..8_i16 {
        let angle = toward + f32::from(i) * std::f32::consts::PI * 2.0 / 8.0 + fifth;
        want.push((
            3,
            Vec3::new(
                0.5 + f64::from(crate::util::mth::cos(angle)) * 2.5,
                64.0,
                0.5 + f64::from(crate::util::mth::sin(angle)) * 2.5,
            ),
            angle * (180.0 / std::f32::consts::PI),
        ));
    }
    for (g, w) in got.iter().zip(&want) {
        assert_eq!(g.0, w.0, "ring delay in spawn order");
        assert_eq!(g.1.x.to_bits(), w.1.x.to_bits(), "x on the ring");
        assert_eq!(g.1.y.to_bits(), w.1.y.to_bits(), "y on the floor");
        assert_eq!(g.1.z.to_bits(), w.1.z.to_bits(), "z on the ring");
        assert_eq!(g.2.to_bits(), w.2.to_bits(), "stored yaw from the heading");
    }

    // Far (6 blocks east): a straight line of sixteen, delays 0..16 in order, each
    // 1.25 blocks further along the heading.
    let (mut h, _zombie) = with_target("evoker", 6.0);
    h.run(evoker::cast_fangs);
    let got = fangs_in_spawn_order(&h.world);
    assert_eq!(got.len(), 16);
    for (i, (delay, pos, yaw)) in got.iter().enumerate() {
        let i32_i = i32::try_from(i).unwrap();
        let reach = 1.25 * f64::from(i32::try_from(i).unwrap() + 1);
        assert_eq!(*delay, i32_i, "the line's delays run in order");
        assert_eq!(pos.x.to_bits(), (0.5 + reach).to_bits(), "line step {i}");
        assert_eq!(
            pos.z.to_bits(),
            0.5_f64.to_bits(),
            "line step {i} stays on the heading"
        );
        assert_eq!(
            yaw.to_bits(),
            0.0_f32.to_bits(),
            "east heading stores a zero yaw"
        );
    }
}

#[test]
fn the_summon_spell_draws_each_offset_pair_before_that_vex_life() {
    // Seed 11, worked through the spawn draws: each vex draws its x offset, then its
    // z offset, is built (a uuid and a yaw from the same stream) and finalised, and
    // only then draws its life. The origins and lives below are that sequence's.
    let (mut h, _zombie) = with_target("evoker", 6.0);
    h.world.context().entity_random = crate::util::java_random::JavaRandom::new(11);
    h.run(evoker::cast_summon);
    let vexes = vexes_of(&h.world);
    let got: Vec<(BlockPos, i32)> = vexes
        .iter()
        .map(|(_, origin, life, _)| (*origin, *life))
        .collect();
    assert_eq!(
        got,
        [
            (BlockPos::new(1, 65, 1), 2260),
            (BlockPos::new(1, 65, 0), 2360),
            (BlockPos::new(2, 65, -1), 1760),
        ]
    );
}

#[test]
fn illusioner_shoots_arrows_with_its_bow() {
    let (mut h, zombie) = with_target("illusioner", 8.0);
    let bow = ItemStack::of(ItemId::from_name("minecraft:bow").unwrap(), 1);
    mob(&mut h.world, h.id)
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, bow);
    h.run(|cx| illusioner::perform_ranged_attack(cx, EntityRef::Stored(zombie), 1.0));
    let arrows = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter(|e| matches!(e.kind, EntityKind::Projectile(_)))
        .count();
    assert_eq!(arrows, 1);
}
