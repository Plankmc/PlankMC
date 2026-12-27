//! A player's clicks on a boat with a lead or shears in hand, and shears on a fence knot.

use plank_game::entity::EntityKind;
use plank_game::entity::EntityRef;
use plank_game::entity::leash::{Holder, LeashData};
use plank_game::entity::mob::leash;
use plank_types::{BlockPos, GameMode, Vec3};

use super::{FLOOR, Scene, in_both_versions, stack};

const AT: Vec3 = Vec3::new(0.5, -59.0, 2.5);
const FENCE: BlockPos = BlockPos::new(2, FLOOR + 1, 2);

fn boat(scene: &mut Scene, name: &str) -> i32 {
    let id = scene.state.summon_entity(name, AT, None).expect("summoned");
    scene.ticks(1);
    id
}

fn click(scene: &mut Scene, id: i32, sneaking: bool) {
    scene
        .state
        .handle_interact(1, id, 0, Vec3::default(), sneaking);
}

fn holder(scene: &Scene, id: i32) -> Option<Holder> {
    let entity = scene.state.block_changes.context.entities.get(id)?;
    let EntityKind::Vehicle(vehicle) = &entity.kind else {
        return None;
    };
    vehicle.leash.as_ref().and_then(LeashData::holder)
}

fn riding(scene: &Scene, id: i32) -> bool {
    scene
        .state
        .block_changes
        .context
        .entities
        .get(id)
        .is_some_and(|entity| !entity.base.passenger_ids.is_empty())
}

fn uuid(scene: &Scene) -> u128 {
    scene.state.players[&1].uuid().as_u128()
}

fn held(scene: &Scene) -> (String, i32) {
    let stack = scene.state.players[&1].main_hand_stack();
    (stack.item().name().to_owned(), stack.count())
}

/// Ties the boat `id` to the player, as a click with a lead does.
fn tie(scene: &mut Scene, id: i32) {
    let player = EntityRef::Player(scene.state.players[&1].entity_id());
    let uuid = uuid(scene);
    leash::interact(
        &mut scene.state.level_blocks(),
        id,
        player,
        uuid,
        false,
        true,
        &stack("minecraft:lead", 1),
    );
}

#[test]
fn a_lead_on_a_boat_ties_it_instead_of_boarding() {
    in_both_versions(|version| {
        for (name, sneaking) in [
            ("minecraft:oak_boat", false),
            ("minecraft:bamboo_raft", false),
            ("minecraft:oak_chest_boat", false),
            ("minecraft:oak_chest_boat", true),
        ] {
            let mut scene = Scene::new("minecraft:lead", 2, GameMode::Survival);
            let id = boat(&mut scene, name);
            click(&mut scene, id, sneaking);
            let at = format!("{version} {name} {sneaking}");
            assert_eq!(
                holder(&scene, id),
                Some(Holder::Entity(uuid(&scene))),
                "{at}"
            );
            assert!(!riding(&scene, id), "{at}");
            assert!(
                scene.state.players[&1]
                    .inventory()
                    .menus
                    .open_menu()
                    .is_none(),
                "{at}"
            );
            assert_eq!(held(&scene), ("minecraft:lead".to_owned(), 1), "{at}");
        }
    });
}

#[test]
fn shears_cut_the_lead_of_a_boat_and_of_a_knot() {
    in_both_versions(|version| {
        let mut scene = Scene::new("minecraft:shears", 1, GameMode::Survival);
        let id = boat(&mut scene, "minecraft:oak_boat");
        tie(&mut scene, id);
        assert!(holder(&scene, id).is_some(), "{version}: tied");
        click(&mut scene, id, false);
        assert_eq!(holder(&scene, id), None, "{version}");
        assert!(!riding(&scene, id), "{version}");
        assert_eq!(scene.entities("minecraft:item").len(), 1, "{version}");

        scene.set(FENCE, "minecraft:oak_fence");
        tie(&mut scene, id);
        let uuid = uuid(&scene);
        assert!(
            leash::bind_player_mobs(&mut scene.state.level_blocks(), uuid, FENCE),
            "{version}: on the fence"
        );
        let knot = leash::find_knot(&scene.state.level_blocks(), FENCE).expect("a knot");
        click(&mut scene, knot, false);
        assert_eq!(holder(&scene, id), None, "{version}: cut at the knot");
        assert!(
            leash::find_knot(&scene.state.level_blocks(), FENCE).is_none(),
            "{version}"
        );
    });
}
