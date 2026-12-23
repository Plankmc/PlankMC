//! Uses around the items: a rocket while gliding, the shift key against the crouch pose,
//! what a new boat collides with, an ender eye in the air, menu reach and waxing.

use plank_game::award::stat::SNEAK_TIME;
use plank_game::blocks::families::state;
use plank_game::entity::EntityRef;
use plank_game::entity::mob::leash;
use plank_game::stat::StatKey;
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_protocol::packets::play::{self, PlayerInput, ServerboundPlayerAbilities, input_flags};
use plank_types::{BlockPos, GameMode, Vec3};

use super::{FLOOR, Scene, block, in_both_versions};

const ABOVE: BlockPos = BlockPos::new(0, FLOOR + 1, 2);

fn shift(scene: &mut Scene) {
    scene.send(play::Serverbound::PlayerInput(PlayerInput {
        flags: input_flags::SHIFT,
    }));
}

fn mob(scene: &mut Scene, name: &str, pos: Vec3, tag: &[(&str, bool)]) -> i32 {
    let mut nbt = plank_nbt::Compound::new();
    nbt.insert("NoAI", true);
    for (key, value) in tag {
        nbt.insert(*key, *value);
    }
    scene
        .state
        .summon_entity(name, pos, Some(&nbt))
        .expect("summoned")
}

#[test]
fn a_rocket_while_gliding_cuts_the_leads() {
    in_both_versions(|version| {
        let mut scene = Scene::new("minecraft:firework_rocket", 2, GameMode::Survival);
        let cow = mob(&mut scene, "minecraft:cow", Vec3::new(0.5, -59.0, 2.5), &[]);
        let id = scene.state.players[&1].entity_id();
        assert!(leash::set_leashed_to(
            &mut scene.state.level_blocks(),
            cow,
            EntityRef::Player(id)
        ));
        scene
            .state
            .players
            .get_mut(&1)
            .unwrap()
            .living_mut()
            .fall_flying = true;
        scene.use_item(0.0, 0.0);
        assert_eq!(
            scene.entities("minecraft:firework_rocket").len(),
            1,
            "{version}"
        );
        // The lead drops at the mob.
        assert_eq!(scene.entities("minecraft:item").len(), 1, "{version}");
    });
}

/// A player forced to crouch under a low ceiling holds no shift key, and a flying player who
/// holds it does not crouch: the sneaking statistic follows the key.
#[test]
fn the_sneak_time_follows_the_shift_key() {
    in_both_versions(|version| {
        let sneak_time = |scene: &mut Scene| {
            scene.state.flush_awards();
            scene.state.players[&1]
                .stats()
                .get(&StatKey::custom(SNEAK_TIME))
        };
        let mut scene = Scene::new("minecraft:stone", 1, GameMode::Survival);
        let slab = state::with(block("minecraft:stone_slab"), "type", "top");
        scene.state.level_blocks().set_block_default(
            BlockPos::new(0, FLOOR + 2, 0),
            slab,
            UpdateFlags::ALL,
        );
        scene.ticks(10);
        assert_eq!(sneak_time(&mut scene), 0, "{version}: crouch pose");

        let mut scene = Scene::new("minecraft:stone", 1, GameMode::Creative);
        scene.send(play::Serverbound::PlayerAbilities(
            ServerboundPlayerAbilities { flags: 2 },
        ));
        shift(&mut scene);
        scene.ticks(10);
        assert!(sneak_time(&mut scene) > 0, "{version}: flying");
    });
}

/// `AbstractBoat.canVehicleCollide`: an armor stand, a bat and a ridden horse leave room.
#[test]
fn a_boat_only_collides_with_what_is_collidable_or_pushable() {
    in_both_versions(|version| {
        let at = Vec3::new(0.5, -59.0, 2.8);
        for (name, ridden, placed) in [
            ("minecraft:armor_stand", false, 1),
            ("minecraft:bat", false, 1),
            ("minecraft:horse", true, 1),
            ("minecraft:horse", false, 0),
        ] {
            let mut scene = Scene::new("minecraft:oak_boat", 1, GameMode::Survival);
            let target = mob(&mut scene, name, at, &[]);
            if ridden {
                let rider = mob(&mut scene, "minecraft:pig", Vec3::new(3.5, -59.0, 6.5), &[]);
                let store = &mut scene.state.block_changes.context.entities;
                store.get_mut(target).unwrap().base.passenger_ids = vec![rider];
                store.get_mut(rider).unwrap().base.vehicle = Some(target);
            }
            scene.use_item(0.0, 35.0);
            assert_eq!(
                scene.entities("minecraft:oak_boat").len(),
                placed,
                "{version} {name} ridden {ridden}"
            );
        }
    });
}

/// `EnderEyeItem.use` calls `startUsingItem` before it looks for the stronghold.
#[test]
fn an_ender_eye_used_in_the_air_is_in_use() {
    in_both_versions(|version| {
        let mut scene = Scene::new("minecraft:ender_eye", 2, GameMode::Survival);
        scene.use_item(0.0, -30.0);
        let using = &scene.state.players[&1].living().use_state;
        assert!(using.is_using(), "{version}");
        scene.ticks(5);
        let using = &scene.state.players[&1].living().use_state;
        assert!(using.is_using(), "{version}: until it is released");

        // A frame takes the click, not the air use.
        let mut scene = Scene::new("minecraft:ender_eye", 2, GameMode::Survival);
        scene.set(ABOVE, "minecraft:end_portal_frame");
        scene.use_item(0.0, 25.0);
        assert!(
            !scene.state.players[&1].living().use_state.is_using(),
            "{version}: frame"
        );
    });
}

/// `Container.stillValid` reaches as far as `block_interaction_range` says.
#[test]
fn a_menu_stays_open_within_the_longer_range() {
    in_both_versions(|version| {
        let chest = BlockPos::new(0, FLOOR + 1, 7);
        let mut scene = Scene::new("minecraft:air", 1, GameMode::Survival);
        scene.hold_stack(0, plank_items::ItemStack::EMPTY);
        scene
            .state
            .players
            .get_mut(&1)
            .unwrap()
            .living_mut()
            .attributes
            .set_base("minecraft:block_interaction_range", 8.0);
        // Seven blocks and a bit away, further than the default 4.5 plus 4 from the eyes.
        scene.set(chest, "minecraft:chest");
        scene.stand(1, Vec3::new(0.5, -59.0, -1.5));
        scene.ticks(2);
        scene.use_item_on(chest, 2, [0.5, 0.5, 0.0]);
        scene.ticks(3);
        assert!(
            scene.state.players[&1]
                .inventory()
                .menus
                .open_menu()
                .is_some(),
            "{version}"
        );
    });
}

/// `HoneycombItem.useOn` waxes a door and both halves of a double chest (sneaking, or the
/// block's own use takes the click).
#[test]
fn honeycomb_waxes_a_door_and_a_double_chest() {
    in_both_versions(|version| {
        let other = BlockPos::new(1, FLOOR + 1, 2);
        let upper = BlockPos::new(0, FLOOR + 2, 2);
        let with = |name: &str, properties: &[(&str, &str)]| {
            properties
                .iter()
                .fold(block(name), |s, (key, value)| state::with(s, key, value))
        };
        for (pieces, expected) in [
            (
                [
                    (ABOVE, with("minecraft:copper_door", &[("half", "lower")])),
                    (upper, with("minecraft:copper_door", &[("half", "upper")])),
                ],
                "minecraft:waxed_copper_door",
            ),
            (
                [
                    (
                        ABOVE,
                        with(
                            "minecraft:copper_chest",
                            &[("facing", "north"), ("type", "left")],
                        ),
                    ),
                    (
                        other,
                        with(
                            "minecraft:copper_chest",
                            &[("facing", "north"), ("type", "right")],
                        ),
                    ),
                ],
                "minecraft:waxed_copper_chest",
            ),
        ] {
            let mut scene = Scene::new("minecraft:honeycomb", 2, GameMode::Survival);
            for (pos, state) in pieces {
                scene
                    .state
                    .level_blocks()
                    .set_block_default(pos, state, UpdateFlags::KNOWN_SHAPE);
            }
            shift(&mut scene);
            scene.ticks(2);
            scene.use_item_on(ABOVE, 2, [0.5, 0.5, 0.0]);
            for (pos, _) in pieces {
                let found = scene.state.level_blocks().state(pos);
                let name = plank_data::blocks::block_of_state(found).map(|b| b.name);
                assert_eq!(name, Some(expected), "{version} {pos:?}");
            }
            assert_eq!(scene.count(), 1, "{version} {expected}");
        }
    });
}
