//! Shields in the damage pipeline (M10b design B40–B42) against X2 S5, S7 and S14: the
//! arena of the spikes (attacker at (0.5, −60, 0.5), victim at (2.5, −60, 0.5) facing −x,
//! yaw 90), a raised off-hand shield, hits from melee, `/damage … at`, `/damage … by`, an
//! explosion and arrows.

#![allow(clippy::float_cmp, reason = "exact values from the spikes")]

use std::sync::Arc;

use plank_items::components::deep::{BlocksAttacks, DamageReduction, ItemDamageFunction};
use plank_items::components::equippable::EquipmentSlot;
use plank_items::registry::HolderSet;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_types::{Identifier, TextComponent, Vec3};

use super::*;
use crate::enchant::EQUIPMENT_ORDER;
use crate::entity::projectile::{Projectile, ProjectileKind};
use crate::entity::{Entity, EntityBase, EntityKind};
use crate::interaction::item_use::LONG_USE;
use crate::interaction::place_context::Hand;
use crate::living::damage::{HurtOutcome, hurt};
use crate::living::{Abilities, LivingEvents};
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const VICTIM: i32 = 1;
const ATTACKER: i32 = 2;
/// A stored entity standing in for a TNT, an arrow's shooter or any other non-living source.
const THING: i32 = 3;

/// The victim's feet (X2's arena).
const VICTIM_AT: Vec3 = Vec3::new(2.5, -60.0, 0.5);
/// The attacker's feet.
const ATTACKER_AT: Vec3 = Vec3::new(0.5, -60.0, 0.5);
/// A player standing on the ground: the motion after a tick of gravity.
const STANDING: Vec3 = Vec3::new(0.0, -0.078_400_001_525_878_9, 0.0);

/// The victim: a player in a [`MemoryWorld`] with settable equipment, yaw and motion.
struct TestCtx {
    world: MemoryWorld,
    events: LivingEvents,
    equipment: Vec<ItemStack>,
    abilities: Abilities,
    yaw: f32,
    motion: Vec3,
    sources: Vec<(EntityRef, SourceEntity)>,
}

impl TestCtx {
    fn new() -> Self {
        let mut world = MemoryWorld::new();
        world.context().environment.difficulty = 2;
        Self {
            world,
            events: LivingEvents::new(),
            equipment: vec![ItemStack::EMPTY; EQUIPMENT_ORDER.len()],
            abilities: Abilities::default(),
            yaw: 90.0,
            motion: STANDING,
            sources: vec![(EntityRef::Player(ATTACKER), attacker(ItemStack::EMPTY))],
        }
    }

    fn index(slot: EquipmentSlot) -> usize {
        EQUIPMENT_ORDER.iter().position(|s| *s == slot).unwrap()
    }

    fn slot(&self, slot: EquipmentSlot) -> &ItemStack {
        &self.equipment[Self::index(slot)]
    }

    /// The attacker's main hand.
    fn arm(&mut self, weapon: &str) {
        let stack = if weapon.is_empty() {
            ItemStack::EMPTY
        } else {
            item(weapon)
        };
        self.sources[0].1.weapon = stack;
    }

    /// A non-living source entity at `pos` (`THING`).
    fn thing_at(&mut self, pos: Vec3) {
        self.sources.retain(|(e, _)| *e != EntityRef::Stored(THING));
        let mut thing = attacker(ItemStack::EMPTY);
        thing.position = pos;
        thing.living = false;
        thing.player = false;
        self.sources.push((EntityRef::Stored(THING), thing));
    }

    fn take(&mut self) -> Vec<LivingEvent> {
        self.events.take()
    }
}

impl LivingCtx for TestCtx {
    fn entity_id(&self) -> i32 {
        VICTIM
    }
    fn world(&mut self) -> &mut dyn BlockWorld {
        &mut self.world
    }
    fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
        self.slot(slot)
    }
    fn abilities(&self) -> Abilities {
        self.abilities
    }
    fn events(&mut self) -> &mut LivingEvents {
        &mut self.events
    }
    fn position(&self) -> Vec3 {
        VICTIM_AT
    }
    fn yaw(&self) -> f32 {
        self.yaw
    }
    fn motion(&self) -> Vec3 {
        self.motion
    }
    fn set_motion(&mut self, motion: Vec3) {
        self.motion = motion;
    }
    fn set_equipment(&mut self, slot: EquipmentSlot, stack: ItemStack) {
        self.equipment[Self::index(slot)] = stack;
    }
    fn source_entity(&mut self, entity: EntityRef) -> Option<SourceEntity> {
        self.sources
            .iter()
            .find(|(e, _)| *e == entity)
            .map(|(_, facts)| facts.clone())
    }
}

fn attacker(weapon: ItemStack) -> SourceEntity {
    SourceEntity {
        position: ATTACKER_AT,
        living: true,
        player: true,
        creative: false,
        name: TextComponent::text("Attacker"),
        held_item_name: None,
        weapon,
        hurt_knockback: None,
        using_other_item: false,
    }
}

fn item(name: &str) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(name).unwrap(), 1)
}

fn sound(name: &str) -> u32 {
    crate::interaction::consume::named_sound(name).unwrap()
}

/// The attacker's melee hit (`player_attack`, no raw position: the attacker's).
fn melee() -> DamageSource {
    DamageSource {
        kind: "minecraft:player_attack".to_owned(),
        direct: Some(EntityRef::Player(ATTACKER)),
        causing: Some(EntityRef::Player(ATTACKER)),
        position: None,
    }
}

/// `/damage Victim <amount> <kind> at <pos>`.
fn at(kind: &str, pos: Option<Vec3>) -> DamageSource {
    DamageSource {
        kind: kind.to_owned(),
        direct: None,
        causing: None,
        position: pos,
    }
}

/// The point two blocks from the victim at `degrees` from its facing (−x), to +z.
fn point_at(degrees: f64) -> Vec3 {
    let radians = degrees.to_radians();
    Vec3::new(
        VICTIM_AT.x - 2.0 * radians.cos(),
        VICTIM_AT.y,
        VICTIM_AT.z + 2.0 * radians.sin(),
    )
}

/// A shield (or `stack`) in the off hand, raised for `ticks` use ticks.
fn raise(state: &mut LivingState, ctx: &mut TestCtx, stack: ItemStack, ticks: i32) {
    ctx.equipment[TestCtx::index(EquipmentSlot::Offhand)] = stack.clone();
    state.use_state.stop();
    state.use_state.start(Hand::Off, stack, LONG_USE);
    state.use_state.remaining = LONG_USE - ticks;
}

fn shield() -> ItemStack {
    item("minecraft:shield")
}

/// A shield whose `blocks_attacks` is `component`.
fn custom_shield(component: BlocksAttacks) -> ItemStack {
    let mut stack = shield();
    stack.set(
        ComponentType::BLOCKS_ATTACKS,
        ComponentValue::BlocksAttacks(Arc::new(component)),
    );
    stack
}

/// X2 S7's half shield: delay 0.25, one reduction (base 0, factor 0.5), item damage 3 / 1 / 1.
fn half_shield() -> ItemStack {
    custom_shield(BlocksAttacks {
        block_delay_seconds: 0.25,
        disable_cooldown_scale: 1.0,
        damage_reductions: vec![DamageReduction {
            horizontal_blocking_angle: 90.0,
            kind: None,
            base: 0.0,
            factor: 0.5,
        }],
        item_damage: ItemDamageFunction {
            threshold: 3.0,
            base: 1.0,
            factor: 1.0,
        },
        bypassed_by: None,
        block_sound: blocks_attacks(&shield()).unwrap().block_sound.clone(),
        disabled_sound: blocks_attacks(&shield()).unwrap().disabled_sound.clone(),
    })
}

fn off_hand_damage(ctx: &TestCtx) -> i32 {
    ctx.slot(EquipmentSlot::Offhand).damage()
}

/// A raised shield (blocking) on a fresh player.
fn blocking_player(ctx: &mut TestCtx) -> LivingState {
    let mut state = LivingState::new_player();
    raise(&mut state, ctx, shield(), 10);
    state
}

/// The sound ids of `OthersSound` and `Sound` events, in order.
fn sounds(events: &[LivingEvent]) -> Vec<u32> {
    events
        .iter()
        .filter_map(|event| match event {
            LivingEvent::OthersSound { sound, .. } | LivingEvent::Sound { sound, .. } => {
                Some(*sound)
            }
            _ => None,
        })
        .collect()
}

fn has(events: &[LivingEvent], wanted: impl Fn(&LivingEvent) -> bool) -> bool {
    events.iter().any(wanted)
}

fn damage_event(event: &LivingEvent) -> bool {
    matches!(event, LivingEvent::DamageEvent { .. })
}

fn hurt_animation(event: &LivingEvent) -> bool {
    matches!(event, LivingEvent::HurtAnimation { .. })
}

/// A full or partial block's absence of hurt signs: no `damage_event`, `hurt_animation` or
/// hurt mark.
fn no_hurt_signs(events: &[LivingEvent]) {
    assert!(!has(events, damage_event), "{events:?}");
    assert!(!has(events, hurt_animation), "{events:?}");
    assert!(
        !has(events, |e| matches!(e, LivingEvent::MotionChanged)),
        "{events:?}"
    );
}

/// B40: blocking needs `round(block_delay_seconds × 20)` use ticks (a shield 5; X2 S5: 2
/// ticks after raising, not blocked); no item in use, no blocking.
#[test]
fn block_delay_5_ticks() {
    let mut ctx = TestCtx::new();
    let mut state = LivingState::new_player();
    assert!(!is_blocking(&state));
    assert_eq!(block_delay_ticks(blocks_attacks(&shield()).unwrap()), 5);
    for (ticks, blocking) in [(0, false), (2, false), (4, false), (5, true), (600, true)] {
        raise(&mut state, &mut ctx, shield(), ticks);
        assert_eq!(is_blocking(&state), blocking, "{ticks} ticks");
    }
    // An item without `blocks_attacks` never blocks.
    raise(&mut state, &mut ctx, item("minecraft:bow"), 600);
    assert!(!is_blocking(&state));

    // In the pipeline: 2 ticks after raising, the sword's 7 go through.
    raise(&mut state, &mut ctx, shield(), 2);
    let outcome = hurt(&mut state, &mut ctx, &melee(), 7.0);
    assert!(outcome.hurt);
    assert_eq!(outcome.blocked, 0.0);
    assert_eq!(state.health, 13.0);
    assert!(has(&ctx.take(), damage_event));
}

/// X2 S14: `/damage … at` two blocks away blocks at 0°, 45°, 89° and 90° (exactly lateral:
/// the float factor keeps it inside), not at 91°, 135° or 180°.
#[test]
fn angle_90_blocks_91_not() {
    let mut ctx = TestCtx::new();
    for (degrees, blocked) in [
        (0.0, true),
        (45.0, true),
        (89.0, true),
        (90.0, true),
        (91.0, false),
        (135.0, false),
        (180.0, false),
    ] {
        let mut state = blocking_player(&mut ctx);
        let source = at("minecraft:mob_attack", Some(point_at(degrees)));
        let outcome = hurt(&mut state, &mut ctx, &source, 5.0);
        let events = ctx.take();
        assert_eq!(outcome.hurt, !blocked, "{degrees}°");
        assert_eq!(
            state.health,
            if blocked { 20.0 } else { 15.0 },
            "{degrees}°"
        );
        assert_eq!(has(&events, damage_event), !blocked, "{degrees}°");
    }
    // The angle itself: π/2 for the lateral point, below the 90° bound in float radians.
    let angle = blocking_angle(&ctx, Some(Vec3::new(2.5, -60.0, 2.5)));
    assert_eq!(angle, std::f64::consts::FRAC_PI_2);
    let stack = shield();
    let component = blocks_attacks(&stack).unwrap();
    let source = at("minecraft:mob_attack", None);
    assert_eq!(
        resolve_blocked_damage(component, &source, 5.0, angle),
        Some(5.0)
    );
    let past = 91.0_f64.to_radians();
    assert_eq!(resolve_blocked_damage(component, &source, 5.0, past), None);
}

/// X2 S14: a source without a position is never blocked (the angle is π): the 5 are taken.
#[test]
fn no_position_never_blocked() {
    let mut ctx = TestCtx::new();
    assert_eq!(blocking_angle(&ctx, None), f64::from(std::f32::consts::PI));
    let mut state = blocking_player(&mut ctx);
    let outcome = hurt(&mut state, &mut ctx, &at("minecraft:mob_attack", None), 5.0);
    assert!(outcome.hurt);
    assert_eq!(outcome.blocked, 0.0);
    assert_eq!(state.health, 15.0);
    assert_eq!(off_hand_damage(&ctx), 0);
}

/// X2 S14: `generic` (in `#bypasses_shield`, the shield's `bypassed_by`) at the front is not
/// blocked; it has no knockback and so no `hurt_animation`.
#[test]
fn bypasses_shield_tag() {
    let mut ctx = TestCtx::new();
    let mut state = blocking_player(&mut ctx);
    let front = Some(point_at(0.0));
    let outcome = hurt(&mut state, &mut ctx, &at("minecraft:generic", front), 5.0);
    let events = ctx.take();
    assert!(outcome.hurt);
    assert_eq!(state.health, 15.0);
    assert!(has(&events, damage_event));
    assert!(!has(&events, hurt_animation));
    assert_eq!(ctx.motion, STANDING);
    // Without the tag on the item, `generic` is blocked like anything else.
    let mut component = blocks_attacks(&shield()).unwrap().clone();
    component.bypassed_by = None;
    let mut state = LivingState::new_player();
    raise(&mut state, &mut ctx, custom_shield(component), 10);
    let outcome = hurt(&mut state, &mut ctx, &at("minecraft:generic", front), 5.0);
    assert!(!outcome.hurt);
    assert_eq!(state.health, 20.0);
}

/// An arrow in the store at the front, `pierce` its piercing level.
fn arrow_in_front(ctx: &mut TestCtx, pierce: i8) -> DamageSource {
    let front = point_at(0.0);
    let mut projectile = Projectile::for_type("minecraft:arrow").unwrap();
    if let ProjectileKind::Arrow(arrow) = &mut projectile.kind {
        arrow.pierce_level = pierce;
    }
    let type_id = i32::from(plank_data::entities::entity_type_id("minecraft:arrow").unwrap());
    let entity = Entity {
        base: EntityBase::new(THING, 3, type_id, front, 0.5, 0.5),
        kind: EntityKind::Projectile(Box::new(projectile)),
    };
    ctx.world.context().entities.add(entity);
    ctx.thing_at(front);
    DamageSource {
        kind: "minecraft:arrow".to_owned(),
        direct: Some(EntityRef::Stored(THING)),
        causing: None,
        position: None,
    }
}

/// B40: an arrow with a piercing level is never blocked; an arrow without one is (B42, X2
/// S15: durability on its damage, `⌊1 + 3⌋`), and a projectile never disables the shield nor
/// pushes the defender.
#[test]
fn piercing_arrow_not_blocked() {
    let mut ctx = TestCtx::new();
    let mut state = blocking_player(&mut ctx);
    let source = arrow_in_front(&mut ctx, 1);
    let outcome = hurt(&mut state, &mut ctx, &source, 3.0);
    assert!(outcome.hurt);
    assert_eq!(state.health, 17.0);
    ctx.take();

    let mut ctx = TestCtx::new();
    let mut state = blocking_player(&mut ctx);
    let source = arrow_in_front(&mut ctx, 0);
    // A living, axe-wielding shooter changes nothing: arrows are projectiles.
    ctx.sources[1].1.living = true;
    ctx.sources[1].1.weapon = item("minecraft:iron_axe");
    let outcome = hurt(&mut state, &mut ctx, &source, 3.0);
    let events = ctx.take();
    assert!(!outcome.hurt);
    assert_eq!(outcome.blocked, 3.0);
    assert_eq!(state.health, 20.0);
    assert_eq!(off_hand_damage(&ctx), 4);
    assert!(is_blocking(&state));
    assert!(!has(&events, |e| matches!(
        e,
        LivingEvent::ItemCooldown { .. }
    )));
    assert_eq!(
        sounds(&events),
        [
            sound("minecraft:item.shield.block"),
            sound("minecraft:entity.player.hurt")
        ]
    );
}

/// A player hurt that a shield blocks in full fires its hurt triggers inside the hurt,
/// before the hurt's tail plays the block sound (Paper's duplicate trigger point), and
/// again at the tail: Paper reaches the tail (its duplicate branch returns true at the
/// default configuration, and the checks after the call do not return for a blocked hit),
/// so the `entity_hurt_player` trigger and the blocked statistic both fire twice, in
/// that order. The flush marker sits before the block sound in the events. The same
/// holds when the rest is taken by absorption (the final damage is 0); a hit that goes
/// through fires its trigger only at the tail, with no marker.
#[test]
fn blocked_hurt_trigger_fires_before_block_sound() {
    let block_id = sound("minecraft:item.shield.block");
    let flush_before_block = |events: &[LivingEvent]| {
        let flush = events
            .iter()
            .position(|e| matches!(e, LivingEvent::FlushAwards));
        let block = events.iter().position(
            |e| matches!(e, LivingEvent::OthersSound { sound, .. } if *sound == block_id),
        );
        (flush, block)
    };

    let mut ctx = TestCtx::new();
    let awards = crate::award::RecordingAwards::default();
    ctx.world.context().award = Box::new(awards.clone());
    let mut state = blocking_player(&mut ctx);
    let source = arrow_in_front(&mut ctx, 0);
    let outcome = hurt(&mut state, &mut ctx, &source, 3.0);
    let events = ctx.take();
    assert!(!outcome.hurt && state.health == 20.0);
    let (flush, block) = flush_before_block(&events);
    assert!(
        flush.is_some_and(|at| block.is_some_and(|sound_at| at < sound_at)),
        "flush marker before the block sound: {events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, LivingEvent::FlushAwards))
            .count(),
        1
    );
    let facts = awards.facts.lock().unwrap().clone();
    assert_eq!(
        facts.len(),
        2,
        "early and tail victim hurt triggers: {facts:?}"
    );
    for (player, trigger, facts) in &facts {
        assert_eq!(
            (*player, *trigger),
            (VICTIM, "minecraft:entity_hurt_player")
        );
        let damage = facts.damage.as_ref().unwrap();
        assert!(damage.blocked && damage.taken == 0.0 && damage.dealt == 3.0);
    }
    let log = awards.log.lock().unwrap().clone();
    assert_eq!(
        log.iter()
            .filter(|line| **line
                == format!(
                    "stat:{VICTIM}:{}:30",
                    crate::award::stat::DAMAGE_BLOCKED_BY_SHIELD
                ))
            .count(),
        2,
        "early and tail blocked awards: {log:?}"
    );
    assert!(
        !log.iter()
            .any(|line| line.contains(crate::award::stat::DAMAGE_TAKEN)),
        "{log:?}"
    );

    // Half blocked, the rest absorbed: the final damage is 0, so the trigger is early too.
    let mut ctx = TestCtx::new();
    let awards = crate::award::RecordingAwards::default();
    ctx.world.context().award = Box::new(awards.clone());
    let mut state = LivingState::new_player();
    raise(&mut state, &mut ctx, half_shield(), 10);
    state.absorption = 2.0;
    let source = arrow_in_front(&mut ctx, 0);
    let outcome = hurt(&mut state, &mut ctx, &source, 4.0);
    let events = ctx.take();
    assert!(!outcome.hurt && state.health == 20.0 && state.absorption == 0.0);
    let (flush, block) = flush_before_block(&events);
    assert!(
        flush.is_some_and(|at| block.is_some_and(|sound_at| at < sound_at)),
        "flush marker before the block sound: {events:?}"
    );
    assert_eq!(
        awards.facts.lock().unwrap().len(),
        2,
        "early and tail victim hurt triggers"
    );

    // Through in full: the trigger fires (blocked false), no marker.
    let mut ctx = TestCtx::new();
    let awards = crate::award::RecordingAwards::default();
    ctx.world.context().award = Box::new(awards.clone());
    let mut state = LivingState::new_player();
    let source = arrow_in_front(&mut ctx, 0);
    let outcome = hurt(&mut state, &mut ctx, &source, 3.0);
    let events = ctx.take();
    assert!(outcome.hurt && state.health == 17.0);
    assert!(
        !events.iter().any(|e| matches!(e, LivingEvent::FlushAwards)),
        "{events:?}"
    );
    let facts = awards.facts.lock().unwrap().clone();
    assert_eq!(facts.len(), 1, "{facts:?}");
    assert!(!facts[0].2.damage.as_ref().unwrap().blocked);
}

fn reduction(base: f32, factor: f32, tag: Option<&str>) -> DamageReduction {
    DamageReduction {
        horizontal_blocking_angle: 90.0,
        kind: tag.map(|t| HolderSet::Tag(Identifier::parse(t).unwrap())),
        base,
        factor,
    }
}

/// B40: each matching reduction adds `clamp(base + factor × damage, 0, damage)`; the sum is
/// clamped to the damage; a reduction for other types or outside its angle adds nothing.
#[test]
fn reductions_sum_and_clamp() {
    let mut component = blocks_attacks(&shield()).unwrap().clone();
    component.damage_reductions = vec![
        reduction(1.0, 0.5, None),
        reduction(2.0, 0.0, Some("minecraft:is_projectile")),
        reduction(-10.0, 0.0, None),
    ];
    let melee = melee();
    let arrow = at("minecraft:arrow", None);
    assert_eq!(
        resolve_blocked_damage(&component, &melee, 6.0, 0.0),
        Some(4.0)
    );
    assert_eq!(
        resolve_blocked_damage(&component, &arrow, 6.0, 0.0),
        Some(6.0)
    );
    assert_eq!(
        resolve_blocked_damage(&component, &arrow, 3.0, 0.0),
        Some(3.0)
    );
    assert_eq!(
        resolve_blocked_damage(&component, &melee, 1.0, 0.0),
        Some(1.0)
    );
    assert_eq!(resolve_blocked_damage(&component, &melee, 6.0, 2.0), None);
    // One reduction larger than the damage is clamped on its own.
    component.damage_reductions = vec![reduction(10.0, 1.0, None)];
    assert_eq!(
        resolve_blocked_damage(&component, &melee, 2.5, 0.0),
        Some(2.5)
    );
    // A narrow reduction (30°) next to the full one.
    component.damage_reductions = vec![
        DamageReduction {
            horizontal_blocking_angle: 30.0,
            ..reduction(0.0, 0.25, None)
        },
        reduction(0.0, 0.5, None),
    ];
    assert_eq!(
        resolve_blocked_damage(&component, &melee, 8.0, 0.4),
        Some(6.0)
    );
    assert_eq!(
        resolve_blocked_damage(&component, &melee, 8.0, 0.6),
        Some(4.0)
    );
}

/// X2 S14: the shield's durability `⌊1 + blocked⌋` from 3 on (2 → 0, 2.9 → 0, 3 → 4, 5 → 6,
/// 10.5 → 11), in the pipeline too.
#[test]
fn durability_threshold_floor() {
    let stack = shield();
    let component = blocks_attacks(&stack).unwrap();
    for (blocked, points) in [(2.0, 0), (2.9, 0), (3.0, 4), (5.0, 6), (10.5, 11)] {
        assert_eq!(item_damage(component, blocked), points, "{blocked}");
    }
    let front = Some(point_at(0.0));
    for (amount, points) in [(2.0, 0), (2.9, 0), (3.0, 4), (5.0, 6), (10.5, 11)] {
        let mut ctx = TestCtx::new();
        let mut state = blocking_player(&mut ctx);
        let outcome = hurt(
            &mut state,
            &mut ctx,
            &at("minecraft:mob_attack", front),
            amount,
        );
        assert!(!outcome.hurt);
        assert_eq!(off_hand_damage(&ctx), points, "{amount}");
    }
    // Creative players keep their shield intact.
    let mut ctx = TestCtx::new();
    ctx.abilities.instabuild = true;
    let mut state = blocking_player(&mut ctx);
    hurt(
        &mut state,
        &mut ctx,
        &at("minecraft:mob_attack", front),
        10.5,
    );
    assert_eq!(off_hand_damage(&ctx), 0);
}

/// X2 S5: a fully blocked sword hit sends no `damage_event`, `hurt_animation`, health or
/// knockback; the block sound to everyone (the victim included), then the hurt sound to the
/// others; the shield takes `⌊1 + 7⌋`; Paper's outcome is "not hurt" (the attacker's
/// `nodamage`), no last damage source.
#[test]
fn full_block_no_damage_event_no_knockback() {
    let mut ctx = TestCtx::new();
    ctx.arm("minecraft:diamond_sword");
    let mut state = blocking_player(&mut ctx);
    let outcome = hurt(&mut state, &mut ctx, &melee(), 7.0);
    let events = ctx.take();
    assert_eq!(
        outcome,
        HurtOutcome {
            hurt: false,
            dealt: 0.0,
            blocked: 7.0,
            died: false,
        }
    );
    assert_eq!(state.health, 20.0);
    assert!(state.last_damage.is_none());
    // `resolveMobResponsibleForDamage` runs before the success check: the blocked
    // attacker is still remembered (the owner's wolves defend a blocking owner).
    assert_eq!(
        state.last_hurt_by_mob.map(|(target, _)| target),
        Some(EntityRef::Player(ATTACKER))
    );
    assert_eq!(ctx.motion, STANDING);
    no_hurt_signs(&events);
    assert!(!has(&events, |e| matches!(e, LivingEvent::HealthChanged)));
    assert_eq!(off_hand_damage(&ctx), 8);
    let [
        LivingEvent::FlushAwards,
        LivingEvent::OthersSound {
            sound: block,
            source,
            pos,
            volume,
            pitch,
            except_self: false,
        },
        LivingEvent::Sound {
            sound: hurt_sound,
            exclude_self: true,
            ..
        },
    ] = events.as_slice()
    else {
        panic!("flush, block then hurt sounds: {events:?}");
    };
    assert_eq!(*block, sound("minecraft:item.shield.block"));
    assert_eq!(*source, SoundSource::Players);
    assert_eq!(*pos, VICTIM_AT);
    assert_eq!(*volume, 1.0);
    assert!((0.8..1.2).contains(pitch));
    assert_eq!(*hurt_sound, sound("minecraft:entity.player.hurt"));
    // The use goes on.
    assert!(is_blocking(&state));
}

/// `BlocksAttacks.hurtBlockingItem`: a block awards the used statistic for the blocking
/// item (before its durability), once per blocked hit.
#[test]
fn blocking_awards_the_shield_used_statistic() {
    let mut ctx = TestCtx::new();
    let awards = crate::award::RecordingAwards::default();
    ctx.world.context().award = Box::new(awards.clone());
    let mut state = blocking_player(&mut ctx);
    hurt(&mut state, &mut ctx, &melee(), 7.0);
    let log = awards.log.lock().unwrap().clone();
    assert!(
        log.iter()
            .any(|line| line == &format!("award:{VICTIM}:Used:minecraft:shield:1")),
        "{log:?}"
    );
}

/// X2 S5: Paper's "not hurt" leaves nothing that stops the next hit: 700 ms later (14
/// ticks) the sword is blocked again in full (shield 8 → 16). Inside the damage cooldown
/// (Paper's default keeps vanilla's damage tick), a hit is blocked again silently, the
/// durability still charged.
#[test]
fn paper_not_hurt_second_hit_blocked() {
    let mut ctx = TestCtx::new();
    ctx.arm("minecraft:diamond_sword");
    let mut state = blocking_player(&mut ctx);
    assert!(!hurt(&mut state, &mut ctx, &melee(), 7.0).hurt);
    ctx.take();
    assert_eq!(state.damage_cooldown, 20);
    assert_eq!(state.last_hurt, 0.0);

    state.damage_cooldown -= 14;
    let outcome = hurt(&mut state, &mut ctx, &melee(), 7.0);
    let events = ctx.take();
    assert!(!outcome.hurt);
    assert_eq!(outcome.blocked, 7.0);
    assert_eq!(state.health, 20.0);
    assert_eq!(off_hand_damage(&ctx), 16);
    no_hurt_signs(&events);
    assert_eq!(
        sounds(&events),
        [
            sound("minecraft:item.shield.block"),
            sound("minecraft:entity.player.hurt")
        ]
    );

    // At once (cooldown 20): inside the window the whole 7 exceed `lastHurt` 0, the shield
    // blocks them and takes durability; nothing is heard (only the flush marker of the
    // early trigger, which Paper fires inside `actuallyHurt` also in the cooldown branch).
    let outcome = hurt(&mut state, &mut ctx, &melee(), 7.0);
    assert!(!outcome.hurt);
    assert_eq!(outcome.blocked, 7.0);
    assert_eq!(off_hand_damage(&ctx), 24);
    assert_eq!(ctx.take(), [LivingEvent::FlushAwards]);
}

/// X2 S7: a half shield takes 3.5 of the sword's 7: health 16.5 with no `damage_event` or
/// `hurt_animation`; the block and hurt sounds; the shield `⌊1 + 3.5⌋`; the defender pushed
/// away from the attacker to (0.15, 0.4, 0) (the block's 0.5 towards the attacker, then the
/// default 0.4 away) without a hurt mark (trackers only).
#[test]
fn partial_block_health_only_defender_pushed() {
    let mut ctx = TestCtx::new();
    ctx.arm("minecraft:diamond_sword");
    let mut state = LivingState::new_player();
    raise(&mut state, &mut ctx, half_shield(), 10);
    let outcome = hurt(&mut state, &mut ctx, &melee(), 7.0);
    let events = ctx.take();
    assert!(!outcome.hurt);
    assert_eq!(outcome.blocked, 3.5);
    assert_eq!(outcome.dealt, 3.5);
    assert_eq!(state.health, 16.5);
    assert_eq!(state.last_hurt, 3.5);
    assert!(state.last_damage.is_none());
    no_hurt_signs(&events);
    assert!(has(&events, |e| matches!(e, LivingEvent::HealthChanged)));
    assert_eq!(
        sounds(&events),
        [
            sound("minecraft:item.shield.block"),
            sound("minecraft:entity.player.hurt")
        ]
    );
    assert_eq!(off_hand_damage(&ctx), 4);
    assert!((ctx.motion.x - 0.15).abs() < 1e-9, "{:?}", ctx.motion);
    assert_eq!(ctx.motion.y, 0.4);
    assert_eq!(ctx.motion.z, 0.0);

    // The axe on the half shield: disabled, 4.5 through, shield `⌊1 + 4.5⌋` more.
    ctx.arm("minecraft:iron_axe");
    let mut state = LivingState::new_player();
    raise(&mut state, &mut ctx, half_shield(), 10);
    ctx.motion = STANDING;
    let outcome = hurt(&mut state, &mut ctx, &melee(), 9.0);
    let events = ctx.take();
    assert!(!outcome.hurt);
    assert_eq!(state.health, 15.5);
    assert_eq!(off_hand_damage(&ctx), 5);
    assert!(matches!(
        events.first(),
        Some(LivingEvent::ItemCooldown { ticks: 100, .. })
    ));
    assert!(!state.use_state.is_using());
}

/// X2 S5: an axe (`disable_blocking_for_seconds` 5) on a raised shield: the cooldown (group
/// `minecraft:shield`, 100 ticks) first, the use stopped, `item.shield.break` at volume 0.8,
/// then the block sound and the hurt sound; durability still charged (`⌊1 + 9⌋`); no health
/// lost. An axe on an unraised shield is an ordinary hit.
#[test]
fn axe_disable_cooldown_100_stop_use_break_sound() {
    let mut ctx = TestCtx::new();
    ctx.arm("minecraft:iron_axe");
    let mut state = blocking_player(&mut ctx);
    let outcome = hurt(&mut state, &mut ctx, &melee(), 9.0);
    let events = ctx.take();
    assert!(!outcome.hurt);
    assert_eq!(state.health, 20.0);
    assert_eq!(off_hand_damage(&ctx), 10);
    assert!(!state.use_state.is_using());
    assert!(!is_blocking(&state));
    no_hurt_signs(&events);
    let break_sound = sound("minecraft:item.shield.break");
    match events.as_slice() {
        [
            LivingEvent::ItemCooldown { group, ticks: 100 },
            LivingEvent::StopUsingItem,
            LivingEvent::OthersSound {
                sound: first,
                volume,
                except_self: false,
                ..
            },
            LivingEvent::FlushAwards,
            LivingEvent::OthersSound {
                sound: second,
                volume: 1.0,
                ..
            },
            LivingEvent::Sound {
                sound: third,
                exclude_self: true,
                ..
            },
        ] => {
            assert_eq!(group, "minecraft:shield");
            assert_eq!(*first, break_sound);
            assert_eq!(*volume, DISABLED_SOUND_VOLUME);
            assert_eq!(*second, sound("minecraft:item.shield.block"));
            assert_eq!(*third, sound("minecraft:entity.player.hurt"));
        }
        other => panic!("disable order: {other:?}"),
    }

    // The shield lowered (the use stopped): the next axe hit is an ordinary one.
    state.damage_cooldown = 0;
    let outcome = hurt(&mut state, &mut ctx, &melee(), 9.0);
    let events = ctx.take();
    assert!(outcome.hurt);
    assert_eq!(state.health, 11.0);
    assert!(has(&events, damage_event));
    assert!(has(&events, hurt_animation));
    assert!(!has(&events, |e| matches!(
        e,
        LivingEvent::ItemCooldown { .. }
    )));

    // `disable` itself does nothing for a player that is not blocking.
    disable(&mut state, &mut ctx, 5.0);
    assert!(ctx.take().is_empty());
}

/// `getSecondsToDisableBlocking` counts only when the weapon is the attacker's active item:
/// an attacker with an axe in the main hand that is using another item (its own raised
/// shield) only blocks: durability charged, no cooldown, the use goes on.
#[test]
fn attacker_using_another_item_does_not_disable() {
    let mut ctx = TestCtx::new();
    ctx.arm("minecraft:iron_axe");
    ctx.sources[0].1.using_other_item = true;
    let mut state = blocking_player(&mut ctx);
    let outcome = hurt(&mut state, &mut ctx, &melee(), 9.0);
    let events = ctx.take();
    assert!(!outcome.hurt);
    assert_eq!(state.health, 20.0);
    assert_eq!(off_hand_damage(&ctx), 10);
    assert!(is_blocking(&state));
    assert!(!has(&events, |e| matches!(
        e,
        LivingEvent::ItemCooldown { .. } | LivingEvent::StopUsingItem
    )));
    assert!(!sounds(&events).contains(&sound("minecraft:item.shield.break")));
}

/// X2 S7, S14: `/damage … player_attack by <player>` reads the attacker's main hand: an axe
/// disables the shield, an empty hand only blocks (durability `⌊1 + 5⌋`, no cooldown).
#[test]
fn damage_by_player_reads_main_hand() {
    let by = DamageSource {
        kind: "minecraft:player_attack".to_owned(),
        direct: Some(EntityRef::Player(ATTACKER)),
        causing: Some(EntityRef::Player(ATTACKER)),
        position: None,
    };
    let mut ctx = TestCtx::new();
    ctx.arm("");
    let mut state = blocking_player(&mut ctx);
    assert!(!hurt(&mut state, &mut ctx, &by, 5.0).hurt);
    let events = ctx.take();
    assert_eq!(off_hand_damage(&ctx), 6);
    assert!(!has(&events, |e| matches!(
        e,
        LivingEvent::ItemCooldown { .. }
    )));
    assert!(is_blocking(&state));

    let mut ctx = TestCtx::new();
    ctx.arm("minecraft:iron_axe");
    let mut state = LivingState::new_player();
    raise(&mut state, &mut ctx, half_shield(), 10);
    let outcome = hurt(&mut state, &mut ctx, &by, 6.0);
    let events = ctx.take();
    assert!(!outcome.hurt);
    assert_eq!(state.health, 17.0);
    assert!(matches!(
        events.first(),
        Some(LivingEvent::ItemCooldown { ticks: 100, .. })
    ));
    assert_eq!(disable_blocking_seconds(&item("minecraft:iron_axe")), 5.0);
    assert_eq!(
        disable_blocking_seconds(&item("minecraft:diamond_sword")),
        0.0
    );
}

/// X2 S14: an explosion is blocked by angle like any positioned source (TNT two blocks in
/// front: fully blocked, the block sound, shield `⌊1 + 37.7418⌋` = 38); its damage type has
/// no knockback in the pipeline, so its own push (the `explode` packet's, recorded by the
/// explosion apart from the hurt) is the only one and stays. Behind, the hit goes through.
#[test]
fn explosion_blocked_knockback_kept() {
    let explosion = DamageSource {
        kind: "minecraft:explosion".to_owned(),
        direct: Some(EntityRef::Stored(THING)),
        causing: None,
        position: None,
    };
    let mut ctx = TestCtx::new();
    ctx.thing_at(point_at(0.0));
    let mut state = blocking_player(&mut ctx);
    let outcome = hurt(&mut state, &mut ctx, &explosion, 37.7418);
    let events = ctx.take();
    assert!(!outcome.hurt);
    assert_eq!(state.health, 20.0);
    assert_eq!(off_hand_damage(&ctx), 38);
    assert_eq!(ctx.motion, STANDING);
    no_hurt_signs(&events);
    assert_eq!(sounds(&events)[0], sound("minecraft:item.shield.block"));
    // A TNT is no living attacker: no disable even with an axe around.
    assert!(is_blocking(&state));

    let mut ctx = TestCtx::new();
    ctx.thing_at(point_at(180.0));
    let mut state = blocking_player(&mut ctx);
    let outcome = hurt(&mut state, &mut ctx, &explosion, 5.0);
    let events = ctx.take();
    assert!(outcome.hurt);
    assert_eq!(state.health, 15.0);
    assert!(has(&events, damage_event));
}

/// X2 S14: a shield at 330 of 336 blocking 10 breaks (`⌊1 + 10⌋`): entity event 48 (the off
/// hand's break), then a `damage_event` (the item in use is gone) with no health change and
/// no block sound; the hand emptied; still Paper's "not hurt".
#[test]
fn breaking_shield_event_48_then_damage_event() {
    let mut ctx = TestCtx::new();
    let mut worn = shield();
    worn.set(ComponentType::DAMAGE, ComponentValue::Int(330));
    let mut state = LivingState::new_player();
    raise(&mut state, &mut ctx, worn, 10);
    let source = at("minecraft:mob_attack", Some(point_at(0.0)));
    let outcome = hurt(&mut state, &mut ctx, &source, 10.0);
    let events = ctx.take();
    assert!(!outcome.hurt);
    assert_eq!(state.health, 20.0);
    assert!(ctx.slot(EquipmentSlot::Offhand).is_empty());
    assert!(
        matches!(
            events.as_slice(),
            [
                LivingEvent::EntityEvent(48),
                LivingEvent::FlushAwards,
                LivingEvent::DamageEvent { .. },
                LivingEvent::Sound { .. },
            ]
        ),
        "{events:?}"
    );
    assert_eq!(sounds(&events), [sound("minecraft:entity.player.hurt")]);
}

/// X2 S5 end to end on one victim: raise, sword blocked (shield 8), blocked again 700 ms
/// later (16), fist blocked without durability (below 3), axe disables (26, the use
/// stopped), the axe on the lowered shield hurts (20 → 11), a shield raised 2 ticks before
/// the hit does not block, nor one facing away.
#[test]
fn blocking_sequence_matches_x2_s5() {
    /// One hit, then the 700 ms (14 ticks) between the cases.
    fn step(
        state: &mut LivingState,
        ctx: &mut TestCtx,
        weapon: &str,
        amount: f32,
    ) -> (HurtOutcome, Vec<LivingEvent>) {
        ctx.arm(weapon);
        let outcome = hurt(state, ctx, &melee(), amount);
        state.damage_cooldown = (state.damage_cooldown - 14).max(0);
        (outcome, ctx.take())
    }

    let mut ctx = TestCtx::new();
    let mut state = LivingState::new_player();
    raise(&mut state, &mut ctx, shield(), 12);

    let (outcome, _) = step(&mut state, &mut ctx, "minecraft:diamond_sword", 7.0);
    assert!(!outcome.hurt);
    assert_eq!((state.health, off_hand_damage(&ctx)), (20.0, 8));
    let (outcome, _) = step(&mut state, &mut ctx, "minecraft:diamond_sword", 7.0);
    assert!(!outcome.hurt);
    assert_eq!((state.health, off_hand_damage(&ctx)), (20.0, 16));
    let (outcome, events) = step(&mut state, &mut ctx, "", 1.0);
    assert!(!outcome.hurt);
    assert_eq!((state.health, off_hand_damage(&ctx)), (20.0, 16));
    assert_eq!(sounds(&events)[0], sound("minecraft:item.shield.block"));
    let (outcome, events) = step(&mut state, &mut ctx, "minecraft:iron_axe", 9.0);
    assert!(!outcome.hurt);
    assert_eq!((state.health, off_hand_damage(&ctx)), (20.0, 26));
    assert!(matches!(
        events.first(),
        Some(LivingEvent::ItemCooldown { ticks: 100, .. })
    ));
    assert!(!state.use_state.is_using());
    state.damage_cooldown = 0;
    let (outcome, events) = step(&mut state, &mut ctx, "minecraft:iron_axe", 9.0);
    assert!(outcome.hurt);
    assert_eq!(state.health, 11.0);
    assert!(has(&events, damage_event) && has(&events, hurt_animation));

    // Raised 2 ticks before the hit: not blocked.
    state.damage_cooldown = 0;
    raise(&mut state, &mut ctx, shield(), 2);
    let (outcome, _) = step(&mut state, &mut ctx, "", 1.0);
    assert!(outcome.hurt);
    assert_eq!(state.health, 10.0);

    // Facing away (yaw −90): not blocked, the hurt animation from behind.
    state.damage_cooldown = 0;
    raise(&mut state, &mut ctx, shield(), 12);
    ctx.yaw = -90.0;
    let (outcome, events) = step(&mut state, &mut ctx, "", 1.0);
    assert!(outcome.hurt);
    assert_eq!(state.health, 9.0);
    assert!(has(&events, hurt_animation));
}

/// A resource pack's inline block and disable sounds keep their location and fixed range:
/// `BlocksAttacks` plays the component's event as it is, not a registry lookup of its name.
#[test]
fn inline_block_sounds_keep_their_fixed_range() {
    use plank_items::components::records::SoundEventDirect;
    let direct = |name: &str| {
        Holder::Direct(Box::new(SoundEventDirect {
            sound_id: Identifier::parse(name).unwrap(),
            range: Some(4.0),
        }))
    };
    let mut component = blocks_attacks(&shield()).unwrap().clone();
    component.block_sound = Some(direct("plank:custom.block"));
    component.disabled_sound = Some(direct("plank:custom.disable"));
    let stack = custom_shield(component);
    let mut ctx = TestCtx::new();
    let mut state = LivingState::new_player();
    raise(&mut state, &mut ctx, stack.clone(), 10);
    on_blocked(&mut ctx, &stack);
    let events = ctx.take();
    let [
        LivingEvent::DirectSound {
            sound,
            source,
            pos,
            volume,
            pitch,
            except_self,
            ..
        },
    ] = events.as_slice()
    else {
        panic!("one inline block sound: {events:?}");
    };
    assert_eq!(
        sound.location,
        Identifier::parse("plank:custom.block").unwrap()
    );
    assert_eq!(sound.fixed_range, Some(4.0));
    assert_eq!(*source, SoundSource::Players);
    assert_eq!(*pos, VICTIM_AT);
    assert_eq!(*volume, 1.0);
    assert!((0.8..1.2).contains(pitch));
    assert!(!except_self);
    // The disable sound, at 0.8 volume.
    disable(&mut state, &mut ctx, 5.0);
    let events = ctx.take();
    assert!(
        has(&events, |e| matches!(e,
            LivingEvent::DirectSound { sound, volume, .. }
                if sound.location == Identifier::parse("plank:custom.disable").unwrap()
                    && sound.fixed_range == Some(4.0)
                    && *volume == DISABLED_SOUND_VOLUME)),
        "{events:?}"
    );
    assert!(
        !has(&events, |e| matches!(e, LivingEvent::OthersSound { .. })),
        "no registry sound for an inline one: {events:?}"
    );
}
