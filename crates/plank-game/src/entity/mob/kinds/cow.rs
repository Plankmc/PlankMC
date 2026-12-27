//! `minecraft:cow` (M11a design §5 CC, A8.3): goals, milking, the sound variants and the
//! synched variants.
//!
//! **Goals** (insertion order): float 0, panic 2.0 (1), breed 1.0 (2), tempt 1.25 with the
//! cow's food and no scaring (3), follow parent 1.25 (4), water-avoiding stroll 1.0 (5), look at
//! players within 6 (6), random look around (7). The variants are drawn by `finalizeSpawn`
//! ([`super::super::spawn`]) and copied to bred calves by the breeding core.
//!
//! **Milking** (`AbstractCow.mobInteract`): an adult and a bucket in the hand ask Paper's
//! `player.bucket_fill` hook (a cancel answers `Pass`: the bucket is kept and the application
//! resends the inventory); then `entity.cow.milk` plays at the player for everyone but the
//! player, and the answer is `Success` (client swing). The player port cannot change a hand,
//! so the swap itself (`ItemUtils.createFilledResult`: a creative player keeps the bucket and
//! gets a milk bucket unless one is in the inventory; otherwise one bucket is used and the milk
//! bucket takes its place, or goes to the inventory) is the caller's: a `Success` on a cow with a
//! bucket in that hand means milked.

use plank_items::ItemId;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::species::{COW_SOUND_VARIANTS, COW_VARIANTS, CowData, Species};
use super::super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::MobAi;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::animal::{BreedGoal, FollowParentGoal, PanicGoal, TemptGoal};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::{FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::target::EntityClass;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::events::EntityEvent;
use plank_types::BlockPos;

use crate::hooks::{BlockShearEntity, BucketFill, Decision, ItemRef, PlayerRef, ShearEntity};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::world::events::SoundSource;

/// `registerGoals` of `AbstractCow` (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    farm_animal_goals(ai, type_id, 2.0, 1.25, 1.25);
}

/// The goals the cow and the chicken share, with their panic, tempt and follow speeds.
pub(super) fn farm_animal_goals(ai: &mut MobAi, type_id: i32, panic: f64, tempt: f64, follow: f64) {
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Float(float));
    goals.add(1, GoalKind::Panic(PanicGoal::new(panic)));
    goals.add(2, GoalKind::Breed(BreedGoal::new(1.0)));
    goals.add(3, GoalKind::Tempt(TemptGoal::new(tempt, type_id, false)));
    goals.add(4, GoalKind::FollowParent(FollowParentGoal::new(follow)));
    goals.add(
        5,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(1.0)),
    );
    goals.add(
        6,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 6.0)),
    );
    goals.add(
        7,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
}

/// The item in `hand` of the player `player`, `None` when the level does not hold it.
pub(crate) fn hand_item(cx: &MobCtx<'_>, player: i32, hand: Hand) -> Option<ItemId> {
    cx.world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .map(|facts| {
            facts.hands[match hand {
                Hand::Main => 0,
                Hand::Off => 1,
            }]
        })
}

/// The player `player` as hooks see it (its UUID through the port, 0 when unknown).
pub(crate) fn player_ref(cx: &MobCtx<'_>, player: i32) -> PlayerRef {
    PlayerRef {
        entity_id: player,
        uuid: cx.players.living(player).map_or(0, |living| living.uuid),
    }
}

/// Paper's `player.shear_entity` hook (`PlayerShearEntityEvent`) for the shears `player`
/// holds in `hand`: `false` when it is cancelled, and the shearing is then passed.
pub(crate) fn may_shear(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> bool {
    let event = ShearEntity {
        player: player_ref(cx, player),
        entity: cx.id,
        item: ItemRef {
            item: "minecraft:shears",
            count: 1,
        },
        main_hand: hand == Hand::Main,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    !hooks
        .ask(|hooks| hooks.shear_entity(scope, &event))
        .is_cancelled()
}

/// The dispenser shearing a mob, for Paper's `block.shear_entity` hook.
#[derive(Debug, Clone, Copy)]
pub struct DispenserShear {
    /// The dispenser.
    pub block: BlockPos,
    /// The shears.
    pub item: ItemRef,
}

/// Paper's `block.shear_entity` hook (`BlockShearEntityEvent`), asked after the drops are
/// rolled: `false` when it is cancelled, and the mob is then left as it is.
pub(crate) fn may_dispense_shear(cx: &mut MobCtx<'_>, by: DispenserShear) -> bool {
    let event = BlockShearEntity {
        block: by.block,
        entity: cx.id,
        item: by.item,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    !hooks
        .ask(|hooks| hooks.block_shear_entity(scope, &event))
        .is_cancelled()
}

/// Whether `item` is in the item tag `tag`.
pub(crate) fn item_tagged(item: ItemId, tag: &'static str) -> bool {
    plank_data::tags::static_tag("minecraft:item", tag)
        .is_some_and(|tag| tag.contains(u32::from(item.raw())))
}

/// `mobInteract`'s species part: milking (see the module documentation); `Pass` hands over to
/// the breeding core.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if item.name() != "minecraft:bucket" || cx.mob().is_baby() {
        return InteractionResult::Pass;
    }
    let event = BucketFill {
        player: player_ref(cx, player),
        entity: Some(EntityRef::Stored(cx.id)),
        pos: Some(cx.base().block_pos()),
        bucket: ItemRef {
            item: "minecraft:bucket",
            count: 1,
        },
        result: ItemRef {
            item: "minecraft:milk_bucket",
            count: 1,
        },
        main_hand: hand == Hand::Main,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    // Paper's `PlayerBucketFillEvent` starts cancelled where the player may not interact at
    // the animal's cell.
    let refused =
        !crate::interaction::use_on::can_build(cx.world.as_dyn(), player, cx.base().block_pos());
    if refused
        || matches!(
            hooks.ask(|hooks| hooks.bucket_fill(scope, &event)),
            Decision::Cancel
        )
    {
        cx.resync_held();
        return InteractionResult::Pass;
    }
    // `player.playSound(COW_MILK, 1, 1)`: at the player, for everyone but the player.
    let at = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .map(|facts| facts.feet);
    if let (Some(pos), Some(sound)) = (at, sound_id("minecraft:entity.cow.milk")) {
        cx.world.context().events.entities.push(EntityEvent::Sound {
            sound,
            source: SoundSource::Players,
            pos,
            volume: 1.0,
            pitch: 1.0,
            except: Some(player),
        });
    }
    if let Some(id) = ItemId::from_name("minecraft:milk_bucket") {
        cx.fill_held(plank_items::ItemStack::of(id, 1), true);
    }
    InteractionResult::Success(SwingSource::Client)
}

/// The mob's sound events: the sound variant's (`classic` or `moody`).
pub fn sounds(mob: &Mob, _type_id: i32) -> MobSoundSet {
    let prefix = match &mob.species {
        Species::Cow(CowData { sound_variant, .. }) if *sound_variant == "minecraft:moody" => {
            "minecraft:entity.cow_moody"
        }
        _ => "minecraft:entity.cow",
    };
    MobSoundSet {
        ambient: sound_id(&format!("{prefix}.ambient")),
        hurt: sound_id(&format!("{prefix}.hurt")),
        death: sound_id(&format!("{prefix}.death")),
        step: sound_id(&format!("{prefix}.step")),
    }
}

/// `isFood`: `#minecraft:cow_food`.
pub fn is_food(item: ItemId) -> bool {
    item_tagged(item, "minecraft:cow_food")
}

/// `getBaseExperienceReward`: an animal's 1 to 3 (none for a calf).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

/// Writes a cow's or chicken's synched variants (`DATA_VARIANT_ID`, `DATA_SOUND_VARIANT_ID`,
/// holder ids in registry order) into `data`: a default value (`temperate`, `classic`) is
/// left unset, as vanilla sends only values that differ from the definition.
pub fn sync_variants(type_id: i32, species: &Species, data: &mut SynchedData) {
    let (variant, sound, variants, sounds) = match species {
        Species::Cow(cow) => (
            cow.variant,
            cow.sound_variant,
            COW_VARIANTS,
            COW_SOUND_VARIANTS,
        ),
        Species::Chicken(chicken) => (
            chicken.variant,
            chicken.sound_variant,
            super::super::species::CHICKEN_VARIANTS,
            super::super::species::CHICKEN_SOUND_VARIANTS,
        ),
        _ => return,
    };
    let entries = [
        (
            "DATA_VARIANT_ID",
            variant,
            variants,
            super::super::species::TEMPERATE,
        ),
        (
            "DATA_SOUND_VARIANT_ID",
            sound,
            sounds,
            super::super::species::CLASSIC,
        ),
    ];
    for (name, value, registry, default) in entries {
        let Some(slot) = index(type_id, name) else {
            continue;
        };
        match registry.iter().position(|entry| *entry == value) {
            Some(id) if value != default => {
                data.set(slot, DataValue::Encoded(varint(id)));
            }
            _ => data.reset(slot),
        }
    }
}

/// A small registry id as a `VarInt`.
pub(super) fn varint(id: usize) -> Vec<u8> {
    let mut value = u32::try_from(id).unwrap_or(0);
    let mut out = Vec::new();
    loop {
        #[allow(clippy::cast_possible_truncation, reason = "seven bits at a time")]
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

#[cfg(test)]
mod tests;
