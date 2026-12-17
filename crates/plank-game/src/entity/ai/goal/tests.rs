//! The tick delays and `setTarget` (A2.1, A2.3, A9).

use std::collections::HashMap;
use std::sync::Arc;

use plank_data::shapes::Aabb;
use plank_items::ItemId;
use plank_types::Vec3;

use super::*;
use crate::entity::ai::test_support::Harness;
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, Call, RecordingHooks};
use crate::world::BlockWorld;

#[test]
fn tick_delays_halve_rounding_up() {
    assert_eq!(reduced_tick_delay(0), 0);
    assert_eq!(reduced_tick_delay(1), 1);
    assert_eq!(reduced_tick_delay(2), 1);
    assert_eq!(reduced_tick_delay(3), 2);
    assert_eq!(reduced_tick_delay(60), 30);
    assert_eq!(reduced_tick_delay(-3), -1);
    assert_eq!(adjusted_tick_delay(true, 7), 7);
    assert_eq!(adjusted_tick_delay(false, 7), 4);
}

#[test]
fn flags_iterate_lowest_bit_first() {
    let flags: Vec<usize> = flag_indices(TARGET | LOOK | MOVE).collect();
    assert_eq!(flags, [0, 1, 3]);
    assert_eq!(flag_indices(0).count(), 0);
}

const PLAYER: EntityRef = EntityRef::Player(100);
const OTHER: EntityRef = EntityRef::Player(101);
const COW: EntityRef = EntityRef::Stored(200);

fn facts(entity: EntityRef, type_name: &str) -> LivingFacts {
    LivingFacts {
        entity,
        type_id: crate::entity::types::type_id(type_name).expect("type"),
        pos: Vec3::new(3.5, 64.0, 0.5),
        eye_pos: Vec3::new(3.5, 65.62, 0.5),
        bounding_box: Aabb::default(),
        alive: true,
        spectator: false,
        creative: false,
        invulnerable: false,
        is_player: matches!(entity, EntityRef::Player(_)),
        baby: false,
        in_water: false,
        sprinting: false,
        invisible: false,
        silent: false,
        sneaking: false,
        head: ItemId::AIR,
        hands: [ItemId::AIR; 2],
        in_love: false,
        last_hurt_by: None,
    }
}

struct World {
    h: Harness,
    hooks: Arc<RecordingHooks>,
    facts: HashMap<EntityRef, LivingFacts>,
}

impl World {
    fn new() -> Self {
        let mut h = Harness::new("minecraft:zombie", Vec3::new(0.5, 64.0, 0.5));
        let hooks = Arc::new(RecordingHooks::new());
        h.world.context().hooks = hooks.clone();
        let mut facts = HashMap::new();
        facts.insert(PLAYER, self::facts(PLAYER, "minecraft:player"));
        facts.insert(OTHER, self::facts(OTHER, "minecraft:player"));
        facts.insert(COW, self::facts(COW, "minecraft:cow"));
        Self { h, hooks, facts }
    }

    fn set(&mut self, target: Option<EntityRef>, reason: TargetReason) -> bool {
        let facts = self.facts.clone();
        self.h.mob(|mob| {
            set_target_with(mob, target, reason, &move |_, entity| {
                facts.get(&entity).copied()
            })
        })
    }

    fn target(&mut self) -> Option<EntityRef> {
        self.h.mob(|mob| mob.mob().mob.target)
    }

    fn calls(&self) -> Vec<(Option<EntityRef>, TargetReason)> {
        self.hooks
            .calls_of(HookId::EntityTarget)
            .into_iter()
            .map(|call| match call {
                Call::EntityTarget(_, event) => (event.target, event.reason),
                other => panic!("unexpected call {other:?}"),
            })
            .collect()
    }

    fn observed(&mut self) -> Vec<Observed> {
        std::mem::take(&mut self.h.world.context().events.observed)
    }
}

#[test]
fn a_valid_target_fires_the_hook_and_the_post_event() {
    let mut w = World::new();
    assert!(w.set(Some(PLAYER), TargetReason::ClosestPlayer));
    assert_eq!(w.target(), Some(PLAYER));
    assert_eq!(w.calls(), [(Some(PLAYER), TargetReason::ClosestPlayer)]);
    let id = w.h.id;
    assert_eq!(
        w.observed(),
        [Observed::TargetChanged {
            entity: id,
            target: Some(PLAYER),
            reason: TargetReason::ClosestPlayer,
        }]
    );
    // The same raw target again: nothing, not even the hook.
    assert!(!w.set(Some(PLAYER), TargetReason::ClosestPlayer));
    assert_eq!(w.calls().len(), 1);
    assert!(w.observed().is_empty());
}

#[test]
fn pruned_targets_become_none_with_a_fixed_reason() {
    let mut w = World::new();
    w.facts.get_mut(&PLAYER).expect("player").creative = true;
    // Paper still reports a change (the raw target differed).
    assert!(w.set(Some(PLAYER), TargetReason::ClosestPlayer));
    assert_eq!(w.target(), None);
    assert_eq!(w.calls(), [(None, TargetReason::TargetInvalid)]);

    let mut w = World::new();
    let ghast = facts(EntityRef::Stored(300), "minecraft:ghast");
    w.facts.insert(ghast.entity, ghast);
    assert!(w.set(Some(ghast.entity), TargetReason::ClosestEntity));
    assert_eq!(w.target(), None);

    let mut w = World::new();
    w.h.world.context().environment.difficulty = 0;
    assert!(w.set(Some(PLAYER), TargetReason::ClosestPlayer));
    assert_eq!(w.target(), None);
    // A cow is still a valid target on peaceful.
    assert!(w.set(Some(COW), TargetReason::ClosestEntity));
    assert_eq!(w.target(), Some(COW));
}

#[test]
fn forgetting_picks_died_invalid_or_forgot() {
    let mut w = World::new();
    assert!(w.set(Some(PLAYER), TargetReason::ClosestPlayer));
    assert!(w.set(None, TargetReason::Unknown));
    assert!(w.set(Some(PLAYER), TargetReason::ClosestPlayer));
    w.facts.get_mut(&PLAYER).expect("player").alive = false;
    assert!(w.set(None, TargetReason::ForgotTarget));
    w.facts.get_mut(&PLAYER).expect("player").alive = true;
    assert!(w.set(Some(PLAYER), TargetReason::ClosestPlayer));
    w.facts.get_mut(&PLAYER).expect("player").invulnerable = true;
    assert!(w.set(None, TargetReason::Unknown));
    // A reason that is neither forgot nor unknown stays.
    w.facts.get_mut(&PLAYER).expect("player").invulnerable = false;
    assert!(w.set(Some(PLAYER), TargetReason::ClosestPlayer));
    assert!(w.set(None, TargetReason::Tempt));
    let reasons: Vec<TargetReason> = w.calls().into_iter().map(|(_, r)| r).collect();
    assert_eq!(
        reasons,
        [
            TargetReason::ClosestPlayer,
            TargetReason::ForgotTarget,
            TargetReason::ClosestPlayer,
            TargetReason::TargetDied,
            TargetReason::ClosestPlayer,
            TargetReason::TargetInvalid,
            TargetReason::ClosestPlayer,
            TargetReason::Tempt,
        ]
    );
}

#[test]
fn the_hook_cancels_or_substitutes() {
    let mut w = World::new();
    w.hooks.answer(HookId::EntityTarget, Answer::Cancel);
    assert!(!w.set(Some(PLAYER), TargetReason::ClosestPlayer));
    assert_eq!(w.target(), None);
    assert!(w.observed().is_empty());

    let mut w = World::new();
    w.hooks
        .answer(HookId::EntityTarget, Answer::Target(Some(OTHER)));
    assert!(w.set(Some(PLAYER), TargetReason::ClosestPlayer));
    assert_eq!(w.target(), Some(OTHER));

    // A substitute is validated again.
    let mut w = World::new();
    w.facts.get_mut(&OTHER).expect("other").spectator = true;
    w.hooks
        .answer(HookId::EntityTarget, Answer::Target(Some(OTHER)));
    assert!(w.set(Some(PLAYER), TargetReason::ClosestPlayer));
    assert_eq!(w.target(), None);

    let mut w = World::new();
    w.hooks.answer(HookId::EntityTarget, Answer::Target(None));
    assert!(w.set(Some(PLAYER), TargetReason::ClosestPlayer));
    assert_eq!(w.target(), None);
}

#[test]
fn as_valid_target_drops_unknown_entities() {
    let mut w = World::new();
    // `MobCtx::living` knows no player here: the target is not valid.
    let valid = w.h.mob(|mob| as_valid_target(mob, Some(PLAYER)));
    assert_eq!(valid, None);
    assert_eq!(w.h.mob(|mob| as_valid_target(mob, None)), None);
}

/// V1: `Creeper.setTarget` ignores a goat whatever sets the target; another living entity is
/// accepted, and a goat never replaces an existing target.
#[test]
fn creeper_never_targets_a_goat() {
    let mut h = Harness::new("minecraft:creeper", Vec3::new(0.5, 64.0, 0.5));
    let goat = h.world.add_mob("minecraft:goat", Vec3::new(3.5, 64.0, 0.5));
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(3.5, 64.0, 1.5));
    let set = |h: &mut Harness, target: EntityRef| {
        h.mob(|mob| mob.set_target(Some(target), TargetReason::ClosestEntity))
    };
    assert!(!set(&mut h, EntityRef::Stored(goat)));
    assert_eq!(h.mob(|mob| mob.mob().mob.target), None);
    assert!(set(&mut h, EntityRef::Stored(cow)));
    assert_eq!(
        h.mob(|mob| mob.mob().mob.target),
        Some(EntityRef::Stored(cow))
    );
    assert!(!set(&mut h, EntityRef::Stored(goat)));
    assert_eq!(
        h.mob(|mob| mob.mob().mob.target),
        Some(EntityRef::Stored(cow)),
        "the goat leaves the target alone"
    );
}
