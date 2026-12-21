//! The bundle's use (`BundleItem.use`, `onUseTick`, `dropContent`).
//!
//! A bundle is used for 200 ticks. The first tick and then every second tick after the first
//! ten throw one entry of the bundle out of the hand: the first tick of the use, and while
//! `remaining < duration − 10` every even `remaining`. Each throw takes the selected entry
//! (the first when none is selected), plays the remove-one sound to the others, drops the
//! entry as a thrown item, plays the drop-contents sound at the player's block to everyone
//! and awards the bundle's used statistic. The hand's bundle is updated in place.

use std::sync::Arc;

use plank_items::components::container::MutableBundle;
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_types::Vec3;

use super::consume;
use crate::living::{LivingCtx, LivingEvent, LivingState};
use crate::loot::random::RandomSource;
use crate::world::events::SoundSource;

/// `BundleItem.getUseDuration`.
pub const USE_DURATION: i32 = 200;
/// `BundleItem.TICKS_AFTER_FIRST_THROW`: the use is quiet for this long after the first throw.
const TICKS_AFTER_FIRST_THROW: i32 = 10;
/// `BundleItem.TICKS_BETWEEN_THROWS`.
const TICKS_BETWEEN_THROWS: i32 = 2;

/// `item.bundle.remove_one`.
const REMOVE_ONE: &str = "minecraft:item.bundle.remove_one";
/// `item.bundle.drop_contents`.
const DROP_CONTENTS: &str = "minecraft:item.bundle.drop_contents";

/// `BundleItem.onUseTick`: `remaining` ticks before the use's countdown.
pub fn on_use_tick(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    // `if (livingEntity instanceof Player player)`: only players throw contents.
    if !ctx.is_player() {
        return;
    }
    let first_tick = remaining == USE_DURATION;
    if first_tick
        || (remaining < USE_DURATION - TICKS_AFTER_FIRST_THROW
            && remaining % TICKS_BETWEEN_THROWS == 0)
    {
        drop_content(state, ctx, stack);
    }
}

/// `BundleItem.dropContent`: one entry out of the bundle in the hand, if it holds any.
fn drop_content(state: &mut LivingState, ctx: &mut dyn LivingCtx, stack: &ItemStack) {
    let item = stack.item().name();
    let Some(ComponentValue::BundleContents(contents)) = stack.get(ComponentType::BUNDLE_CONTENTS)
    else {
        return;
    };
    if contents.is_empty() {
        return;
    }
    let mut contents = MutableBundle::from_contents(contents);
    let Some(removed) = contents.remove_one() else {
        return;
    };
    // `playRemoveOneSound`: at the entity, heard by everyone but the player, 0.8, and the
    // pitch `0.8 + nextFloat × 0.4` from the level random.
    let pitch = 0.8 + ctx.world().context().random.next_float() * 0.4;
    if let Some(sound) = consume::named_sound(REMOVE_ONE) {
        ctx.events().push(LivingEvent::Sound {
            sound,
            volume: 0.8,
            pitch,
            exclude_self: true,
        });
    }
    // `self.set(BUNDLE_CONTENTS, contents.toImmutable())`: the stack object in the hand.
    let mut stack = stack.clone();
    stack.set(
        ComponentType::BUNDLE_CONTENTS,
        ComponentValue::BundleContents(Arc::new(contents.to_contents())),
    );
    ctx.set_equipment(state.use_state.slot(), stack.clone());
    state.use_state.item = stack;
    // `player.drop(removed, true, Prediction.PREDICTED)`.
    ctx.events().push(LivingEvent::DropItem { stack: removed });
    // `playDropContentsSound`: at the centre of the player's block, heard by everyone,
    // 0.8, and the pitch `0.8 + nextFloat × 0.4` from the level random.
    let pitch = 0.8 + ctx.world().context().random.next_float() * 0.4;
    if let Some(sound) = consume::named_sound(DROP_CONTENTS) {
        let block = crate::living::tick::block_containing(ctx.position());
        ctx.events().push(LivingEvent::LevelSound {
            sound,
            source: SoundSource::Players,
            pos: Vec3::new(
                f64::from(block.x) + 0.5,
                f64::from(block.y) + 0.5,
                f64::from(block.z) + 0.5,
            ),
            volume: 0.8,
            pitch,
        });
    }
    // `player.awardStat(Stats.ITEM_USED.get(this))`: the item being used, a dyed bundle
    // included.
    let entity_id = ctx.entity_id();
    ctx.world()
        .context()
        .award
        .award(entity_id, crate::stat::StatKind::Used, item, 1);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test data")]
mod tests {
    use plank_items::components::equippable::EquipmentSlot;
    use plank_items::{ItemId, ItemStack};

    use super::*;
    use crate::living::{Abilities, LivingEvents};
    use crate::world::BlockWorld;
    use crate::world::memory::MemoryWorld;

    struct Ctx<'a> {
        world: &'a mut MemoryWorld,
        main: ItemStack,
        events: LivingEvents,
    }

    impl LivingCtx for Ctx<'_> {
        fn entity_id(&self) -> i32 {
            5
        }

        fn world(&mut self) -> &mut dyn crate::world::BlockWorld {
            self.world
        }

        fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
            if slot == EquipmentSlot::Mainhand {
                &self.main
            } else {
                crate::living::empty_stack()
            }
        }

        fn abilities(&self) -> Abilities {
            Abilities::default()
        }

        fn events(&mut self) -> &mut LivingEvents {
            &mut self.events
        }

        fn set_equipment(&mut self, slot: EquipmentSlot, stack: ItemStack) {
            if slot == EquipmentSlot::Mainhand {
                self.main = stack;
            }
        }

        fn position(&self) -> Vec3 {
            Vec3::new(0.5, 64.0, 0.5)
        }
    }

    fn item(name: &str, count: i32) -> ItemStack {
        ItemStack::of(
            ItemId::from_name(&format!("minecraft:{name}")).unwrap(),
            count,
        )
    }

    fn bundle_with(items: &[ItemStack]) -> ItemStack {
        bundle_of("bundle", items)
    }

    fn bundle_of(name: &str, items: &[ItemStack]) -> ItemStack {
        use plank_items::components::container::BundleContents;
        use plank_items::{ComponentType, ComponentValue, ItemStackTemplate};
        let templates: Vec<ItemStackTemplate> = items
            .iter()
            .filter_map(ItemStackTemplate::from_stack)
            .collect();
        let mut bundle = item(name, 1);
        bundle.set(
            ComponentType::BUNDLE_CONTENTS,
            ComponentValue::BundleContents(Arc::new(BundleContents::new(templates))),
        );
        bundle
    }

    fn bundle_items(stack: &ItemStack) -> Vec<ItemStack> {
        match stack.get(ComponentType::BUNDLE_CONTENTS) {
            Some(ComponentValue::BundleContents(contents)) => contents
                .items()
                .iter()
                .map(plank_items::ItemStackTemplate::create)
                .collect(),
            _ => Vec::new(),
        }
    }

    fn selection(stack: &ItemStack) -> i32 {
        match stack.get(ComponentType::BUNDLE_CONTENTS) {
            Some(ComponentValue::BundleContents(contents)) => contents.selected(),
            _ => -1,
        }
    }

    /// One use tick at `remaining`: the hand after it and its events.
    fn tick(main: ItemStack, remaining: i32) -> (ItemStack, Vec<LivingEvent>) {
        let mut world = MemoryWorld::new();
        let mut ctx = Ctx {
            world: &mut world,
            main,
            events: LivingEvents::new(),
        };
        let mut state = LivingState::new_player();
        state.use_state.start(
            crate::interaction::place_context::Hand::Main,
            ctx.main.clone(),
            USE_DURATION,
        );
        let stack = ctx.main.clone();
        on_use_tick(&mut state, &mut ctx, &stack, remaining);
        (ctx.main, ctx.events.take())
    }

    #[test]
    fn throws_on_the_first_tick_and_every_second_tick_after_ten() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let bundle = bundle_with(&[item("dirt", 1), item("stone", 1), item("oak_log", 1)]);
        // Nothing at 199, 190, 189 or 187; the first tick and the even ticks below 190 throw.
        for remaining in [199, 190, 189, 187] {
            let (_, events) = tick(bundle.clone(), remaining);
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, LivingEvent::DropItem { .. })),
                "no throw at {remaining}"
            );
        }
        let mut throwing = Vec::new();
        let mut hand = bundle;
        for remaining in (1..=USE_DURATION).rev() {
            let (next, events) = tick(hand, remaining);
            if events
                .iter()
                .any(|e| matches!(e, LivingEvent::DropItem { .. }))
            {
                throwing.push(remaining);
            }
            hand = next;
        }
        // The first tick, then every second tick from 188 down to 2: three entries, then
        // the bundle is empty.
        assert_eq!(throwing, [200, 188, 186]);
    }

    #[test]
    fn a_throw_takes_the_selected_entry_with_both_sounds() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let bundle = bundle_with(&[item("dirt", 4), item("stone", 2)]);
        let mut bundle = bundle.clone();
        // Select the second entry.
        let mut contents = MutableBundle::from_contents(
            match bundle.get(ComponentType::BUNDLE_CONTENTS).unwrap() {
                ComponentValue::BundleContents(contents) => contents,
                _ => unreachable!(),
            },
        );
        contents.toggle_selected(1);
        bundle.set(
            ComponentType::BUNDLE_CONTENTS,
            ComponentValue::BundleContents(Arc::new(contents.to_contents())),
        );
        let (hand, events) = tick(bundle, USE_DURATION);
        // The selected entry is thrown, the hand keeps the other one.
        assert_eq!(bundle_items(&hand), [item("dirt", 4)]);
        assert_eq!(selection(&hand), -1);
        let remove = consume::named_sound("minecraft:item.bundle.remove_one").unwrap();
        let drop = consume::named_sound("minecraft:item.bundle.drop_contents").unwrap();
        assert_eq!(events.len(), 3);
        match &events[0] {
            LivingEvent::Sound {
                sound,
                volume,
                pitch,
                exclude_self,
            } => {
                assert_eq!(*sound, remove);
                assert_eq!(*volume, 0.8);
                assert!((0.8..1.2).contains(pitch));
                assert!(exclude_self);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            events[1],
            LivingEvent::DropItem {
                stack: item("stone", 2)
            }
        );
        match &events[2] {
            LivingEvent::LevelSound {
                sound,
                source,
                pos,
                volume,
                pitch,
            } => {
                assert_eq!(*sound, drop);
                assert_eq!(*source, SoundSource::Players);
                // The centre of the player's block.
                assert_eq!(*pos, Vec3::new(0.5, 64.5, 0.5));
                assert_eq!(*volume, 0.8);
                assert!((0.8..1.2).contains(pitch));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_empty_bundle_throws_nothing() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let (_, events) = tick(bundle_with(&[]), USE_DURATION);
        assert!(events.is_empty());
    }

    /// `Stats.ITEM_USED` names the used bundle's own item, a dyed bundle included.
    #[test]
    fn a_dyed_bundle_awards_its_own_used_statistic() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut world = MemoryWorld::new();
        let awards = crate::award::RecordingAwards::default();
        world.context().award = Box::new(awards.clone());
        let mut ctx = Ctx {
            world: &mut world,
            main: bundle_of("red_bundle", &[item("dirt", 1)]),
            events: LivingEvents::new(),
        };
        let mut state = LivingState::new_player();
        state.use_state.start(
            crate::interaction::place_context::Hand::Main,
            ctx.main.clone(),
            USE_DURATION,
        );
        let stack = ctx.main.clone();
        on_use_tick(&mut state, &mut ctx, &stack, USE_DURATION);
        let log = awards.log.lock().unwrap().clone();
        assert_eq!(log, ["award:5:Used:minecraft:red_bundle:1"]);
    }
}
