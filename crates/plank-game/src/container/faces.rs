//! Container faces (M9b design D25; package BE): each container kind's exposed slots per face
//! (`WorldlyContainer.getSlotsForFace`) and its `canPlaceItem` / `canPlaceItemThroughFace` /
//! `canTakeItemThroughFace` rules, for hoppers, droppers and crafters ([`super::insert`]).
//!
//! | Container | Up | Down | Sides | Rules |
//! |---|---|---|---|---|
//! | furnace, smoker, blast furnace | 0 (input) | 2, 1 | 1 (fuel) | 2 takes nothing; 1 takes cooking fuel, or a bucket unless one is there; through Down, 1 gives up only `#furnace_fuel_bottom_takeable` (buckets, water buckets) |
//! | brewing stand | 3 (reagent) | 0, 1, 2, 3 | 0, 1, 2, 4 | 4 takes brewing fuel; 3 takes a brewing reagent and gives up only glass bottles; 0–2 take a potion input into an empty slot |
//! | composter below level 7 | 0 | — | — | a `compostable` item, through Up |
//! | composter at level 7 | — | — | — | nothing |
//! | composter at level 8 | — | 0 | — | bone meal out through Down |
//! | shulker box | every slot | every slot | every slot | no shulker box inside |
//!
//! Every other container exposes all of its slots on every face with no rule (chests, barrels,
//! dispensers, droppers, hoppers; the crafter's own rule is in [`super::insert`]); chiseled
//! bookshelves and decorated pots are such containers too (their slot rules live in their
//! own modules). Lecterns and shelves count as no container (a known difference).
//!
//! The composter's containers are made per access by the block (`ComposterBlock.getContainer`);
//! their `changed` flag (one item per container) is the caller's.

use plank_items::{ComponentType, ItemSlot, ItemStack};

use super::ContainerKind;
use crate::blocks::reactor::{Reactor, reactor};
use crate::world::Direction;

/// The furnace's slots per face.
const FURNACE_UP: [usize; 1] = [0];
const FURNACE_DOWN: [usize; 2] = [2, 1];
const FURNACE_SIDES: [usize; 1] = [1];
/// The brewing stand's slots per face.
const BREWING_UP: [usize; 1] = [3];
const BREWING_DOWN: [usize; 4] = [0, 1, 2, 3];
const BREWING_SIDES: [usize; 4] = [0, 1, 2, 4];
/// The composter's one slot, or none.
const ONE: [usize; 1] = [0];
const NONE: [usize; 0] = [];

/// The containers with face rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Worldly {
    Furnace,
    BrewingStand,
    /// A composter at its `level`.
    Composter(i32),
    ShulkerBox,
}

fn worldly(state: u16) -> Option<Worldly> {
    match ContainerKind::of_state(state) {
        Some(ContainerKind::Furnace | ContainerKind::Smoker | ContainerKind::BlastFurnace) => {
            Some(Worldly::Furnace)
        }
        Some(ContainerKind::BrewingStand) => Some(Worldly::BrewingStand),
        Some(ContainerKind::ShulkerBox) => Some(Worldly::ShulkerBox),
        Some(_) => None,
        None => (reactor(state) == Reactor::Composter).then(|| {
            Worldly::Composter(crate::blocks::families::state::get_int(state, "level").unwrap_or(0))
        }),
    }
}

/// `WorldlyContainer.getSlotsForFace`: the slots `face` exposes for the block of `state`, in
/// the order an insertion or extraction tries them; `None` for a container without faces
/// (every slot in order).
pub fn slots_for_face(state: u16, face: Direction) -> Option<&'static [usize]> {
    Some(match worldly(state)? {
        Worldly::Furnace => match face {
            Direction::Up => &FURNACE_UP,
            Direction::Down => &FURNACE_DOWN,
            _ => &FURNACE_SIDES,
        },
        Worldly::BrewingStand => match face {
            Direction::Up => &BREWING_UP,
            Direction::Down => &BREWING_DOWN,
            _ => &BREWING_SIDES,
        },
        Worldly::Composter(8) if face == Direction::Down => &ONE,
        Worldly::Composter(level) if level < 7 && face == Direction::Up => &ONE,
        Worldly::Composter(_) => &NONE,
        Worldly::ShulkerBox => return None,
    })
}

/// `canPlaceItemThroughFace` (with `canPlaceItem`) for `slot` of the block of `state`, whose
/// slots currently hold `current` (a furnace's fuel slot and a brewing stand's bottles depend
/// on what is there).
pub fn can_place_through_face(
    state: u16,
    slot: usize,
    stack: &ItemStack,
    face: Direction,
    current: &[ItemSlot],
) -> bool {
    let at = |index: usize| current.get(index).unwrap_or(&ItemSlot::Empty);
    match worldly(state) {
        Some(Worldly::Furnace) => match slot {
            0 => true,
            1 => {
                stack.has(ComponentType::COOKING_FUEL)
                    || (is(stack, "minecraft:bucket")
                        && !at(1).stack().is_some_and(|s| is(s, "minecraft:bucket")))
            }
            _ => false,
        },
        Some(Worldly::BrewingStand) => match slot {
            4 => stack.has(ComponentType::BREWING_FUEL),
            3 => in_property_set("minecraft:brewing_reagent", stack),
            _ => is_potion_input(stack) && at(slot).is_empty(),
        },
        Some(Worldly::Composter(level)) => {
            level < 7 && face == Direction::Up && stack.has(ComponentType::COMPOSTABLE)
        }
        Some(Worldly::ShulkerBox) => !super::insert::is_shulker_box_item(stack),
        None => true,
    }
}

/// `canTakeItemThroughFace` for `slot` of the block of `state` holding `stack`.
pub fn can_take_through_face(state: u16, slot: usize, stack: &ItemStack, face: Direction) -> bool {
    match worldly(state) {
        Some(Worldly::Furnace) => {
            face != Direction::Down
                || slot != 1
                || in_item_tag("minecraft:furnace_fuel_bottom_takeable", stack)
        }
        Some(Worldly::BrewingStand) => slot != 3 || is(stack, "minecraft:glass_bottle"),
        Some(Worldly::Composter(level)) => {
            level == 8 && face == Direction::Down && is(stack, "minecraft:bone_meal")
        }
        Some(Worldly::ShulkerBox) | None => true,
    }
}

/// Whether `stack` is the item `name`.
fn is(stack: &ItemStack, name: &str) -> bool {
    !stack.is_empty() && stack.item().name() == name
}

/// Whether `stack`'s item is in the item tag `tag`.
fn in_item_tag(tag: &str, stack: &ItemStack) -> bool {
    !stack.is_empty()
        && plank_data::tags::registry_tag("minecraft:item", tag)
            .is_some_and(|tag| tag.contains(u32::from(stack.item().raw())))
}

/// Whether `stack`'s item is in the recipe property set `key` (`RecipePropertySet.test`).
fn in_property_set(key: &str, stack: &ItemStack) -> bool {
    !stack.is_empty()
        && crate::recipe::manager()
            .property_sets()
            .iter()
            .find(|set| set.key == key)
            .is_some_and(|set| set.items.contains(&stack.item()))
}

/// `PotionIngredient.isPotionInput`: a brewing recipe's input or `#brewing_potion_inputs`.
pub fn is_potion_input(stack: &ItemStack) -> bool {
    in_property_set("minecraft:brewing_input", stack)
        || in_item_tag("minecraft:brewing_potion_inputs", stack)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::insert::testing::{stack, sw};

    fn slots(contents: &[(usize, ItemStack)], size: usize) -> Vec<ItemSlot> {
        let mut slots = vec![ItemSlot::Empty; size];
        for (index, stack) in contents {
            slots[*index] = ItemSlot::from_stack(stack.clone());
        }
        slots
    }

    /// D25's face table and slot rules for furnaces, brewing stands and the composter.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one table row per container")]
    fn faces_furnace_brewing_composter() {
        use Direction::{Down, East, North, Up};
        plank_mojang::testing::install_registries().expect("official server jar");
        for name in ["furnace", "smoker", "blast_furnace"] {
            let furnace = sw(name, &[]);
            assert_eq!(slots_for_face(furnace, Up), Some(&[0][..]), "{name}");
            assert_eq!(slots_for_face(furnace, Down), Some(&[2, 1][..]));
            assert_eq!(slots_for_face(furnace, North), Some(&[1][..]));
            let empty = slots(&[], 3);
            // Input: anything; result: nothing; fuel: cooking fuel or one bucket.
            assert!(can_place_through_face(
                furnace,
                0,
                &stack("cobblestone", 1),
                Up,
                &empty
            ));
            assert!(!can_place_through_face(
                furnace,
                2,
                &stack("coal", 1),
                Down,
                &empty
            ));
            assert!(can_place_through_face(
                furnace,
                1,
                &stack("coal", 1),
                East,
                &empty
            ));
            assert!(can_place_through_face(
                furnace,
                1,
                &stack("lava_bucket", 1),
                East,
                &empty
            ));
            assert!(!can_place_through_face(
                furnace,
                1,
                &stack("cobblestone", 1),
                East,
                &empty
            ));
            assert!(can_place_through_face(
                furnace,
                1,
                &stack("bucket", 1),
                East,
                &empty
            ));
            let bucket = slots(&[(1, stack("bucket", 1))], 3);
            assert!(!can_place_through_face(
                furnace,
                1,
                &stack("bucket", 1),
                East,
                &bucket
            ));
            // Out of the bottom: the result, and from the fuel slot only buckets.
            assert!(can_take_through_face(
                furnace,
                2,
                &stack("iron_ingot", 1),
                Down
            ));
            assert!(can_take_through_face(furnace, 1, &stack("bucket", 1), Down));
            assert!(can_take_through_face(
                furnace,
                1,
                &stack("water_bucket", 1),
                Down
            ));
            assert!(!can_take_through_face(furnace, 1, &stack("coal", 1), Down));
            assert!(!can_take_through_face(
                furnace,
                1,
                &stack("lava_bucket", 1),
                Down
            ));
            assert!(can_take_through_face(furnace, 1, &stack("coal", 1), East));
        }

        let stand = sw("brewing_stand", &[]);
        assert_eq!(slots_for_face(stand, Up), Some(&[3][..]));
        assert_eq!(slots_for_face(stand, Down), Some(&[0, 1, 2, 3][..]));
        assert_eq!(slots_for_face(stand, East), Some(&[0, 1, 2, 4][..]));
        let empty = slots(&[], 5);
        assert!(can_place_through_face(
            stand,
            4,
            &stack("blaze_powder", 1),
            East,
            &empty
        ));
        assert!(!can_place_through_face(
            stand,
            4,
            &stack("coal", 1),
            East,
            &empty
        ));
        assert!(can_place_through_face(
            stand,
            3,
            &stack("nether_wart", 1),
            Up,
            &empty
        ));
        assert!(!can_place_through_face(
            stand,
            3,
            &stack("cobblestone", 1),
            Up,
            &empty
        ));
        assert!(can_place_through_face(
            stand,
            0,
            &stack("potion", 1),
            East,
            &empty
        ));
        assert!(can_place_through_face(
            stand,
            1,
            &stack("glass_bottle", 1),
            East,
            &empty
        ));
        assert!(!can_place_through_face(
            stand,
            2,
            &stack("dirt", 1),
            East,
            &empty
        ));
        let filled = slots(&[(0, stack("potion", 1))], 5);
        assert!(!can_place_through_face(
            stand,
            0,
            &stack("potion", 1),
            East,
            &filled
        ));
        assert!(can_place_through_face(
            stand,
            1,
            &stack("potion", 1),
            East,
            &filled
        ));
        assert!(can_take_through_face(stand, 0, &stack("potion", 1), Down));
        assert!(!can_take_through_face(
            stand,
            3,
            &stack("nether_wart", 1),
            Down
        ));
        assert!(can_take_through_face(
            stand,
            3,
            &stack("glass_bottle", 1),
            Down
        ));

        let composter = |level: &str| sw("composter", &[("level", level)]);
        for level in ["0", "6"] {
            assert_eq!(slots_for_face(composter(level), Up), Some(&[0][..]));
            assert_eq!(slots_for_face(composter(level), Down), Some(&[][..]));
            assert!(can_place_through_face(
                composter(level),
                0,
                &stack("wheat_seeds", 1),
                Up,
                &[]
            ));
            assert!(!can_place_through_face(
                composter(level),
                0,
                &stack("cobblestone", 1),
                Up,
                &[]
            ));
            assert!(!can_place_through_face(
                composter(level),
                0,
                &stack("wheat_seeds", 1),
                North,
                &[]
            ));
        }
        assert_eq!(slots_for_face(composter("7"), Up), Some(&[][..]));
        assert_eq!(slots_for_face(composter("7"), Down), Some(&[][..]));
        assert!(!can_place_through_face(
            composter("7"),
            0,
            &stack("wheat_seeds", 1),
            Up,
            &[]
        ));
        assert_eq!(slots_for_face(composter("8"), Down), Some(&[0][..]));
        assert_eq!(slots_for_face(composter("8"), Up), Some(&[][..]));
        assert!(can_take_through_face(
            composter("8"),
            0,
            &stack("bone_meal", 1),
            Down
        ));
        assert!(!can_take_through_face(
            composter("8"),
            0,
            &stack("bone_meal", 1),
            Up
        ));
        assert!(!can_take_through_face(
            composter("6"),
            0,
            &stack("bone_meal", 1),
            Down
        ));

        // Plain containers and shulker boxes expose every slot.
        assert_eq!(slots_for_face(sw("chest", &[]), Up), None);
        assert_eq!(slots_for_face(sw("hopper", &[]), Down), None);
        assert_eq!(slots_for_face(sw("shulker_box", &[]), Down), None);
        assert!(!can_place_through_face(
            sw("shulker_box", &[]),
            0,
            &stack("red_shulker_box", 1),
            Up,
            &[]
        ));
        assert!(can_place_through_face(
            sw("chest", &[]),
            0,
            &stack("red_shulker_box", 1),
            Up,
            &[]
        ));
    }
}
