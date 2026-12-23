//! `ItemStack.useOn` passes for a player who may not build and whose stack names no block it
//! may be used on: no spawn egg and no end crystal either.

use plank_types::{BlockPos, GameMode};

use super::{FLOOR, Scene, in_both_versions};

const TARGET: BlockPos = BlockPos::new(0, FLOOR, 2);

#[test]
fn adventure_mode_uses_no_spawn_egg_and_no_end_crystal() {
    in_both_versions(|version| {
        for (item, entity) in [
            ("minecraft:cow_spawn_egg", "minecraft:cow"),
            ("minecraft:end_crystal", "minecraft:end_crystal"),
        ] {
            let mut scene = Scene::new(item, 1, GameMode::Adventure);
            scene.set(TARGET, "minecraft:obsidian");
            scene.use_item_on(TARGET, 1, [0.5, 1.0, 0.5]);
            assert!(scene.entities(entity).is_empty(), "{version} {item}");
            assert_eq!(scene.count(), 1, "{version} {item}");
        }
    });
}
