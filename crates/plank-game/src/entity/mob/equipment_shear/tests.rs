//! Generic equipment shearing: every mob family that wears a shearable item, the sound, the
//! `SHEAR` game event, the trigger, the refusal cases, and the 26.3/26.4 differences (slot
//! match, trader refusal, trigger gated on the drop).

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::sync::Arc;

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_types::{GameMode, Vec3};

use super::super::kinds;
use super::super::species::{Species, WolfData};
use crate::entity::EntityKind;
use crate::entity::ai::test_support::Harness;
use crate::entity::events::EntityEvent;
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 900;
const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

fn harness(type_name: &str) -> Harness {
    Harness::new(type_name, AT)
}

fn mob(h: &mut Harness) -> &mut crate::entity::mob::Mob {
    match &mut h.world.context().entities.get_mut(h.id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

/// A player holding `hand_item` (and nothing else) in the main hand.
fn give(h: &mut Harness, hand_item: &str) {
    give_facts(h, |facts| {
        facts.hands[0] = ItemId::from_name(hand_item).unwrap();
    });
}

fn give_facts(h: &mut Harness, edit: impl FnOnce(&mut PlayerFacts)) {
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    edit(&mut facts);
    h.world.set_players(vec![facts]);
}

/// Puts `item` into `slot` of the harness mob.
fn equip(h: &mut Harness, slot: EquipmentSlot, item: &str) {
    equip_stack(h, slot, ItemStack::of(ItemId::from_name(item).unwrap(), 1));
}

fn equip_stack(h: &mut Harness, slot: EquipmentSlot, stack: ItemStack) {
    mob(h).mob.equipment.set(slot, stack);
}

fn worn(h: &Harness, slot: EquipmentSlot) -> ItemId {
    match &h.world.context_ref().entities.get(h.id).unwrap().kind {
        EntityKind::Mob(mob) => mob.mob.equipment.get(slot).item(),
        _ => unreachable!(),
    }
}

fn interact(h: &mut Harness) -> InteractionResult {
    h.mob(|cx| kinds::interact(cx, PLAYER, Hand::Main))
}

/// Installs a recording award sink and returns it.
fn recording_awards(h: &mut Harness) -> crate::award::RecordingAwards {
    let awards = crate::award::RecordingAwards::default();
    h.world.context().award = Box::new(awards.clone());
    awards
}

/// Whether the recording sink saw the sheared-equipment trigger for `item_name` on a mob of
/// type `entity_type`.
fn sheared_trigger(
    awards: &crate::award::RecordingAwards,
    item_name: &str,
    entity_type: &str,
) -> bool {
    let recorded = awards.facts.lock().unwrap().clone();
    recorded.iter().any(|(player, trigger, facts)| {
        *player == PLAYER
            && *trigger == crate::award::trigger::PLAYER_SHEARED_EQUIPMENT
            && facts
                .item
                .as_ref()
                .is_some_and(|item| item.item().name() == item_name)
            && facts
                .entity
                .as_ref()
                .is_some_and(|entity| entity.entity_type == entity_type)
    })
}

fn sounds(h: &Harness) -> Vec<u32> {
    h.world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::Sound { sound, .. } => Some(*sound),
            _ => None,
        })
        .collect()
}

fn sound_id(name: &str) -> u32 {
    crate::entity::mob::sounds::sound_id(name).unwrap()
}

/// Registers a game-event listener at the mob, so posted events are recorded.
fn listen(h: &mut Harness) {
    h.world.listen(plank_types::BlockPos::new(0, 64, 0), 16);
}

fn shear_game_events(h: &mut Harness) -> usize {
    h.world
        .take_game_events()
        .iter()
        .filter(|post| post.event == crate::world::game_event::GameEvent::SHEAR)
        .count()
}

/// The item entities in the world: `(item name, position)`.
fn dropped(h: &Harness) -> Vec<(&'static str, Vec3)> {
    h.world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Item(item) => Some((item.stack().item().name(), entity.base.pos)),
            _ => None,
        })
        .collect()
}

/// A tamed wolf owned by the test player.
fn tame_wolf(h: &mut Harness) {
    if let Species::Wolf(WolfData { tame, .. }) = &mut mob(h).species {
        tame.set_owner(Some(u128::from(PLAYER.cast_unsigned())));
        tame.tame = true;
    }
}

/// An item carrying the curse of binding.
fn bound_stack(name: &str) -> ItemStack {
    let mut saddle = ItemStack::of(ItemId::from_name(name).unwrap(), 1);
    let mut levels = std::collections::BTreeMap::new();
    levels.insert(
        plank_items::registry::Ref::from_name("minecraft:binding_curse").unwrap(),
        1,
    );
    saddle.set(
        ComponentType::ENCHANTMENTS,
        ComponentValue::Enchantments(std::sync::Arc::new(
            plank_items::components::records::Enchantments { levels },
        )),
    );
    saddle
}

/// A saddle carrying the curse of binding.
fn bound_saddle() -> ItemStack {
    bound_stack("minecraft:saddle")
}

/// A saddled pig: the saddle comes off with its sound, the game event, the trigger and the
/// drop at the passenger attachment — and the player does not mount (the generic path is
/// ahead of the pig's own interaction).
#[test]
fn pig_saddle_shears_off() {
    let mut h = harness("minecraft:pig");
    let awards = recording_awards(&mut h);
    listen(&mut h);
    equip(&mut h, EquipmentSlot::Saddle, "minecraft:saddle");
    give(&mut h, "minecraft:shears");
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(worn(&h, EquipmentSlot::Saddle), ItemId::AIR);
    assert!(
        sounds(&h).contains(&sound_id("minecraft:item.saddle.unequip")),
        "{:?}",
        sounds(&h)
    );
    assert_eq!(shear_game_events(&mut h), 1);
    assert!(sheared_trigger(
        &awards,
        "minecraft:saddle",
        "minecraft:pig"
    ));
    let drops = dropped(&h);
    assert_eq!(drops.len(), 1);
    assert_eq!(drops[0].0, "minecraft:saddle");
    assert_eq!(
        drops[0].1,
        Vec3::new(0.5, 64.0 + f64::from(0.86875_f32), 0.5)
    );
    assert!(
        h.world
            .context_ref()
            .entities
            .get(h.id)
            .unwrap()
            .base
            .passenger_ids
            .is_empty(),
        "the player did not mount"
    );
}

/// The horse family: body armour (a horse, untamed — ahead of the made-mad branch) and
/// saddles (a donkey, a strider, a camel), each with its own shearing sound.
#[test]
fn horse_family_shears_off() {
    // A horse's diamond armour, untamed: sheared, not made mad.
    let mut h = harness("minecraft:horse");
    equip(&mut h, EquipmentSlot::Body, "minecraft:diamond_horse_armor");
    give(&mut h, "minecraft:shears");
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(worn(&h, EquipmentSlot::Body), ItemId::AIR);
    assert!(sounds(&h).contains(&sound_id("minecraft:item.horse_armor.unequip")));

    for (type_name, sound, slot) in [
        (
            "minecraft:donkey",
            "minecraft:item.saddle.unequip",
            EquipmentSlot::Saddle,
        ),
        (
            "minecraft:strider",
            "minecraft:item.saddle.unequip",
            EquipmentSlot::Saddle,
        ),
        (
            "minecraft:camel",
            "minecraft:item.saddle.unequip",
            EquipmentSlot::Saddle,
        ),
    ] {
        let mut h = harness(type_name);
        equip(&mut h, slot, "minecraft:saddle");
        give(&mut h, "minecraft:shears");
        assert_eq!(
            interact(&mut h),
            InteractionResult::Success(SwingSource::Client),
            "{type_name}"
        );
        assert_eq!(worn(&h, slot), ItemId::AIR, "{type_name}");
        assert!(sounds(&h).contains(&sound_id(sound)), "{type_name}");
    }
}

/// Two shearable items come off one at a time, body before saddle (slot declaration order).
#[test]
fn body_shears_before_saddle() {
    let mut h = harness("minecraft:horse");
    equip(&mut h, EquipmentSlot::Body, "minecraft:iron_horse_armor");
    equip(&mut h, EquipmentSlot::Saddle, "minecraft:saddle");
    give(&mut h, "minecraft:shears");
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(worn(&h, EquipmentSlot::Body), ItemId::AIR);
    assert_eq!(worn(&h, EquipmentSlot::Saddle).name(), "minecraft:saddle");
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(worn(&h, EquipmentSlot::Saddle), ItemId::AIR);
}

/// A llama's carpet comes off (untamed, ahead of the made-mad branch) with the carpet sound.
#[test]
fn llama_carpet_shears_off() {
    let mut h = harness("minecraft:llama");
    equip(&mut h, EquipmentSlot::Body, "minecraft:white_carpet");
    give(&mut h, "minecraft:shears");
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(worn(&h, EquipmentSlot::Body), ItemId::AIR);
    assert!(sounds(&h).contains(&sound_id("minecraft:item.llama_carpet.unequip")));
    let drops = dropped(&h);
    assert_eq!(
        drops[0].1,
        Vec3::new(0.5, 64.0 + f64::from(1.37_f32), 0.5 + f64::from(-0.3_f32))
    );
}

/// A wolf's armour comes off for its owner only, with the wolf unequip sound and the trigger.
#[test]
fn wolf_armour_shears_off_for_owner_only() {
    let mut h = harness("minecraft:wolf");
    let awards = recording_awards(&mut h);
    tame_wolf(&mut h);
    equip(&mut h, EquipmentSlot::Body, "minecraft:wolf_armor");
    give(&mut h, "minecraft:shears");
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(worn(&h, EquipmentSlot::Body), ItemId::AIR);
    assert!(sounds(&h).contains(&sound_id("minecraft:item.armor.unequip_wolf")));
    assert!(sheared_trigger(
        &awards,
        "minecraft:wolf_armor",
        "minecraft:wolf"
    ));

    // Another player: the armour stays and nothing fires.
    let mut h = harness("minecraft:wolf");
    let awards = recording_awards(&mut h);
    if let Species::Wolf(WolfData { tame, .. }) = &mut mob(&mut h).species {
        tame.set_owner(Some(4242));
        tame.tame = true;
    }
    equip(&mut h, EquipmentSlot::Body, "minecraft:wolf_armor");
    give(&mut h, "minecraft:shears");
    assert_ne!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(worn(&h, EquipmentSlot::Body).name(), "minecraft:wolf_armor");
    assert!(sounds(&h).is_empty(), "{:?}", sounds(&h));
    assert!(!sheared_trigger(
        &awards,
        "minecraft:wolf_armor",
        "minecraft:wolf"
    ));
}

/// A happy ghast's harness comes off for a non-sneaking player (the generic path is ahead of
/// the ride), drops four blocks up (the average of its four seats), and stays on for a
/// sneaking one.
#[test]
fn happy_ghast_harness_shears_off() {
    let mut h = harness("minecraft:happy_ghast");
    equip(&mut h, EquipmentSlot::Body, "minecraft:white_harness");
    give(&mut h, "minecraft:shears");
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(worn(&h, EquipmentSlot::Body), ItemId::AIR);
    assert!(
        sounds(&h).contains(&sound_id("minecraft:entity.happy_ghast.unequip")),
        "{:?}",
        sounds(&h)
    );
    let drops = dropped(&h);
    assert_eq!(drops.len(), 1);
    assert_eq!(drops[0].1, Vec3::new(0.5, 68.0, 0.5));
    assert!(
        h.world
            .context_ref()
            .entities
            .get(h.id)
            .unwrap()
            .base
            .passenger_ids
            .is_empty(),
        "the player did not mount"
    );

    // Sneaking: the secondary use is active, the harness stays.
    let mut h = harness("minecraft:happy_ghast");
    equip(&mut h, EquipmentSlot::Body, "minecraft:white_harness");
    give_facts(&mut h, |facts| {
        facts.hands[0] = ItemId::from_name("minecraft:shears").unwrap();
        facts.sneaking = true;
    });
    assert_ne!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(
        worn(&h, EquipmentSlot::Body).name(),
        "minecraft:white_harness"
    );
}

/// The nautilus family's 26.4 body armour shears off a nautilus (and its saddle off a zombie
/// nautilus), ahead of the ride.
#[test]
fn nautilus_armour_and_saddle_shear_off() {
    let mut h = harness("minecraft:nautilus");
    equip(
        &mut h,
        EquipmentSlot::Body,
        "minecraft:copper_nautilus_armor",
    );
    give(&mut h, "minecraft:shears");
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(worn(&h, EquipmentSlot::Body), ItemId::AIR);
    assert!(sounds(&h).contains(&sound_id("minecraft:item.armor.unequip_nautilus")));

    let mut h = harness("minecraft:zombie_nautilus");
    equip(&mut h, EquipmentSlot::Saddle, "minecraft:saddle");
    give(&mut h, "minecraft:shears");
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(worn(&h, EquipmentSlot::Saddle), ItemId::AIR);
    assert!(sounds(&h).contains(&sound_id("minecraft:item.saddle.unequip")));
}

/// Refusals: a mob carrying a passenger, a sneaking player, a villager in either version, a
/// wandering trader in 26.4, and a non-shearable stack all keep their equipment, with no
/// sound, game event or trigger.
#[test]
fn refusals_keep_the_equipment() {
    // A passenger present: the pig is a vehicle.
    let mut h = harness("minecraft:pig");
    listen(&mut h);
    put_passenger(&mut h);
    let awards = recording_awards(&mut h);
    equip(&mut h, EquipmentSlot::Saddle, "minecraft:saddle");
    give(&mut h, "minecraft:shears");
    interact(&mut h);
    assert_eq!(worn(&h, EquipmentSlot::Saddle).name(), "minecraft:saddle");
    assert!(sounds(&h).is_empty());
    assert_eq!(shear_game_events(&mut h), 0);
    assert!(!sheared_trigger(
        &awards,
        "minecraft:saddle",
        "minecraft:pig"
    ));

    // Sneaking: the secondary use is active.
    let mut h = harness("minecraft:pig");
    equip(&mut h, EquipmentSlot::Saddle, "minecraft:saddle");
    give_facts(&mut h, |facts| {
        facts.hands[0] = ItemId::from_name("minecraft:shears").unwrap();
        facts.sneaking = true;
    });
    assert_ne!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(worn(&h, EquipmentSlot::Saddle).name(), "minecraft:saddle");

    // A villager is never sheared, in either version.
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let mut h = harness("minecraft:villager");
            equip(&mut h, EquipmentSlot::Saddle, "minecraft:saddle");
            give(&mut h, "minecraft:shears");
            interact(&mut h);
            assert_eq!(
                worn(&h, EquipmentSlot::Saddle).name(),
                "minecraft:saddle",
                "{version:?}"
            );
        });
    }

    // A wandering trader: Paper (26.3) allows the shear, 26.4's abstract villager refuses.
    plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
        let mut h = harness("minecraft:wandering_trader");
        equip(&mut h, EquipmentSlot::Saddle, "minecraft:saddle");
        give(&mut h, "minecraft:shears");
        assert_eq!(
            interact(&mut h),
            InteractionResult::Success(SwingSource::Client)
        );
        assert_eq!(worn(&h, EquipmentSlot::Saddle), ItemId::AIR);
    });
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let mut h = harness("minecraft:wandering_trader");
        equip(&mut h, EquipmentSlot::Saddle, "minecraft:saddle");
        give(&mut h, "minecraft:shears");
        interact(&mut h);
        assert_eq!(worn(&h, EquipmentSlot::Saddle).name(), "minecraft:saddle");
    });

    // A stack that cannot be sheared (no equippable component allowing it) stays.
    let mut h = harness("minecraft:pig");
    equip(&mut h, EquipmentSlot::Saddle, "minecraft:dirt");
    give(&mut h, "minecraft:shears");
    interact(&mut h);
    assert_eq!(worn(&h, EquipmentSlot::Saddle).name(), "minecraft:dirt");
    assert!(dropped(&h).is_empty());
}

fn put_passenger(h: &mut Harness) {
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .passenger_ids = vec![777];
}

/// The curse of binding keeps a saddle on in survival and not in creative.
#[test]
fn binding_curse_keeps_the_saddle_unless_creative() {
    let mut h = harness("minecraft:pig");
    let awards = recording_awards(&mut h);
    equip_stack(&mut h, EquipmentSlot::Saddle, bound_saddle());
    give(&mut h, "minecraft:shears");
    assert_ne!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(worn(&h, EquipmentSlot::Saddle).name(), "minecraft:saddle");
    assert!(!sheared_trigger(
        &awards,
        "minecraft:saddle",
        "minecraft:pig"
    ));

    let mut h = harness("minecraft:pig");
    equip_stack(&mut h, EquipmentSlot::Saddle, bound_saddle());
    give_facts(&mut h, |facts| {
        facts.hands[0] = ItemId::from_name("minecraft:shears").unwrap();
        facts.game_mode = GameMode::Creative;
    });
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(worn(&h, EquipmentSlot::Saddle), ItemId::AIR);
}

/// A silent mob's equipment still comes off (with the event and the trigger) but no sound
/// plays.
#[test]
fn silent_mob_shears_off_quietly() {
    let mut h = harness("minecraft:pig");
    listen(&mut h);
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .silent = true;
    let awards = recording_awards(&mut h);
    equip(&mut h, EquipmentSlot::Saddle, "minecraft:saddle");
    give(&mut h, "minecraft:shears");
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(worn(&h, EquipmentSlot::Saddle), ItemId::AIR);
    assert!(sounds(&h).is_empty(), "{:?}", sounds(&h));
    assert_eq!(shear_game_events(&mut h), 1);
    assert!(sheared_trigger(
        &awards,
        "minecraft:saddle",
        "minecraft:pig"
    ));
}

/// The slot match: in 26.3 a body equippable sitting in the saddle slot shears off; in 26.4
/// it does not (the equippable's slot must match).
#[test]
fn slot_match_only_in_26_4() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
        let mut h = harness("minecraft:pig");
        equip(&mut h, EquipmentSlot::Saddle, "minecraft:wolf_armor");
        give(&mut h, "minecraft:shears");
        assert_eq!(
            interact(&mut h),
            InteractionResult::Success(SwingSource::Client)
        );
        assert_eq!(worn(&h, EquipmentSlot::Saddle), ItemId::AIR);
    });
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let mut h = harness("minecraft:pig");
        equip(&mut h, EquipmentSlot::Saddle, "minecraft:wolf_armor");
        give(&mut h, "minecraft:shears");
        interact(&mut h);
        assert_eq!(
            worn(&h, EquipmentSlot::Saddle).name(),
            "minecraft:wolf_armor"
        );
    });
}

/// A cancelled drop (the `entity.drop_item` hook): the item still comes off; in 26.3 the
/// trigger fires anyway, in 26.4 only when the drop spawned.
#[test]
fn cancelled_drop_trigger_by_version() {
    for (version, fires) in [
        (plank_data::GameVersion::V26_3, true),
        (plank_data::GameVersion::V26_4, false),
    ] {
        plank_data::game_data::with_version(version, || {
            let mut h = harness("minecraft:pig");
            let awards = recording_awards(&mut h);
            let hooks = Arc::new(RecordingHooks::new());
            h.world.context().hooks = hooks.clone();
            hooks.answer(HookId::EntityDropItem, Answer::Cancel);
            equip(&mut h, EquipmentSlot::Saddle, "minecraft:saddle");
            give(&mut h, "minecraft:shears");
            assert_eq!(
                interact(&mut h),
                InteractionResult::Success(SwingSource::Client)
            );
            assert_eq!(worn(&h, EquipmentSlot::Saddle), ItemId::AIR);
            assert!(dropped(&h).is_empty());
            assert_eq!(
                sheared_trigger(&awards, "minecraft:saddle", "minecraft:pig"),
                fires,
                "{version:?}"
            );
        });
    }
}

/// A baby pig's sheared saddle drops at the piglet's passenger point (0.5), not the
/// adult pig's 0.86875: the average comes from the baby dimensions' attachments.
#[test]
fn a_baby_pig_drops_the_sheared_saddle_at_the_piglet_point() {
    let mut h = harness("minecraft:pig");
    if let Some(ageable) = &mut mob(&mut h).mob.ageable {
        ageable.age = -24000;
    }
    equip(&mut h, EquipmentSlot::Saddle, "minecraft:saddle");
    give(&mut h, "minecraft:shears");
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    let drops = dropped(&h);
    assert_eq!(drops.len(), 1);
    assert_eq!(drops[0].0, "minecraft:saddle");
    assert_eq!(drops[0].1, Vec3::new(0.5, 64.0 + f64::from(0.5_f32), 0.5));
}

/// The shearing drop sits at the average passenger attachment of the mob's scaled
/// dimensions (`getAttachments` of `getDimensions(pose)`, scaled by `getScale`): a
/// twice-sized pig drops the saddle at twice its passenger height.
#[test]
fn a_scaled_pig_drops_the_sheared_saddle_at_the_scaled_point() {
    let mut h = harness("minecraft:pig");
    mob(&mut h)
        .living
        .attributes
        .set_base("minecraft:scale", 2.0);
    equip(&mut h, EquipmentSlot::Saddle, "minecraft:saddle");
    give(&mut h, "minecraft:shears");
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    let drops = dropped(&h);
    assert_eq!(drops.len(), 1);
    assert_eq!(drops[0].0, "minecraft:saddle");
    assert_eq!(
        drops[0].1,
        Vec3::new(0.5, 64.0 + f64::from(0.86875_f32) * 2.0, 0.5)
    );
}

/// The slot the application snapshots before an interaction must be the slot the shear
/// actually takes (`Mob.shearItem` damages the shears for that slot): with a bound body
/// item ahead of a plain saddle, a survival shear takes the saddle, not the body.
#[test]
fn first_shearable_slot_is_the_slot_actually_sheared() {
    let mut h = harness("minecraft:horse");
    equip_stack(
        &mut h,
        EquipmentSlot::Body,
        bound_stack("minecraft:iron_horse_armor"),
    );
    equip(&mut h, EquipmentSlot::Saddle, "minecraft:saddle");
    give(&mut h, "minecraft:shears");
    assert_eq!(
        super::first_shearable_slot(mob(&mut h), false),
        Some(EquipmentSlot::Saddle),
        "the snapshot points at the slot that will empty"
    );
    assert_eq!(
        super::first_shearable_slot(mob(&mut h), true),
        Some(EquipmentSlot::Body),
        "a creative shear takes the bound body item first"
    );
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(worn(&h, EquipmentSlot::Saddle), ItemId::AIR);
    assert_eq!(
        worn(&h, EquipmentSlot::Body).name(),
        "minecraft:iron_horse_armor",
        "the bound armour stays"
    );
}

/// Sheared equipment leaves the slot (`unequip`) before the player's `shear`.
#[test]
fn sheared_equipment_posts_unequip_before_shear() {
    use crate::world::game_event::GameEvent;

    let mut h = harness("minecraft:pig");
    equip(&mut h, EquipmentSlot::Saddle, "minecraft:saddle");
    give(&mut h, "minecraft:shears");
    let id = h.id;
    h.world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .tick_count = 1;
    h.world.listen(plank_types::BlockPos::new(0, 64, 0), 16);
    h.world.take_game_events();
    interact(&mut h);
    let posts: Vec<_> = h
        .world
        .take_game_events()
        .into_iter()
        .map(|post| post.event)
        .collect();
    assert_eq!(posts, [GameEvent::UNEQUIP, GameEvent::SHEAR]);
}
