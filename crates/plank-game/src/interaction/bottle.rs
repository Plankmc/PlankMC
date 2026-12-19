//! Glass bottles (v1 end fight): `BottleItem.use`.
//!
//! 1. An alive area effect cloud within two blocks of the player's box whose owner is an
//!    ender dragon is drained: its radius shrinks by 0.5, the dragon breath fill sound plays
//!    at the player (heard by everyone), the fluid-pickup game event posts at the player, and
//!    the bottle becomes a dragon's breath (`ItemUtils.createFilledResult`).
//! 2. Otherwise the ray in view stops at fluid sources: water becomes a water bottle, with the
//!    bottle fill sound at the player (they do not hear it) and the fluid-pickup event at the
//!    block.
//! 3. Otherwise the use passes.
//!
//! `turnBottleIntoItem` also awards the item-use statistic and fires the
//! `player_interacted_with_entity` trigger for a cloud.

use std::sync::Arc;

use plank_items::ItemId;
use plank_items::ItemStack;
use plank_items::components::potion::PotionContents;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::registry::Ref;

use super::clip::{self, ClipFluid};
use super::place_context::Placer;
use super::use_on::{
    GiveItem, InteractionResult, ItemUse, SwingSource, UseContext, UseOutcome, may_interact,
};
use crate::award::trigger;
use crate::entity::EntityKind;
use crate::fluids::state::fluid_state;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, events::WorldEvent};

/// `BottleItem.use`: `None` when the stack is not a glass bottle, so the other item uses run.
pub fn use_item_with(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    stack: &mut ItemStack,
    item_use: &mut ItemUse,
) -> Option<UseOutcome> {
    if stack.is_empty() || stack.item().name() != "minecraft:glass_bottle" {
        return None;
    }
    let placer = context.placer;
    if let Some(cloud) = breath_cloud(world, placer.entity_id) {
        if let Some(entity) = world.context().entities.get_mut(cloud)
            && let EntityKind::AreaEffectCloud(effects) = &mut entity.kind
        {
            let radius = effects.radius - 0.5;
            crate::entity::cloud::set_radius(&mut entity.base, effects, radius);
        }
        play_sound(
            world,
            "minecraft:item.bottle.fill_dragonbreath",
            placer,
            true,
        );
        world.post_game_event(
            GameEvent::FLUID_PICKUP,
            placer.feet,
            &GameEventContext::of(crate::entity::EntityRef::Player(placer.entity_id)),
        );
        let cloud_pos = world
            .context_ref()
            .entities
            .get(cloud)
            .map(|entity| entity.base.pos);
        world.context().award.trigger_facts(
            placer.entity_id,
            trigger::PLAYER_INTERACTED_WITH_ENTITY,
            crate::award::TriggerFacts {
                item: Some(stack.clone()),
                entity: Some(crate::award::EntityFact {
                    entity_type: "minecraft:area_effect_cloud".to_owned(),
                    position: cloud_pos,
                    ..crate::award::EntityFact::default()
                }),
                ..crate::award::TriggerFacts::default()
            },
        );
        award_item_use(world, placer, stack);
        filled_result(stack, placer, one("minecraft:dragon_breath"), item_use);
        return Some(UseOutcome::of(InteractionResult::Success(
            SwingSource::Client,
        )));
    }
    let (from, to) = clip::hand_ray(placer, item_use.range);
    if let Some(hit) = clip::clip(world.as_dyn(), from, to, ClipFluid::SourceOnly) {
        let border = world.world_border();
        if !may_interact(item_use.protection.as_ref(), &border, hit.pos) {
            return Some(UseOutcome::of(InteractionResult::Pass));
        }
        let fluid = fluid_state(world.state(hit.pos));
        if fluid.is_water() && fluid.is_source() {
            play_sound(world, "minecraft:item.bottle.fill", placer, false);
            world.post_game_event(
                GameEvent::FLUID_PICKUP,
                block_center(hit.pos),
                &GameEventContext::of(crate::entity::EntityRef::Player(placer.entity_id)),
            );
            award_item_use(world, placer, stack);
            filled_result(stack, placer, water_bottle(), item_use);
            return Some(UseOutcome::of(InteractionResult::Success(
                SwingSource::Client,
            )));
        }
    }
    Some(UseOutcome::of(InteractionResult::Pass))
}

/// A water bottle (`PotionContents.createItemStack(Items.POTION, Potions.WATER)`), shared with
/// the dispenser's glass bottle behaviour.
pub fn water_bottle() -> ItemStack {
    let mut bottle = ItemId::from_name("minecraft:potion")
        .map_or(ItemStack::EMPTY, |item| ItemStack::of(item, 1));
    bottle.set(
        ComponentType::POTION_CONTENTS,
        ComponentValue::PotionContents(Arc::new(PotionContents {
            potion: Ref::from_name("minecraft:water"),
            ..PotionContents::default()
        })),
    );
    bottle
}

/// Whether a stack is a plain water bottle (`PotionContents.is(Potions.WATER)`).
pub fn is_water_bottle(stack: &ItemStack) -> bool {
    matches!(
        stack.get(ComponentType::POTION_CONTENTS),
        Some(ComponentValue::PotionContents(contents))
            if contents.potion.is_some_and(|p| p.name() == "minecraft:water")
    )
}

/// `turnBottleIntoItem`'s statistic: `player.awardStat(Stats.ITEM_USED.get(this))`.
fn award_item_use(world: &mut dyn BlockWorld, placer: &Placer, stack: &ItemStack) {
    world.context().award.award(
        placer.entity_id,
        crate::stat::StatKind::Used,
        stack.item().name(),
        1,
    );
}

/// The first alive area effect cloud within two blocks of the player's box whose owner is an
/// ender dragon (`getEntitiesOfClass(AreaEffectCloud.class, box.inflate(2.0), ...)`).
fn breath_cloud(world: &dyn BlockWorld, player: i32) -> Option<i32> {
    let facts = world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)?;
    let mut area = facts.bounding_box;
    for extent in &mut area[..3] {
        *extent -= 2.0;
    }
    for extent in &mut area[3..] {
        *extent += 2.0;
    }
    let dragons: Vec<u128> = world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| {
            crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:ender_dragon")
        })
        .map(|entity| entity.base.uuid)
        .collect();
    world
        .context_ref()
        .entities
        .entities_in(&area, |entity| {
            entity.base.is_alive()
                && matches!(&entity.kind, EntityKind::AreaEffectCloud(cloud)
                    if cloud.owner.is_some_and(|owner| dragons.contains(&owner)))
        })
        .into_iter()
        .next()
}

/// `ItemUtils.createFilledResult` of a filled bottle: a creative player keeps the stack and
/// gets the result in the inventory unless an equal stack is there; otherwise one bottle is
/// used and the result takes its place, or goes to the inventory when bottles are left.
fn filled_result(
    stack: &mut ItemStack,
    placer: &Placer,
    filled: ItemStack,
    item_use: &mut ItemUse,
) {
    if placer.infinite_materials() {
        item_use.give = Some(GiveItem {
            stack: filled,
            unless_present: true,
        });
        return;
    }
    stack.shrink(1);
    if stack.is_empty() {
        *stack = filled;
    } else {
        item_use.give = Some(GiveItem {
            stack: filled,
            unless_present: false,
        });
    }
}

/// One item of `name`.
fn one(name: &str) -> ItemStack {
    ItemId::from_name(name).map_or(ItemStack::EMPTY, |item| ItemStack::of(item, 1))
}

/// `level.playSound(except, x, y, z, sound, NEUTRAL, 1.0, 1.0)` at the player's feet.
fn play_sound(world: &mut dyn BlockWorld, name: &str, placer: &Placer, everyone: bool) {
    let Some(sound) = crate::blocks::sign::sound_id(name) else {
        return;
    };
    world.context().events.push(WorldEvent::Sound {
        sound,
        source: crate::world::events::SoundSource::Neutral,
        pos: [placer.feet.x, placer.feet.y, placer.feet.z],
        volume: 1.0,
        pitch: 1.0,
        except: (!everyone).then_some(placer.entity_id),
    });
}

#[cfg(test)]
mod tests {
    use plank_types::{BlockPos, GameMode, Vec3};

    use super::*;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::{Hand, Placer};
    use crate::loot::random::LegacyRandom;
    use crate::world::memory::MemoryWorld;

    const ME: i32 = 7;

    const SUCCESS: InteractionResult = InteractionResult::Success(SwingSource::Client);

    fn item(name: &str, count: i32) -> ItemStack {
        ItemStack::of(ItemId::from_name(name).unwrap(), count)
    }

    fn named(stack: &ItemStack) -> (&'static str, i32) {
        if stack.is_empty() {
            return ("air", 0);
        }
        (stack.item().name(), stack.count())
    }

    /// A player standing at `(x, 0, z)` looking straight down.
    fn looking_down(x: f64, z: f64) -> Placer {
        Placer {
            entity_id: ME,
            uuid: 0xAB,
            mode: GameMode::Survival,
            yaw: 0.0,
            pitch: 90.0,
            eyes: Vec3::new(x, 1.62, z),
            feet: Vec3::new(x, 0.0, z),
            secondary_use: false,
            op_level: 0,
        }
    }

    /// The bottle use of `who` through the item-use chain.
    fn use_bottle(
        world: &mut MemoryWorld,
        who: &Placer,
        stack: &mut ItemStack,
        item_use: &mut ItemUse,
    ) -> UseOutcome {
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut hook = |_: &mut dyn BlockWorld,
                        _: &Placer,
                        _: BlockPos,
                        _: u16|
         -> Option<InteractionResult> { None };
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: who,
            signs: &mut signs,
            random: &mut random,
            containers: &mut hook,
            sequences: None,
            hotbar: None,
        };
        crate::interaction::use_on::use_item_with(world, &mut context, Hand::Main, stack, item_use)
    }

    /// The sound names in the outbox; the outbox is emptied.
    fn heard(world: &mut MemoryWorld) -> Vec<String> {
        let registry = plank_data::registry::static_registry("minecraft:sound_event").unwrap();
        world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                WorldEvent::Sound { sound, .. } => Some(registry.entry(sound).unwrap().to_owned()),
                _ => None,
            })
            .collect()
    }

    /// The radius of the stored cloud `id`.
    fn radius(world: &MemoryWorld, id: i32) -> f32 {
        match &world.context_ref().entities.get(id).unwrap().kind {
            crate::entity::EntityKind::AreaEffectCloud(cloud) => cloud.radius,
            _ => panic!("not a cloud"),
        }
    }

    /// A dragon-owned breath cloud beside the player is drained by half a block of radius per
    /// bottle, with the dragon breath sound; the bottle becomes a dragon's breath.
    #[test]
    fn a_bottle_drains_a_dragon_breath_cloud() {
        let mut world = MemoryWorld::new();
        let dragon = world.add_mob("minecraft:ender_dragon", Vec3::new(3.5, 0.0, 0.5));
        let owner = world.context_ref().entities.get(dragon).unwrap().base.uuid;
        let cloud = crate::entity::cloud::spawn_dragon_breath(
            &mut world,
            Vec3::new(1.5, 0.5, 0.5),
            Some(owner),
            3.0,
            600,
            0.0,
            crate::entity::cloud::BreathEffect {
                amplifier: 0,
                duration: 0,
            },
        )
        .unwrap();
        world.add_player(crate::world::PlayerFacts::standing(
            ME,
            Vec3::new(0.5, 0.0, 0.5),
        ));
        let who = looking_down(0.5, 0.5);
        let mut stack = item("glass_bottle", 1);
        let mut item_use = ItemUse::new(4.5);
        let outcome = use_bottle(&mut world, &who, &mut stack, &mut item_use);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(named(&stack), ("minecraft:dragon_breath", 1));
        assert_eq!(item_use.give, None);
        assert_eq!(radius(&world, cloud), 2.5);
        assert_eq!(
            heard(&mut world),
            ["minecraft:item.bottle.fill_dragonbreath"]
        );
    }

    /// Another owner's cloud is left alone; water in view fills the bottle instead.
    #[test]
    fn a_bottle_fills_from_water_and_ignores_another_cloud() {
        let mut world = MemoryWorld::new();
        let cloud = crate::entity::cloud::spawn_dragon_breath(
            &mut world,
            Vec3::new(1.5, 0.5, 0.5),
            Some(0xDEAD),
            3.0,
            600,
            0.0,
            crate::entity::cloud::BreathEffect {
                amplifier: 0,
                duration: 0,
            },
        )
        .unwrap();
        world.add_player(crate::world::PlayerFacts::standing(
            ME,
            Vec3::new(0.5, 0.0, 0.5),
        ));
        world.put(
            BlockPos::new(0, -1, 0),
            crate::blocks::families::state::default_of("minecraft:water").unwrap(),
        );
        let who = looking_down(0.5, 0.5);
        let mut stack = item("glass_bottle", 1);
        let mut item_use = ItemUse::new(4.5);
        let outcome = use_bottle(&mut world, &who, &mut stack, &mut item_use);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(named(&stack), ("minecraft:potion", 1));
        assert!(is_water_bottle(&stack));
        assert_eq!(
            radius(&world, cloud),
            3.0,
            "another owner's cloud is untouched"
        );
        assert_eq!(heard(&mut world), ["minecraft:item.bottle.fill"]);
    }

    /// A creative player keeps the bottle and is given the filled one; a survival player with
    /// a stack of two keeps one bottle and gets the filled one in the inventory.
    #[test]
    fn a_filled_bottle_follows_create_filled_result() {
        let mut world = MemoryWorld::new();
        let dragon = world.add_mob("minecraft:ender_dragon", Vec3::new(3.5, 0.0, 0.5));
        let owner = world.context_ref().entities.get(dragon).unwrap().base.uuid;
        for _ in 0..2 {
            crate::entity::cloud::spawn_dragon_breath(
                &mut world,
                Vec3::new(1.5, 0.5, 0.5),
                Some(owner),
                3.0,
                600,
                0.0,
                crate::entity::cloud::BreathEffect {
                    amplifier: 0,
                    duration: 0,
                },
            )
            .unwrap();
        }
        world.add_player(crate::world::PlayerFacts::standing(
            ME,
            Vec3::new(0.5, 0.0, 0.5),
        ));
        let mut who = looking_down(0.5, 0.5);
        who.mode = GameMode::Creative;
        let mut stack = item("glass_bottle", 1);
        let mut item_use = ItemUse::new(5.0);
        let outcome = use_bottle(&mut world, &who, &mut stack, &mut item_use);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(named(&stack), ("minecraft:glass_bottle", 1));
        let give = item_use.give.clone().expect("the filled bottle");
        assert_eq!(named(&give.stack), ("minecraft:dragon_breath", 1));
        assert!(give.unless_present);
        // Survival with two bottles: one is used, the filled one goes to the inventory.
        let mut who = looking_down(0.5, 0.5);
        who.mode = GameMode::Survival;
        let mut stack = item("glass_bottle", 2);
        let mut item_use = ItemUse::new(4.5);
        let outcome = use_bottle(&mut world, &who, &mut stack, &mut item_use);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(named(&stack), ("minecraft:glass_bottle", 1));
        let give = item_use.give.clone().expect("the filled bottle");
        assert_eq!(named(&give.stack), ("minecraft:dragon_breath", 1));
        assert!(!give.unless_present);
    }

    /// Nothing in view and no cloud: the use passes and the bottle stays.
    #[test]
    fn a_bottle_with_nothing_to_fill_passes() {
        let mut world = MemoryWorld::new();
        world.add_player(crate::world::PlayerFacts::standing(
            ME,
            Vec3::new(0.5, 0.0, 0.5),
        ));
        let who = looking_down(0.5, 0.5);
        let mut stack = item("glass_bottle", 1);
        let mut item_use = ItemUse::new(4.5);
        let outcome = use_bottle(&mut world, &who, &mut stack, &mut item_use);
        assert_eq!(outcome.result, InteractionResult::Pass);
        assert_eq!(named(&stack), ("minecraft:glass_bottle", 1));
    }
}
