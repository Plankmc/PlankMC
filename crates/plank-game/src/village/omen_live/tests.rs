//! The omen effects on a player over a level with a village and a raids store.

use std::sync::OnceLock;

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::Vec3;

use super::*;
use crate::living::effects::{self, MobEffectInstance, effect_id};
use crate::living::{Abilities, LivingEvents};
use crate::village::poi::PoiKind;
use crate::village::raid_store::RaidsStore;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

const PLAYER: i32 = 1;

/// A player's living port over a [`MemoryWorld`], standing at `position`.
struct Ctx {
    world: MemoryWorld,
    events: LivingEvents,
    position: Vec3,
}

impl LivingCtx for Ctx {
    fn entity_id(&self) -> i32 {
        PLAYER
    }

    fn world(&mut self) -> &mut dyn BlockWorld {
        &mut self.world
    }

    fn equipment(&self, _slot: EquipmentSlot) -> &ItemStack {
        static EMPTY: OnceLock<ItemStack> = OnceLock::new();
        EMPTY.get_or_init(|| ItemStack::EMPTY)
    }

    fn abilities(&self) -> Abilities {
        Abilities::default()
    }

    fn events(&mut self) -> &mut LivingEvents {
        &mut self.events
    }

    fn position(&self) -> Vec3 {
        self.position
    }
}

/// A level with an occupied meeting point (a village) under the player, empty raids and a
/// normal difficulty.
fn village_level() -> Ctx {
    let mut world = MemoryWorld::new();
    let bell = BlockPos::new(2, 64, 2);
    world.poi_mut().add(bell, PoiKind::Meeting);
    assert!(
        world
            .poi_mut()
            .take(|kind| kind == PoiKind::Meeting, |_, _| true, bell, 2, 0)
            .is_some()
    );
    let position = Vec3::new(0.5, 64.0, 0.5);
    world.add_player(PlayerFacts::standing(PLAYER, position));
    world.set_raids(RaidsStore::new());
    world.context().environment.difficulty = 2;
    Ctx {
        world,
        events: LivingEvents::new(),
        position,
    }
}

fn effect_of(state: &LivingState, name: &str) -> Option<MobEffectInstance> {
    state.effects.active.get(&effect_id(name)).cloned()
}

#[test]
fn a_bad_omen_in_a_village_becomes_a_raid_omen_of_its_amplifier() {
    let mut ctx = village_level();
    let mut state = LivingState::new_player();
    state.effects.add(MobEffectInstance::new(
        effect_id(names_of::BAD_OMEN),
        1000,
        1,
    ));
    effects::tick_effects(&mut state, &mut ctx);
    assert!(effect_of(&state, names_of::BAD_OMEN).is_none());
    let omen = effect_of(&state, names_of::RAID_OMEN).expect("the raid omen");
    assert_eq!((omen.amplifier, omen.duration), (1, 600));
    assert_eq!(state.raid_omen_position, Some(BlockPos::new(0, 64, 0)));
}

#[test]
fn a_bad_omen_outside_a_village_stays() {
    let mut ctx = village_level();
    ctx.position = Vec3::new(500.5, 64.0, 500.5);
    let mut state = LivingState::new_player();
    state.effects.add(MobEffectInstance::new(
        effect_id(names_of::BAD_OMEN),
        1000,
        0,
    ));
    effects::tick_effects(&mut state, &mut ctx);
    assert!(effect_of(&state, names_of::BAD_OMEN).is_some());
    assert!(effect_of(&state, names_of::RAID_OMEN).is_none());
    assert_eq!(state.raid_omen_position, None);
}

#[test]
fn a_raid_omen_ending_starts_the_raid_at_the_remembered_position() {
    let mut ctx = village_level();
    let mut state = LivingState::new_player();
    state.raid_omen_position = Some(BlockPos::new(0, 64, 0));
    state
        .effects
        .add(MobEffectInstance::new(effect_id(names_of::RAID_OMEN), 1, 2));
    effects::tick_effects(&mut state, &mut ctx);
    assert!(effect_of(&state, names_of::RAID_OMEN).is_none());
    assert_eq!(state.raid_omen_position, None);
    let raids = ctx.world.raids().expect("the store");
    assert_eq!(raids.raids().len(), 1);
    let raid = &raids.raids()[0];
    assert_eq!(raid.id, 2);
    // The raid omen level absorbs the amplifier plus one.
    assert_eq!(raid.raid_omen_level, 3);
    assert_eq!(raid.center, BlockPos::new(2, 64, 2));
    assert!(ctx.world.raids_dirty());
    assert!(ctx.world.context_ref().raids.get(2).is_some());
}

/// `Raid.absorbRaidOmen`: absorbing into a raid whose first wave has not spawned
/// awards the player the `raid_trigger` stat and fires the raid-omen trigger.
#[test]
fn absorbing_an_omen_awards_raid_trigger_and_the_omen_trigger() {
    let mut ctx = village_level();
    let awards = crate::award::RecordingAwards::default();
    ctx.world.context().award = Box::new(awards.clone());
    let mut state = LivingState::new_player();
    state.raid_omen_position = Some(BlockPos::new(0, 64, 0));
    state
        .effects
        .add(MobEffectInstance::new(effect_id(names_of::RAID_OMEN), 1, 2));
    effects::tick_effects(&mut state, &mut ctx);
    let log = awards.log.lock().unwrap().clone();
    assert!(
        log.iter()
            .any(|line| line == &format!("stat:{PLAYER}:minecraft:raid_trigger:1")),
        "the raid_trigger stat: {log:?}"
    );
    assert!(
        log.iter()
            .any(|line| line == &format!("trigger:{PLAYER}:minecraft:raid_omen")),
        "the raid_omen trigger: {log:?}"
    );
}

#[test]
fn a_second_raid_omen_extends_the_same_raid() {
    let mut ctx = village_level();
    for amplifier in [0, 1] {
        let mut state = LivingState::new_player();
        state.raid_omen_position = Some(BlockPos::new(0, 64, 0));
        state.effects.add(MobEffectInstance::new(
            effect_id(names_of::RAID_OMEN),
            1,
            amplifier,
        ));
        effects::tick_effects(&mut state, &mut ctx);
    }
    let raids = ctx.world.raids().expect("the store");
    assert_eq!(raids.raids().len(), 1);
    assert_eq!(raids.raids()[0].raid_omen_level, 3);
}

#[test]
fn the_raids_rule_off_refuses_the_raid_and_the_nether_cannot_start_one() {
    let mut ctx = village_level();
    ctx.world.context().rules.raids = false;
    let mut state = LivingState::new_player();
    state.raid_omen_position = Some(BlockPos::new(0, 64, 0));
    state
        .effects
        .add(MobEffectInstance::new(effect_id(names_of::RAID_OMEN), 1, 0));
    effects::tick_effects(&mut state, &mut ctx);
    assert!(ctx.world.raids().unwrap().raids().is_empty());

    let mut ctx = village_level();
    ctx.world.context().environment.dimension = "minecraft:the_nether";
    let mut state = LivingState::new_player();
    state.raid_omen_position = Some(BlockPos::new(0, 64, 0));
    state
        .effects
        .add(MobEffectInstance::new(effect_id(names_of::RAID_OMEN), 1, 0));
    effects::tick_effects(&mut state, &mut ctx);
    assert!(ctx.world.raids().unwrap().raids().is_empty());
}

#[test]
fn a_non_player_omen_does_nothing() {
    struct Mob(Ctx);
    impl LivingCtx for Mob {
        fn entity_id(&self) -> i32 {
            self.0.entity_id()
        }
        fn world(&mut self) -> &mut dyn BlockWorld {
            self.0.world()
        }
        fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
            self.0.equipment(slot)
        }
        fn abilities(&self) -> Abilities {
            Abilities::default()
        }
        fn events(&mut self) -> &mut LivingEvents {
            self.0.events()
        }
        fn is_player(&self) -> bool {
            false
        }
    }
    let mut ctx = Mob(village_level());
    let mut state = LivingState::new_player();
    state.effects.add(MobEffectInstance::new(
        effect_id(names_of::BAD_OMEN),
        1000,
        0,
    ));
    effects::tick_effects(&mut state, &mut ctx);
    assert!(effect_of(&state, names_of::BAD_OMEN).is_some());
}
