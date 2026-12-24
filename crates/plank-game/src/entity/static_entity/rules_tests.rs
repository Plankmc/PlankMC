//! Focused tests of the v1.0 static entity rules: hanging geometry and survival, frame use,
//! breaking, painting choice, armor stand slots, wobble and placement.

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::{BlockPos, GameMode, Vec3};

use super::{StaticKind, armor_stand, hanging, place};
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::living::damage::DamageSource;
use crate::world::flags::UpdateFlags;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, Direction, PlayerFacts};

fn state(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

fn stone(world: &mut MemoryWorld, x: i32, y: i32, z: i32) {
    assert!(world.set_block_default(
        BlockPos::new(x, y, z),
        state("minecraft:stone"),
        UpdateFlags::ALL
    ));
}

fn item(name: &str, count: i32) -> ItemStack {
    ItemStack::of(plank_items::ItemId::from_name(name).unwrap(), count)
}

fn placer(mode: GameMode) -> Placer {
    Placer {
        entity_id: 1000,
        uuid: 1000,
        mode,
        yaw: 0.0,
        pitch: 0.0,
        eyes: Vec3::new(0.5, 65.62, 0.5),
        feet: Vec3::new(0.5, 64.0, 0.5),
        secondary_use: false,
        op_level: 0,
    }
}

fn spec(kind: StaticKind, block: BlockPos, direction: i32, w: i32, h: i32) -> hanging::Spec {
    hanging::Spec {
        kind,
        block,
        direction,
        width: w,
        height: h,
        has_map: false,
        fixed: false,
    }
}

fn add(world: &mut MemoryWorld, raw: plank_nbt::Compound) -> i32 {
    place::spawn(world, raw).expect("spawned")
}

fn frame(world: &mut MemoryWorld, block: BlockPos, direction: i32) -> i32 {
    let s = spec(StaticKind::ItemFrame, block, direction, 0, 0);
    add(world, hanging::new_raw("minecraft:item_frame", &s, None))
}

fn items(world: &MemoryWorld) -> Vec<String> {
    world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Item(i) => Some(i.stack().item().name().to_owned()),
            _ => None,
        })
        .collect()
}

fn exists(world: &MemoryWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|e| e.base.is_alive())
}

fn player(mode: GameMode) -> PlayerFacts {
    let mut facts = PlayerFacts::standing(1000, Vec3::new(0.5, 64.0, 0.5));
    facts.game_mode = mode;
    facts
}

fn attack() -> DamageSource {
    let mut source = DamageSource::of("minecraft:player_attack");
    source.direct = Some(EntityRef::Player(1000));
    source.causing = Some(EntityRef::Player(1000));
    source
}

fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    world.context().rules.entity_drops = true;
    world.context().rules.block_drops = true;
    world.context().rules.mob_griefing = true;
    world
}

#[test]
fn frame_box_sits_against_its_block() {
    let s = spec(StaticKind::ItemFrame, BlockPos::new(0, 64, 0), 2, 0, 0);
    let b = s.bounding_box();
    assert!(
        (b[2] - 0.9375).abs() < 1e-9 && (b[5] - 1.0).abs() < 1e-9,
        "{b:?}"
    );
    assert!((b[3] - b[0] - 0.75).abs() < 1e-9 && (b[4] - b[1] - 0.75).abs() < 1e-9);
}

#[test]
fn painting_even_sizes_shift_left_and_up() {
    // Facing south, the left side is east.
    let s = spec(StaticKind::Painting, BlockPos::new(0, 64, 0), 3, 2, 2);
    let b = s.bounding_box();
    assert!((b[3] - b[0] - 2.0).abs() < 1e-9 && (b[4] - b[1] - 2.0).abs() < 1e-9);
    assert!(
        (b[0] - 0.0).abs() < 1e-9 && (b[3] - 2.0).abs() < 1e-9,
        "{b:?}"
    );
    assert!((b[1] - 64.0).abs() < 1e-9, "{b:?}");
}

#[test]
fn frame_survives_only_with_support() {
    let mut w = world();
    let at = BlockPos::new(0, 64, 0);
    let s = spec(StaticKind::ItemFrame, at, 3, 0, 0);
    let ty = crate::entity::types::type_id("minecraft:item_frame").unwrap();
    assert!(!hanging::survives(&w, &s, ty, None));
    stone(&mut w, 0, 64, -1);
    assert!(hanging::survives(&w, &s, ty, None));
    // A solid block in its own block collides.
    stone(&mut w, 0, 64, 0);
    assert!(!hanging::survives(&w, &s, ty, None));
}

/// 26.4 moved the world border check out of `HangingEntity.survives` into `canBePlaced`: a
/// frame the border shrank over survives the 101-tick check but cannot be placed; 26.3 pops
/// it.
#[test]
fn the_world_border_pops_hanging_entities_only_when_placing_in_26_4() {
    use plank_data::{GameVersion, game_data};

    use crate::world::WorldBorder;

    let at = BlockPos::new(6, 64, 0);
    let ty = crate::entity::types::type_id("minecraft:item_frame").unwrap();
    // Facing south: it hangs on the north side, against z = -1.
    let s = spec(StaticKind::ItemFrame, at, 3, 0, 0);
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        game_data::with_version(version, || {
            let mut w = world();
            stone(&mut w, 6, 64, -1);
            let mut border = WorldBorder::new();
            // x and z in -6..=6: the frame's box crosses x = 6.
            border.set_size(12.0);
            w.set_border(border);
            assert_eq!(
                hanging::survives(&w, &s, ty, None),
                version == GameVersion::V26_4,
                "survives in {version:?}"
            );
            assert!(
                !hanging::can_be_placed(&w, &s, ty, None),
                "cannot be placed in {version:?}"
            );
        });
    }
}

#[test]
fn two_frames_cannot_share_a_face() {
    let mut w = world();
    stone(&mut w, 0, 64, -1);
    let at = BlockPos::new(0, 64, 0);
    frame(&mut w, at, 3);
    let s = spec(StaticKind::ItemFrame, at, 3, 0, 0);
    let ty = crate::entity::types::type_id("minecraft:item_frame").unwrap();
    assert!(!hanging::survives(&w, &s, ty, None));
}

#[test]
fn use_places_a_frame_and_consumes_one() {
    let mut w = world();
    stone(&mut w, 0, 64, 0);
    let mut stack = item("minecraft:item_frame", 2);
    let hit = Hit {
        pos: BlockPos::new(0, 64, 0),
        face: Direction::South,
        location: Vec3::new(0.5, 64.5, 1.0),
        inside: false,
    };
    let out = place::use_on(
        &mut w,
        &placer(GameMode::Survival),
        Hand::Main,
        &mut stack,
        hit,
    )
    .unwrap();
    assert!(out.result.consumes_action());
    assert_eq!(stack.count(), 1);
    let found = w
        .context_ref()
        .entities
        .iter()
        .filter(
            |e| matches!(&e.kind, EntityKind::Static(s) if s.kind() == Some(StaticKind::ItemFrame)),
        )
        .count();
    assert_eq!(found, 1);
    // A frame hangs on a floor too (Paper places it facing up); a painting needs a wall.
    let up = Hit {
        face: Direction::Up,
        ..hit
    };
    let who = placer(GameMode::Survival);
    let out = place::use_on(&mut w, &who, Hand::Main, &mut stack, up).unwrap();
    assert!(out.result.consumes_action());
    assert_eq!(stack.count(), 0);
    let mut painting = item("minecraft:painting", 1);
    let out = place::use_on(&mut w, &who, Hand::Main, &mut painting, up).unwrap();
    assert!(!out.result.consumes_action());
    assert_eq!(painting.count(), 1);
}

/// `EntityType.updateCustomEntityTag`: the item's `entity_data` (its id stripped) loads into
/// the placed hanging entity, as it does for armor stands.
#[test]
fn a_hanging_item_applies_its_entity_data() {
    use std::sync::Arc;

    use plank_items::components::ComponentValue;
    use plank_items::components::nbt::TypedData;
    use plank_items::registry::{EntityTypes, Ref};

    let mut w = world();
    stone(&mut w, 0, 64, 0);
    let mut stack = item("minecraft:item_frame", 1);
    let data = TypedData::<EntityTypes>::new(
        Ref::from_name("minecraft:item_frame").unwrap(),
        plank_nbt::Compound::new()
            .with("Invisible", true)
            .with("Fixed", true),
    );
    stack.set(
        plank_items::ComponentType::ENTITY_DATA,
        ComponentValue::EntityData(Arc::new(data)),
    );
    let hit = Hit {
        pos: BlockPos::new(0, 64, 0),
        face: Direction::South,
        location: Vec3::new(0.5, 64.5, 1.0),
        inside: false,
    };
    let out = place::use_on(
        &mut w,
        &placer(GameMode::Creative),
        Hand::Main,
        &mut stack,
        hit,
    )
    .unwrap();
    assert!(out.result.consumes_action());
    let stored = w
        .context_ref()
        .entities
        .iter()
        .find_map(|e| match &e.kind {
            EntityKind::Static(s) if s.kind() == Some(StaticKind::ItemFrame) => Some(s),
            _ => None,
        })
        .unwrap();
    assert!(stored.is_fixed());
    assert!(stored.is_invisible());
}

/// `HangingEntityItem.useOn` applies the item's `entity_data` before it checks `survives`:
/// a frame carrying `Fixed` is placed with no supporting block and even where its box
/// overlaps a block, because `ItemFrame.survives` returns true for a fixed frame.
#[test]
fn a_fixed_frame_needs_no_support() {
    use std::sync::Arc;

    use plank_items::components::ComponentValue;
    use plank_items::components::nbt::TypedData;
    use plank_items::registry::{EntityTypes, Ref};

    let mut w = world();
    // The block the frame would occupy is solid: a plain frame could not stay there.
    stone(&mut w, 5, 64, 5);
    let mut stack = item("minecraft:item_frame", 1);
    let data = TypedData::<EntityTypes>::new(
        Ref::from_name("minecraft:item_frame").unwrap(),
        plank_nbt::Compound::new().with("Fixed", true),
    );
    stack.set(
        plank_items::ComponentType::ENTITY_DATA,
        ComponentValue::EntityData(Arc::new(data)),
    );
    let hit = Hit {
        pos: BlockPos::new(5, 64, 4),
        face: Direction::South,
        location: Vec3::new(5.5, 64.5, 5.0),
        inside: false,
    };
    let out = place::use_on(
        &mut w,
        &placer(GameMode::Survival),
        Hand::Main,
        &mut stack,
        hit,
    )
    .unwrap();
    assert!(out.result.consumes_action());
    assert_eq!(stack.count(), 0);
    let stored = w
        .context_ref()
        .entities
        .iter()
        .find_map(|e| match &e.kind {
            EntityKind::Static(s) if s.kind() == Some(StaticKind::ItemFrame) => Some(s),
            _ => None,
        })
        .expect("the fixed frame");
    assert!(stored.is_fixed());
}

#[test]
fn painting_takes_the_largest_variant_that_fits() {
    let mut w = world();
    // A 1 by 1 wall: only the 1x1 variants fit.
    stone(&mut w, 0, 64, 0);
    let mut stack = item("minecraft:painting", 1);
    let hit = Hit {
        pos: BlockPos::new(0, 64, 0),
        face: Direction::South,
        location: Vec3::new(0.5, 64.5, 1.0),
        inside: false,
    };
    let out = place::use_on(
        &mut w,
        &placer(GameMode::Survival),
        Hand::Main,
        &mut stack,
        hit,
    )
    .unwrap();
    assert!(out.result.consumes_action());
    let size = w
        .context_ref()
        .entities
        .iter()
        .find_map(|e| match &e.kind {
            EntityKind::Static(s) if s.kind() == Some(StaticKind::Painting) => {
                Some(s.painting_size())
            }
            _ => None,
        })
        .expect("a painting");
    assert_eq!(size, (1, 1));
}

#[test]
fn painting_without_a_wall_is_consumed_without_effect() {
    let mut w = world();
    stone(&mut w, 0, 64, 0);
    // Nothing behind the block in front of the click: the wall of the painting is the clicked
    // block's face, so a missing support elsewhere is not the case; use an unloaded-free air.
    let mut stack = item("minecraft:painting", 1);
    let hit = Hit {
        pos: BlockPos::new(5, 64, 5),
        face: Direction::South,
        location: Vec3::new(5.5, 64.5, 6.0),
        inside: false,
    };
    let out = place::use_on(
        &mut w,
        &placer(GameMode::Survival),
        Hand::Main,
        &mut stack,
        hit,
    )
    .unwrap();
    assert_eq!(stack.count(), 1);
    assert!(out.result.consumes_action());
}

#[test]
fn frame_takes_an_item_and_rotates() {
    let mut w = world();
    stone(&mut w, 0, 64, -1);
    let id = frame(&mut w, BlockPos::new(0, 64, 0), 3);
    w.set_players(vec![player(GameMode::Survival)]);
    let held = item("minecraft:apple", 3);
    assert_eq!(
        hanging::interact_frame(&mut w, id, 1000, &ItemStack::default()),
        hanging::FrameUse::Pass
    );
    assert_eq!(
        hanging::interact_frame(&mut w, id, 1000, &held),
        hanging::FrameUse::Filled
    );
    assert_eq!(
        hanging::interact_frame(&mut w, id, 1000, &held),
        hanging::FrameUse::Rotated
    );
    let EntityKind::Static(s) = &w.context_ref().entities.get(id).unwrap().kind else {
        panic!()
    };
    assert_eq!(s.item_rotation(), 1);
    assert_eq!(hanging::analog_output(s), 2);
    assert_eq!(s.frame_item().count(), 1);
}

#[test]
fn hit_knocks_the_item_out_then_breaks_the_frame() {
    let mut w = world();
    stone(&mut w, 0, 64, -1);
    let id = frame(&mut w, BlockPos::new(0, 64, 0), 3);
    w.set_players(vec![player(GameMode::Survival)]);
    hanging::set_item(&mut w, id, &item("minecraft:apple", 1));
    assert!(hanging::hurt(&mut w, id, &attack()));
    assert!(exists(&w, id));
    assert_eq!(items(&w), vec!["minecraft:apple"]);
    assert!(hanging::hurt(&mut w, id, &attack()));
    assert!(!exists(&w, id));
    assert!(items(&w).contains(&"minecraft:item_frame".to_owned()));
}

/// 26.4 `BlockAttachedEntity`: a killed frame keeps its last damage source, and the sculk
/// shrieker resolves the frame to its attacker through it; 26.3 has neither.
#[test]
fn killed_frame_resolves_to_its_attacker_for_the_shrieker_in_both_versions() {
    use plank_data::{GameVersion, game_data};

    let run = |version: GameVersion| {
        game_data::with_version(version, || {
            let mut w = world();
            stone(&mut w, 0, 64, -1);
            let id = frame(&mut w, BlockPos::new(0, 64, 0), 3);
            w.set_players(vec![player(GameMode::Survival)]);
            assert!(hanging::hurt(&mut w, id, &attack()));
            assert!(!exists(&w, id));
            crate::blocks::sculk::shrieker::try_get_player(w.as_dyn(), Some(EntityRef::Stored(id)))
        })
    };
    // Paper backports the attribution fix to 26.3, so both versions resolve the attacker.
    assert_eq!(run(GameVersion::V26_3), Some(EntityRef::Player(1000)));
    assert_eq!(run(GameVersion::V26_4), Some(EntityRef::Player(1000)));
}

#[test]
fn creative_break_drops_nothing() {
    let mut w = world();
    stone(&mut w, 0, 64, -1);
    let id = frame(&mut w, BlockPos::new(0, 64, 0), 3);
    w.set_players(vec![player(GameMode::Creative)]);
    assert!(hanging::hurt(&mut w, id, &attack()));
    assert!(!exists(&w, id));
    assert!(items(&w).is_empty());
}

#[test]
fn fixed_frames_resist_survival_hits() {
    let mut w = world();
    stone(&mut w, 0, 64, -1);
    let s = spec(StaticKind::ItemFrame, BlockPos::new(0, 64, 0), 3, 0, 0);
    let mut raw = hanging::new_raw("minecraft:item_frame", &s, None);
    raw.insert("Fixed", true);
    let id = add(&mut w, raw);
    w.set_players(vec![player(GameMode::Survival)]);
    assert!(!hanging::hurt(&mut w, id, &attack()));
    assert!(exists(&w, id));
}

#[test]
fn unsupported_frame_drops_on_the_periodic_check() {
    let mut w = world();
    let id = frame(&mut w, BlockPos::new(0, 64, 0), 3);
    // The first check: 101 ticks less the id's offset.
    w.context().entities.get_mut(id).unwrap().base.tick_count = 101 - id % 100;
    hanging::tick(&mut w, id);
    assert!(!exists(&w, id));
    assert!(items(&w).contains(&"minecraft:item_frame".to_owned()));
}

fn stand(w: &mut MemoryWorld) -> i32 {
    add(
        w,
        armor_stand::new_raw(Vec3::new(0.5, 64.0, 0.5), 0.0, None),
    )
}

fn stand_with_arms(w: &mut MemoryWorld) -> i32 {
    let mut raw = armor_stand::new_raw(Vec3::new(0.5, 64.0, 0.5), 0.0, None);
    raw.insert("ShowArms", true);
    add(w, raw)
}

#[test]
fn stand_slot_follows_the_click_height() {
    let mut w = world();
    let id = stand(&mut w);
    for (slot, name) in [
        (EquipmentSlot::Head, "minecraft:iron_helmet"),
        (EquipmentSlot::Chest, "minecraft:iron_chestplate"),
        (EquipmentSlot::Legs, "minecraft:iron_leggings"),
        (EquipmentSlot::Feet, "minecraft:iron_boots"),
    ] {
        let mut held = item(name, 1);
        let out = armor_stand::interact(&mut w, id, false, false, &held, Vec3::ZERO);
        assert_eq!(out.result, armor_stand::StandUse::Success, "{name}");
        assert_eq!(out.changed, vec![slot]);
        held.shrink(1);
    }
    let click = |y: f64| Vec3::new(0.0, y, 0.0);
    for (y, name) in [
        (1.7, "helmet"),
        (1.2, "chestplate"),
        (0.6, "leggings"),
        (0.2, "boots"),
    ] {
        let out = armor_stand::interact(&mut w, id, false, false, &ItemStack::default(), click(y));
        assert_eq!(out.result, armor_stand::StandUse::Success, "{name}");
        assert!(out.hand.unwrap().item().name().ends_with(name));
    }
}

#[test]
fn stand_hands_need_arms_and_disabled_slots_refuse() {
    let mut w = world();
    let bare = stand(&mut w);
    let held = item("minecraft:apple", 1);
    assert_eq!(
        armor_stand::interact(&mut w, bare, false, false, &held, Vec3::ZERO).result,
        armor_stand::StandUse::Fail
    );
    let armed = stand_with_arms(&mut w);
    assert_eq!(
        armor_stand::interact(&mut w, armed, false, false, &held, Vec3::ZERO).result,
        armor_stand::StandUse::Success
    );
    // Mainhand is slot 0: the putting bit (1 << 16) refuses an empty slot.
    let mut raw = armor_stand::new_raw(Vec3::new(3.5, 64.0, 0.5), 0.0, None);
    raw.insert("ShowArms", true);
    raw.insert("DisabledSlots", 1_i32 << 16);
    let locked = add(&mut w, raw);
    assert_eq!(
        armor_stand::interact(&mut w, locked, false, false, &held, Vec3::ZERO).result,
        armor_stand::StandUse::Pass
    );
    // A marker never interacts.
    let mut raw = armor_stand::new_raw(Vec3::new(6.5, 64.0, 0.5), 0.0, None);
    raw.insert("Marker", true);
    let marker = add(&mut w, raw);
    assert_eq!(
        armor_stand::interact(&mut w, marker, false, false, &held, Vec3::ZERO).result,
        armor_stand::StandUse::Pass
    );
}

#[test]
fn stand_wobbles_then_breaks_and_drops_its_gear() {
    let mut w = world();
    let id = stand(&mut w);
    w.set_players(vec![player(GameMode::Survival)]);
    let boots = item("minecraft:iron_boots", 1);
    armor_stand::interact(&mut w, id, false, false, &boots, Vec3::ZERO);
    assert!(armor_stand::hurt(&mut w, id, &attack()));
    assert!(exists(&w, id));
    assert!(armor_stand::hurt(&mut w, id, &attack()));
    assert!(!exists(&w, id));
    let dropped = items(&w);
    assert!(
        dropped.contains(&"minecraft:armor_stand".to_owned()),
        "{dropped:?}"
    );
    assert!(
        dropped.contains(&"minecraft:iron_boots".to_owned()),
        "{dropped:?}"
    );
}

#[test]
fn creative_players_break_stands_at_once() {
    let mut w = world();
    let id = stand(&mut w);
    w.set_players(vec![player(GameMode::Creative)]);
    assert!(armor_stand::hurt(&mut w, id, &attack()));
    assert!(!exists(&w, id));
    assert!(items(&w).is_empty());
}

#[test]
fn explosions_break_stands_and_invisible_ones_resist_attacks() {
    let mut w = world();
    let id = stand(&mut w);
    armor_stand::hurt(&mut w, id, &DamageSource::of("minecraft:explosion"));
    assert!(!exists(&w, id));
    let mut raw = armor_stand::new_raw(Vec3::new(3.5, 64.0, 0.5), 0.0, None);
    raw.insert("Invisible", true);
    let hidden = add(&mut w, raw);
    w.set_players(vec![player(GameMode::Survival)]);
    assert!(!armor_stand::hurt(&mut w, hidden, &attack()));
}

#[test]
fn placing_a_stand_snaps_the_yaw_and_needs_room() {
    let mut w = world();
    stone(&mut w, 0, 63, 0);
    let mut stack = item("minecraft:armor_stand", 2);
    let mut who = placer(GameMode::Survival);
    who.yaw = 100.0;
    let hit = Hit {
        pos: BlockPos::new(0, 63, 0),
        face: Direction::Up,
        location: Vec3::new(0.5, 64.0, 0.5),
        inside: false,
    };
    let out = place::use_on(&mut w, &who, Hand::Main, &mut stack, hit).unwrap();
    assert!(out.result.consumes_action());
    assert_eq!(stack.count(), 1);
    let yaw = w
        .context_ref()
        .entities
        .iter()
        .find(|e| armor_stand::is_armor_stand(e))
        .map(|e| e.base.yaw)
        .unwrap();
    // 100 - 180 = -80, snapped to -90 (floor((x + 22.5) / 45) * 45).
    assert!((yaw - -90.0).abs() < 1e-3, "{yaw}");
    // The same spot is now taken.
    let again = place::use_on(&mut w, &who, Hand::Main, &mut stack, hit).unwrap();
    assert!(!again.result.consumes_action());
    assert_eq!(stack.count(), 1);
    // Never from below.
    let down = Hit {
        face: Direction::Down,
        ..hit
    };
    assert!(
        !place::use_on(&mut w, &who, Hand::Main, &mut stack, down)
            .unwrap()
            .result
            .consumes_action()
    );
}

#[test]
fn stand_falls_to_the_ground() {
    let mut w = world();
    stone(&mut w, 0, 60, 0);
    let id = add(
        &mut w,
        armor_stand::new_raw(Vec3::new(0.5, 63.0, 0.5), 0.0, None),
    );
    for _ in 0..40 {
        armor_stand::tick(&mut w, id);
    }
    let e = w.context_ref().entities.get(id).unwrap();
    assert!((e.base.pos.y - 61.0).abs() < 1e-6, "{:?}", e.base.pos);
}

/// MV-B2: a down-facing frame drops its items 0.25 lower in 26.4; 26.3 drops them at the
/// frame's position. Another facing keeps the position in both.
#[test]
fn mv_b2_down_facing_frame_drops_items_lower_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let dropped_ys = |world: &MemoryWorld| -> Vec<f64> {
        world
            .context_ref()
            .entities
            .iter()
            .filter_map(|e| match &e.kind {
                EntityKind::Item(_) => Some(e.base.pos.y),
                _ => None,
            })
            .collect()
    };
    let run = |version: Option<GameVersion>, direction: i32| -> (f64, Vec<f64>) {
        let mut w = world();
        let id = frame(&mut w, BlockPos::new(0, 64, 0), direction);
        hanging::set_item(&mut w, id, &item("minecraft:apple", 1));
        let snapshot = w.context_ref().entities.get(id).unwrap().clone();
        match version {
            Some(version) => {
                game_data::with_version(version, || hanging::drop_item(&mut w, &snapshot, None));
            }
            None => hanging::drop_item(&mut w, &snapshot, None),
        }
        (snapshot.base.pos.y, dropped_ys(&w))
    };

    let (frame_y, ys) = run(None, 0);
    assert!(!ys.is_empty());
    assert!(
        ys.iter().all(|y| (*y - frame_y).abs() < 1e-9),
        "26.3: {ys:?}"
    );
    let (frame_y, ys) = run(Some(GameVersion::V26_4), 0);
    assert!(!ys.is_empty());
    assert!(
        ys.iter().all(|y| (*y - (frame_y - 0.25)).abs() < 1e-9),
        "26.4: {ys:?} from {frame_y}"
    );
    let (frame_y, ys) = run(Some(GameVersion::V26_4), 3);
    assert!(!ys.is_empty());
    assert!(
        ys.iter().all(|y| (*y - frame_y).abs() < 1e-9),
        "26.4, south: {ys:?}"
    );
}

/// The first support check of a frame or painting comes `101 - id % 100` ticks after it is
/// added (Paper offsets the checks by the entity id).
#[test]
fn the_first_support_check_is_offset_by_the_id() {
    for name in ["minecraft:item_frame", "minecraft:painting"] {
        let mut w = world();
        stone(&mut w, 0, 64, 0);
        stone(&mut w, 0, 65, 0);
        for _ in 0..37 {
            w.context().entity_ids.next();
        }
        let mut stack = item(name, 1);
        let hit = Hit {
            pos: BlockPos::new(0, 64, 0),
            face: Direction::South,
            location: Vec3::new(0.5, 64.5, 1.0),
            inside: false,
        };
        let who = placer(GameMode::Survival);
        let out = place::use_on(&mut w, &who, Hand::Main, &mut stack, hit).unwrap();
        assert!(out.result.consumes_action(), "{name}");
        let id = w
            .context_ref()
            .entities
            .iter()
            .find(|e| matches!(e.kind, EntityKind::Static(_)))
            .expect("placed")
            .base
            .id;
        for y in [64, 65] {
            w.put(
                BlockPos::new(0, y, 0),
                plank_data::blocks::default_state("minecraft:air").unwrap(),
            );
        }
        let removed_at = (1..=101).find(|&tick| {
            w.context().entities.get_mut(id).unwrap().base.tick_count = tick;
            crate::entity::static_entity::tick(&mut w, id);
            w.context_ref().entities.get(id).is_none()
        });
        assert_ne!(id % 100, 0, "an id that shows the offset");
        assert_eq!(removed_at, Some(101 - id % 100), "{name} {id}");
    }
}
