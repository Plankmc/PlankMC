//! Recipe manager, matching, placement and unlock tests (RC §7 unit cases).

use plank_items::components::scalar::DyeColor;
use plank_items::ops::JsonOps;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use sha2::{Digest, Sha256};

use super::book::{RecipeBook, TypeSettings};
use super::ingredient::Ingredient;
use super::input::CraftingInput;
use super::place::{Grid, PostPlace, place_cells, place_recipe};
use super::stacked::StackedContents;
use super::unlock::unlocks;
use super::{RecipeDisplay, SlotDisplay, manager, matching};
use crate::inventory::player::PlayerInventory;

fn id(name: &str) -> ItemId {
    ItemId::from_name(&format!("minecraft:{name}")).expect(name)
}

fn item(name: &str, count: i32) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(id(name), count)
}

fn recipe(name: &str) -> u16 {
    manager()
        .by_id(&format!("minecraft:{name}"))
        .unwrap_or_else(|| panic!("{name}"))
}

/// A `width × width` grid from cell names (`""` for empty), padded with empty cells.
fn grid(width: usize, cells: &[&str]) -> Vec<ItemStack> {
    let mut out: Vec<ItemStack> = cells
        .iter()
        .map(|c| {
            if c.is_empty() {
                ItemStack::EMPTY
            } else {
                item(c, 1)
            }
        })
        .collect();
    out.resize(width * width, ItemStack::EMPTY);
    out
}

/// The recipe found for a grid of stacks and its result.
fn craft_stacks(width: usize, cells: &[ItemStack]) -> Option<(String, ItemStack)> {
    let input = CraftingInput::of_grid(width, width, cells);
    let found = manager().find_crafting(&input, None)?;
    let r = manager().get(found)?;
    Some((r.id.clone(), matching::assemble(r, &input)))
}

fn craft(width: usize, cells: &[&str]) -> Option<(String, ItemStack)> {
    plank_mojang::testing::install_registries().expect("official server jar");
    craft_stacks(width, &grid(width, cells))
}

/// Map extending: a 3x3 of paper around a filled map with saved data, below scale 4; the
/// result carries `map_post_processing` `scale`.
#[test]
fn map_extending_extends_a_map_below_max_scale() {
    let mut cells = grid(
        3,
        &[
            "paper",
            "paper",
            "paper",
            "paper",
            "filled_map",
            "paper",
            "paper",
            "paper",
            "paper",
        ],
    );
    cells[4].set(ComponentType::MAP_ID, ComponentValue::Int(7));
    let mut input = CraftingInput::of_grid(3, 3, &cells);
    // The map data is unknown, or at the largest scale: no match.
    input.map_scale = None;
    assert!(manager().find_crafting(&input, None).is_none());
    input.map_scale = Some(4);
    assert!(manager().find_crafting(&input, None).is_none());
    input.map_scale = Some(0);
    let found = manager().find_crafting(&input, None).unwrap();
    let recipe = manager().get(found).unwrap();
    assert_eq!(recipe.id, "minecraft:map_extending");
    let out = matching::assemble(recipe, &input);
    assert_eq!(out.item().name(), "minecraft:filled_map");
    assert_eq!(
        out.get(ComponentType::MAP_POST_PROCESSING),
        Some(&ComponentValue::Enum(1))
    );
}

/// Map extending's pattern is paper around the map (`###`, `#x#`, `###`): the filled map must
/// be the centre slot. A map in the corner with paper in the other eight slots (centre
/// included) offers no result, even with valid map data below the largest scale.
#[test]
fn map_extending_requires_the_map_in_the_center() {
    let mut cells = grid(
        3,
        &[
            "filled_map",
            "paper",
            "paper",
            "paper",
            "paper",
            "paper",
            "paper",
            "paper",
            "paper",
        ],
    );
    cells[0].set(ComponentType::MAP_ID, ComponentValue::Int(7));
    let mut input = CraftingInput::of_grid(3, 3, &cells);
    input.map_scale = Some(0);
    assert!(manager().find_crafting(&input, None).is_none());
}

#[test]
fn registry_order_is_java_identifier_order() {
    let ids: Vec<&str> = manager().recipes().iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids.len(), 2042);
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
    // `/` sorts before `_`: the brewing folder precedes `brewing_stand`.
    let brewing = ids
        .iter()
        .rposition(|i| i.starts_with("minecraft:brewing/"));
    let stand = ids.iter().position(|i| *i == "minecraft:brewing_stand");
    assert!(brewing.unwrap() < stand.unwrap());
    assert_eq!(manager().learnable().len(), 1739);
    let special = manager()
        .recipes()
        .iter()
        .filter(|r| r.is_special())
        .count();
    assert_eq!(special, 24 + 279);
}

/// The managers decode from the installed jar recipes: both releases' counts,
/// registry order and spot values. (The committed document this compared against
/// left the repository with the switch to reading the jar; the counts and spots
/// here are the jar's own figures, never a copy of that document.)
#[test]
fn jar_recipes_build_both_managers_in_registry_order() {
    for version in plank_data::game_version::ALL {
        let manager = super::manager_of(version);
        let (recipes, learnable, stonecutter) = match version {
            plank_data::GameVersion::V26_3 => (2042, 1739, 351),
            plank_data::GameVersion::V26_4 => (2107, 1791, 382),
        };
        assert_eq!(manager.recipes().len(), recipes, "{version}");
        assert_eq!(manager.learnable().len(), learnable, "{version}");
        assert_eq!(manager.stonecutter().len(), stonecutter, "{version}");
        let ids: Vec<&str> = manager.recipes().iter().map(|r| r.id.as_str()).collect();
        assert!(ids.windows(2).all(|w| w[0] < w[1]), "{version} order");
        let brewing = ids
            .iter()
            .rposition(|i| i.starts_with("minecraft:brewing/"))
            .unwrap();
        let stand = ids
            .iter()
            .position(|i| *i == "minecraft:brewing_stand")
            .unwrap();
        assert!(brewing < stand, "{version}");
        // Spot values: the stick recipe makes four sticks, and the 26.4-only
        // calcite pillar and ice-ball brewing recipes exist only in 26.4.
        let stick = manager
            .get(manager.by_id("minecraft:stick").unwrap())
            .unwrap();
        let super::RecipeKind::Shaped(shaped) = &stick.kind else {
            panic!("the stick recipe is shaped")
        };
        assert_eq!(shaped.result.item.name(), "minecraft:stick");
        assert_eq!(shaped.result.count, 4);
        let calcite = manager.by_id("minecraft:calcite_pillar").is_some();
        let ice_ball = manager
            .by_id("minecraft:brewing/potion_awkward_ice_ball")
            .is_some();
        assert_eq!(
            calcite,
            version == plank_data::GameVersion::V26_4,
            "{version}"
        );
        assert_eq!(
            ice_ball,
            version == plank_data::GameVersion::V26_4,
            "{version}"
        );
    }
}

/// Concurrent first use decodes each manager once: every thread released
/// together at the barrier gets the very same manager for both releases, and
/// none loses the hand-over race to a "read before it was installed" panic.
/// Under nextest this test runs in its own process, so the managers really are
/// undecoded when the threads start; nothing here may decode one before the
/// barrier (installing the texts is fine, and is what lets the threads meet in
/// the decode itself).
#[test]
fn concurrent_first_use_decodes_one_manager_per_version() {
    plank_mojang::testing::install_recipes().expect("official server jar");
    let barrier = std::sync::Barrier::new(8);
    let results: Vec<[&'static super::RecipeManager; 2]> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    [
                        super::manager_of(plank_data::GameVersion::V26_3),
                        super::manager_of(plank_data::GameVersion::V26_4),
                    ]
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("a decoding thread panicked"))
            .collect()
    });
    for version in 0..2 {
        for result in &results[1..] {
            assert!(
                std::ptr::eq(results[0][version], result[version]),
                "version index {version}: threads got different managers"
            );
        }
    }
    assert!(!std::ptr::eq(results[0][0], results[0][1]));
}

/// The start-up validation proves every installed recipe decodes without
/// building (or keeping) a manager: after it, no manager stands yet, and the
/// first use builds it from the same compact block.
#[test]
fn start_validation_decodes_without_building_a_manager() {
    plank_mojang::testing::install_recipes().expect("official server jar");
    for version in plank_data::game_version::ALL {
        super::validate_recipes(version).unwrap();
        assert!(
            super::manager_slot(version).get().is_none(),
            "{version}: validation must not build the manager"
        );
        let manager = super::manager_of(version);
        assert!(manager.by_id("minecraft:stick").is_some(), "{version}");
        assert!(
            super::manager_slot(version).get().is_some(),
            "{version}: first use builds the manager"
        );
    }
}

/// A recipe that does not decode fails the validation with an error naming it.
/// (Own process under nextest, so no manager stands for the version yet.)
#[test]
fn start_validation_names_the_recipe_that_does_not_decode() {
    let bad = vec![(
        "minecraft:bad_recipe".to_owned(),
        "{\"type\":\"minecraft:crafting_shaped\",\"key\":{\"#\":\"minecraft:stick\"},\
         \"pattern\":[\"#\"]}"
            .to_owned(),
    )];
    assert!(plank_data::recipes::install_recipes(
        plank_data::GameVersion::V26_3,
        bad
    ));
    let error = super::validate_recipes(plank_data::GameVersion::V26_3).unwrap_err();
    assert!(error.contains("minecraft:bad_recipe"), "{error}");
}

/// The start-up validation waits for a first decode that is running for another server
/// of the same process. In the middle of that decode the block is already taken and no
/// manager stands yet; a validation that looked then would find neither. Here the decode
/// is held at exactly that point, and the validation must come out with the manager the
/// decode published, without asking for the recipes again. (Own process under nextest.)
#[test]
fn start_validation_waits_for_a_running_first_decode() {
    plank_mojang::testing::install_recipes().expect("official server jar");
    let version = plank_data::GameVersion::V26_3;
    let decoding = super::build_lock(version).lock().unwrap();
    let block = plank_data::recipes::take_recipes(version).expect("installed");
    std::thread::scope(|scope| {
        let (entering, entered) = std::sync::mpsc::channel();
        let validation = scope.spawn(move || {
            entering.send(()).unwrap();
            super::validate_recipes(version)
        });
        entered.recv().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let built = plank_data::game_data::with_version(version, || {
            super::RecipeManager::from_entries(plank_data::packed::unpack_entries(&block))
        })
        .unwrap();
        assert!(super::manager_slot(version).set(built).is_ok());
        drop(decoding);
        validation.join().unwrap().unwrap();
    });
    assert!(
        !plank_data::recipes::recipes_installed(version),
        "the validation looked for the recipes while they were being decoded"
    );
}

/// Every recipe's id and content, in manager order, through one digest per release. The
/// expected digests were computed from the recipe tables that were committed before the
/// recipes were read from the server jar, not from what the loader gives.
#[test]
fn recipes_keep_the_ids_content_and_order_of_the_former_tables() {
    for (version, count, expected) in [
        (
            plank_data::GameVersion::V26_3,
            2042,
            "84dd0af20aa55ecef3930f579590da800789de6db2cd31b22c1056451aa621c1",
        ),
        (
            plank_data::GameVersion::V26_4,
            2107,
            "6053348ff89bac8b8cec9eb441bffd9f8334aa45a6fd4acdbe8bc9ac37181949",
        ),
    ] {
        let release = plank_mojang::game_version(version.release_name()).expect("a listed release");
        let texts: std::collections::HashMap<String, String> =
            plank_mojang::testing::assets_for(release)
                .expect("official server jar")
                .registry_data()
                .expect("registry data")
                .recipes
                .into_iter()
                .collect();
        let recipes = super::manager_of(version).recipes();
        assert_eq!(recipes.len(), count, "{version}");
        assert_eq!(texts.len(), count, "{version}");
        let mut hash = Sha256::new();
        for recipe in recipes {
            hash.update(format!("{}\n{}\n", recipe.id, texts[&recipe.id]));
        }
        assert_eq!(format!("{:x}", hash.finalize()), expected, "{version}");
    }
}

#[test]
fn display_count_1746_and_113_groups() {
    let m = manager();
    assert_eq!(m.displays().len(), 1746);
    assert_eq!(m.group_count(), 113);
    assert!(
        m.displays()
            .iter()
            .enumerate()
            .all(|(i, d)| d.id as usize == i)
    );
    // Paper's ids (spike S7): crafting table 339, stick 1421.
    assert_eq!(m.displays_of(recipe("crafting_table"))[0].id, 339);
    assert_eq!(m.displays_of(recipe("stick"))[0].id, 1421);
    assert!(m.displays_of(recipe("repair_item")).is_empty());
    assert_eq!(m.property_sets().len(), 9);
    assert_eq!(m.stonecutter().len(), 351);
}

#[test]
fn map_cloning_has_8_displays() {
    let displays = manager().displays_of(recipe("map_cloning"));
    assert_eq!(displays.len(), 8);
    for (i, d) in displays.iter().enumerate() {
        let RecipeDisplay::Shapeless {
            ingredients,
            result,
            ..
        } = &d.display
        else {
            panic!("shapeless display");
        };
        assert_eq!(ingredients.len(), i + 2);
        // The result keeps the input's item: a composite over `#clonable_maps`, counting the
        // input and the maps.
        let SlotDisplay::Composite(results) = result else {
            panic!("composite result");
        };
        let SlotDisplay::ItemStack(template) = &results[0] else {
            panic!("stack");
        };
        assert_eq!(template.count, i32::try_from(i + 2).unwrap());
    }
    // Transmute placement: the input and the maximum material count.
    assert_eq!(displays[0].requirements.as_ref().unwrap().len(), 9);
}

#[test]
fn shaped_matches_anywhere_and_mirrored() {
    // Sticks from two planks in any column of the 3x3 grid and in the 2x2 grid.
    let (found, result) = craft(3, &["", "", "oak_planks", "", "", "birch_planks"]).unwrap();
    assert_eq!(found, "minecraft:stick");
    assert_eq!(result, item("stick", 4));
    let (found, _) = craft(2, &["", "oak_planks", "", "oak_planks"]).unwrap();
    assert_eq!(found, "minecraft:stick");
    // A bow and its mirror image.
    let bow = [
        "", "stick", "string", "stick", "", "string", "", "stick", "string",
    ];
    let mirrored = [
        "string", "stick", "", "string", "", "stick", "string", "stick", "",
    ];
    assert_eq!(craft(3, &bow).unwrap().0, "minecraft:bow");
    assert_eq!(craft(3, &mirrored).unwrap().0, "minecraft:bow");
    // Stairs in both orientations (not symmetric).
    let p = "oak_planks";
    let stairs = [p, "", "", p, p, "", p, p, p];
    let flipped = ["", "", p, "", p, p, p, p, p];
    assert_eq!(craft(3, &stairs).unwrap().0, "minecraft:oak_stairs");
    assert_eq!(craft(3, &flipped).unwrap().0, "minecraft:oak_stairs");
    // The 2x2 crafting table fits the player grid.
    let table = craft(2, &[p, "spruce_planks", "birch_planks", p]).unwrap();
    assert_eq!(table.0, "minecraft:crafting_table");
    // An extra item or a broken shape matches nothing.
    assert!(craft(3, &[p, "", "", p, "", "", "", "", "dirt"]).is_none());
    assert!(craft(3, &[p, "", "", "", p]).is_none());
}

#[test]
fn shapeless_needs_a_bipartite_assignment() {
    // One ingredient accepts A or B, the other only A; the stacks are B and A. A greedy pick
    // giving A to the first ingredient fails; the assignment succeeds.
    let a = id("coal");
    let b = id("charcoal");
    let either = Ingredient::Items(vec![a, b]);
    let only_a = Ingredient::of(a);
    let mut stacked = StackedContents::new();
    stacked.account(a, 1);
    stacked.account(b, 1);
    let picked = stacked.try_pick(&[&either, &only_a], 1).unwrap();
    assert_eq!(picked, [b, a]);
    assert!(stacked.try_pick(&[&only_a, &only_a], 1).is_none());
    assert_eq!(stacked.try_pick_all(&[&either], 64).0, 1);
    // A shapeless recipe in any position: planks from a log.
    let (found, result) = craft(3, &["", "", "", "", "", "", "", "", "oak_log"]).unwrap();
    assert_eq!(found, "minecraft:oak_planks");
    assert_eq!(result, item("oak_planks", 4));
}

#[test]
fn of_grid_trims_to_the_filled_box() {
    // A 4 by 3 grid with stacks at (1, 1) and (3, 2): the box is 3 by 2 at offset (1, 1),
    // its cells row by row including the empty ones inside the box.
    let mut cells = vec![ItemStack::EMPTY; 12];
    assert!(CraftingInput::of_grid(4, 3, &cells).is_empty());
    cells[1 + 4] = item("oak_planks", 1);
    cells[3 + 8] = item("birch_planks", 2);
    let input = CraftingInput::of_grid(4, 3, &cells);
    assert_eq!(
        (input.left, input.top, input.width, input.height),
        (1, 1, 3, 2)
    );
    assert_eq!(input.ingredient_count, 2);
    assert_eq!(
        input.items,
        vec![
            cells[5].clone(),
            ItemStack::EMPTY,
            ItemStack::EMPTY,
            ItemStack::EMPTY,
            ItemStack::EMPTY,
            cells[11].clone(),
        ]
    );
    assert_eq!(input.get(2, 1), Some(&cells[11]));
    assert_eq!(input.get(3, 0), None);
}

#[test]
fn try_pick_all_returns_the_largest_amount_and_its_pick() {
    let a = id("coal");
    let b = id("charcoal");
    let either = Ingredient::Items(vec![a, b]);
    let only_a = Ingredient::of(a);
    // The bipartite pick for one unit: the first ingredient takes the other item.
    let mut scarce = StackedContents::new();
    scarce.account(a, 1);
    scarce.account(b, 1);
    assert_eq!(
        scarce.try_pick_all(&[&either, &only_a], 64),
        (1, vec![b, a])
    );
    // With more stock the largest amount both ingredients can take is two, picked from `a`.
    let mut plenty = StackedContents::new();
    plenty.account(a, 4);
    plenty.account(b, 2);
    assert_eq!(
        plenty.try_pick_all(&[&either, &either], 64),
        (2, vec![a, a])
    );
    // The caller's cap bounds the search even when more could be taken.
    assert_eq!(plenty.try_pick_all(&[&either, &either], 1), (1, vec![a, a]));
    // Nothing to take: amount zero and no pick.
    assert_eq!(
        StackedContents::new().try_pick_all(&[&only_a], 64),
        (0, Vec::new())
    );
}

#[test]
fn transmute_keeps_components_and_refuses_no_change() {
    plank_mojang::testing::install_registries().expect("official server jar");
    // Dyeing a shulker box keeps its components.
    let mut box_stack = item("shulker_box", 1);
    box_stack.set(ComponentType::REPAIR_COST, ComponentValue::Int(3));
    let mut cells = grid(3, &["red_dye"]);
    cells[4] = box_stack;
    let (found, out) = craft_stacks(3, &cells).unwrap();
    assert_eq!(found, "minecraft:red_shulker_box");
    assert_eq!(out.item(), id("red_shulker_box"));
    assert_eq!(
        out.get(ComponentType::REPAIR_COST),
        Some(&ComponentValue::Int(3))
    );
    // A red box dyed red would not change: no recipe.
    assert!(craft(3, &["red_shulker_box", "red_dye"]).is_none());
    // Map cloning adds the material count: a filled map and three maps give four maps.
    let (found, out) = craft(3, &["filled_map", "map", "map", "map"]).unwrap();
    assert_eq!(found, "minecraft:map_cloning");
    assert_eq!(out, item("filled_map", 4));
}

#[test]
fn dye_and_imbue() {
    let (found, out) = craft(3, &["leather_helmet", "red_dye"]).unwrap();
    assert_eq!(found, "minecraft:leather_helmet_dyed");
    assert_eq!(
        out.get(ComponentType::DYED_COLOR),
        Some(&ComponentValue::Int(0xB0_2E26))
    );
    // Mixing with an existing colour averages and rescales the brightness.
    assert_eq!(
        matching::apply_dyes(Some(0xB0_2E26), &[DyeColor::Blue]),
        matching::apply_dyes(None, &[DyeColor::Red, DyeColor::Blue])
    );
    let mut cells = grid(3, &["arrow"; 9]);
    let mut potion = item("lingering_potion", 1);
    let contents = ComponentValue::decode(
        ComponentType::POTION_CONTENTS,
        &JsonOps,
        &serde_json::json!({"potion": "minecraft:swiftness"}),
    )
    .unwrap();
    potion.set(ComponentType::POTION_CONTENTS, contents.clone());
    cells[4] = potion;
    let (found, out) = craft_stacks(3, &cells).unwrap();
    assert_eq!(found, "minecraft:tipped_arrow");
    assert_eq!(out.count(), 8);
    assert_eq!(out.get(ComponentType::POTION_CONTENTS), Some(&contents));
}

#[test]
fn special_recipes_repair_and_rockets() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut a = item("iron_pickaxe", 1);
    a.set(ComponentType::DAMAGE, ComponentValue::Int(200));
    let mut b = item("iron_pickaxe", 1);
    b.set(ComponentType::DAMAGE, ComponentValue::Int(150));
    let mut cells = grid(3, &[]);
    cells[0] = a;
    cells[8] = b;
    let (found, out) = craft_stacks(3, &cells).unwrap();
    assert_eq!(found, "minecraft:repair_item");
    // 250 max: 50 + 100 + 12 remaining, so 88 damage.
    assert_eq!(out.damage(), 88);
    let (found, rocket) = craft(3, &["paper", "gunpowder", "gunpowder"]).unwrap();
    assert_eq!(found, "minecraft:firework_rocket");
    assert_eq!(rocket.count(), 3);
    let Some(ComponentValue::Fireworks(f)) = rocket.get(ComponentType::FIREWORKS) else {
        panic!("fireworks");
    };
    assert_eq!(f.flight_duration, 2);
    // Special recipes are never learnable.
    let mut book = RecipeBook::new(manager());
    assert!(book.add(manager(), &[recipe("repair_item")]).is_empty());
}

#[test]
fn book_cloning_copies_a_signed_book() {
    use std::sync::Arc;

    use plank_items::components::book::{Filterable, WrittenBookContent};
    use plank_items::components::text::Text;
    plank_mojang::testing::install_registries().expect("official server jar");

    let mut book = item("written_book", 1);
    book.set(
        ComponentType::WRITTEN_BOOK_CONTENT,
        ComponentValue::WrittenBook(Arc::new(WrittenBookContent {
            title: Filterable::pass_through("Title".to_owned()),
            author: "Author".to_owned(),
            generation: 0,
            pages: vec![Filterable::pass_through(Text::literal("page"))],
            resolved: true,
        })),
    );
    let mut cells = grid(3, &[]);
    cells[0] = book.clone();
    cells[1] = item("writable_book", 1);
    cells[2] = item("writable_book", 1);
    let (found, out) = craft_stacks(3, &cells).unwrap();
    assert_eq!(found, "minecraft:book_cloning");
    assert_eq!(out.count(), 2);
    let Some(ComponentValue::WrittenBook(content)) = out.get(ComponentType::WRITTEN_BOOK_CONTENT)
    else {
        panic!("no written content on the copy");
    };
    assert_eq!(content.generation, 1, "the copy is one generation on");
    assert_eq!(
        content.pages,
        vec![Filterable::pass_through(Text::literal("page"))]
    );
    // The original is a remainder of the cloning recipe.
    let input = CraftingInput::of_grid(3, 3, &cells);
    let r = manager()
        .get(manager().find_crafting(&input, None).unwrap())
        .unwrap();
    let remaining = matching::remaining(r, &input);
    assert_eq!(remaining[0], book);
}

#[test]
fn remainders_return_buckets() {
    let cake = [
        "milk_bucket",
        "milk_bucket",
        "milk_bucket",
        "sugar",
        "egg",
        "sugar",
        "wheat",
        "wheat",
        "wheat",
    ];
    let input = CraftingInput::of_grid(3, 3, &grid(3, &cake));
    let r = manager()
        .get(manager().find_crafting(&input, None).unwrap())
        .unwrap();
    assert_eq!(r.id, "minecraft:cake");
    let remaining = matching::remaining(r, &input);
    let bucket = item("bucket", 1);
    assert_eq!(&remaining[..3], &[bucket.clone(), bucket.clone(), bucket]);
    assert!(remaining[3..].iter().all(ItemStack::is_empty));
}

fn place_sticks(inv: &mut PlayerInventory, grid: &mut [ItemStack], shift: bool) -> PostPlace {
    let mut drops = Vec::new();
    place_recipe(
        manager(),
        recipe("stick"),
        &mut Grid {
            width: 3,
            height: 3,
            cells: grid,
            sets: None,
        },
        inv,
        shift,
        false,
        &mut drops,
    )
}

#[test]
fn place_recipe_amounts_and_centering() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let cells = |w: usize, h: usize, rw: usize, rh: usize, n: usize| {
        let mut out = Vec::new();
        place_cells(w, h, rw, rh, n, |entry, cell| out.push((entry, cell)));
        out
    };
    // 1x1 in the 3x3 grid: the centre; 1x2: the middle column; 2x2: top left.
    assert_eq!(cells(3, 3, 1, 1, 1), [(0, 4)]);
    assert_eq!(cells(3, 3, 1, 2, 2), [(0, 1), (1, 4)]);
    assert_eq!(cells(3, 3, 2, 2, 4), [(0, 0), (1, 1), (2, 3), (3, 4)]);
    assert_eq!(cells(3, 3, 2, 1, 2), [(0, 3), (1, 4)]);
    // Shapeless fills row by row.
    assert_eq!(cells(2, 2, 2, 2, 3), [(0, 0), (1, 1), (2, 2)]);

    let mut inv = PlayerInventory::new();
    inv.set_stack(5, item("oak_planks", 20));
    let mut g = vec![ItemStack::EMPTY; 9];
    // One craft: a plank in cells 1 and 4 (spike S7: grid slots 2 and 5).
    assert_eq!(place_sticks(&mut inv, &mut g, false), PostPlace::Nothing);
    assert_eq!((g[1].count(), g[4].count()), (1, 1));
    assert_eq!(inv.stack(5).unwrap().count(), 18);
    // Clicking again adds one per cell.
    place_sticks(&mut inv, &mut g, false);
    assert_eq!((g[1].count(), g[4].count()), (2, 2));
    assert_eq!(inv.stack(5).unwrap().count(), 16);
    // Shift: as many as possible (20 planks, 2 per craft).
    place_sticks(&mut inv, &mut g, true);
    assert_eq!((g[1].count(), g[4].count()), (10, 10));
    // Clamped to the max stack size of the item used.
    let mut inv = PlayerInventory::new();
    for i in 0..4 {
        inv.set_stack(i, item("oak_planks", 64));
    }
    let mut g = vec![ItemStack::EMPTY; 9];
    place_sticks(&mut inv, &mut g, true);
    assert_eq!((g[1].count(), g[4].count()), (64, 64));
    // Without ingredients: a ghost recipe.
    let mut inv = PlayerInventory::new();
    let mut g = vec![ItemStack::EMPTY; 9];
    assert_eq!(
        place_sticks(&mut inv, &mut g, false),
        PostPlace::PlaceGhostRecipe
    );
}

#[test]
fn place_cells_stops_at_the_entry_count_and_skips_row_tails() {
    let cells = |w: usize, h: usize, rw: usize, rh: usize, n: usize| {
        let mut out = Vec::new();
        place_cells(w, h, rw, rh, n, |entry, cell| out.push((entry, cell)));
        out
    };
    // Filling stops as soon as the entry count is consumed, mid-row.
    assert_eq!(cells(3, 3, 2, 2, 2), [(0, 0), (1, 1)]);
    assert_eq!(cells(2, 2, 1, 1, 1), [(0, 0)]);
    // A centred 1 by 1 recipe in a 3 by 2 grid lands in the middle column of each row;
    // the row tail past the recipe is skipped, not visited.
    assert_eq!(cells(3, 2, 1, 1, 2), [(0, 1), (1, 4)]);
    // Centred in both directions, one entry per visited row: the third entry is never
    // reached because the walk ends after the last row.
    assert_eq!(cells(3, 3, 1, 1, 3), [(0, 4), (1, 7)]);
    // A full-size recipe fills row by row without any skipping.
    assert_eq!(cells(3, 3, 3, 3, 4), [(0, 0), (1, 1), (2, 2), (3, 3)]);
}

#[test]
fn unlock_on_first_tick_and_inventory_change() {
    let table = unlocks();
    assert_eq!(table.on_tick(), [recipe("crafting_table")]);
    let from_log = table.on_inventory_changed(&item("oak_log", 1), 1);
    assert!(from_log.contains(&recipe("oak_planks")));
    assert!(!from_log.contains(&recipe("stick")));
    let from_planks = table.on_inventory_changed(&item("birch_planks", 1), 1);
    assert!(from_planks.contains(&recipe("stick")));
    // `slots.occupied.min = 10` unlocks the chest on any change once ten slots are used.
    let few = table.on_inventory_changed(&item("dirt", 1), 9);
    assert!(!few.contains(&recipe("chest")));
    let many = table.on_inventory_changed(&ItemStack::EMPTY, 10);
    assert!(many.contains(&recipe("chest")));
    let water = table.on_enter_block("minecraft:water");
    assert!(water.contains(&recipe("oak_boat")));
}

#[test]
fn recipe_book_round_trips_and_drops_unknown_ids() {
    let m = manager();
    let mut book = RecipeBook::new(m);
    assert_eq!(
        book.add(m, &[recipe("stick"), recipe("stick")]),
        [recipe("stick")]
    );
    book.add(m, &[recipe("crafting_table")]);
    book.remove_highlight(recipe("stick"));
    book.set_settings(
        0,
        TypeSettings {
            open: true,
            filtering: false,
        },
    );
    let saved = book.save(m);
    assert_eq!(saved.boolean("isGuiOpen"), Some(true));
    assert!(saved.get("isFilteringCraftable").is_none());
    let mut file = saved;
    if let Some(Tag::List(list)) = file.get_mut("recipes") {
        list.push(Tag::String("minecraft:nope".into()));
        list.push(Tag::String("bow".into()));
    }
    let (loaded, dropped) = RecipeBook::load(m, Some(&file));
    assert_eq!(dropped, ["minecraft:nope"]);
    assert!(loaded.contains(recipe("bow")) && loaded.contains(recipe("stick")));
    assert!(!loaded.is_highlighted(recipe("stick")));
    assert!(loaded.is_highlighted(recipe("crafting_table")));
    // A compound without the required lists is refused as a whole.
    let (empty, _) = RecipeBook::load(m, Some(&Compound::new().with("isGuiOpen", true)));
    assert_eq!(empty.known_count(), 0);
    assert_eq!(empty.settings()[0], TypeSettings::default());
}

#[test]
fn recipe_unlock_advancements_stay_done_after_a_take() {
    let m = manager();
    let mut book = RecipeBook::new(m);
    assert!(!book.unlock_done(recipe("stick")));
    book.add(m, &[recipe("stick")]);
    book.remove(&[recipe("stick")]);
    // Taken, but its advancement is done: the unlock criteria skip it.
    assert!(!book.contains(recipe("stick")) && book.unlock_done(recipe("stick")));
    // A loaded book counts its known recipes as done.
    let mut file = book.save(m);
    if let Some(Tag::List(list)) = file.get_mut("recipes") {
        list.push(Tag::String("minecraft:bow".into()));
    }
    let (loaded, _) = RecipeBook::load(m, Some(&file));
    assert!(loaded.unlock_done(recipe("bow")));
    assert!(!loaded.unlock_done(recipe("stick")));
}
