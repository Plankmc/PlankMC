//! Weapons and throwers (M10b design B32–B36; X1 S2, S5, S10, S12, S14): a player (id 1) at
//! (0.5, 64, 0.5) looking east (yaw −90) in a memory world, through the real use state.

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_types::{BlockPos, GameMode, Vec3};

use super::bow::{angle_of, crossbow_direction, spread_steps};
use super::*;
use crate::blocks::sign::{SignEditors, sound_id};
use crate::entity::Entity;
use crate::entity::projectile::{Pickup, ProjectileKind};
use crate::interaction::item_use::{self, LONG_USE, UseStart};
use crate::interaction::place_context::{Hand, Placer};
use crate::interaction::use_on::{self, ContainerUse, InteractionResult, ItemUse, UseContext};
use crate::inventory::cooldowns;
use crate::inventory::use_state;
use crate::living::{Abilities, LivingEvent, LivingEvents};
use crate::loot::random::LegacyRandom;
use crate::loot::tests::tool;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const ID: i32 = 1;
const FEET: Vec3 = Vec3::new(0.5, 64.0, 0.5);

fn eyes(feet: Vec3) -> Vec3 {
    Vec3::new(feet.x, feet.y + f64::from(1.62_f32), feet.z)
}

fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    world.context().entity_random = crate::util::java_random::JavaRandom::new(0x5EED);
    world.context().random = LegacyRandom::new(77);
    world.add_player(PlayerFacts::standing(ID, FEET));
    world
}

fn stack(name: &str, count: i32) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(name).unwrap(), count)
}

fn sound(name: &str) -> u32 {
    sound_id(name).unwrap()
}

/// A shooting player: hands, the 36 inventory slots (the main hand is kept apart), the
/// game mode, in water.
struct Body {
    id: i32,
    feet: Vec3,
    yaw: f32,
    pitch: f32,
    main: ItemStack,
    off: ItemStack,
    inventory: Vec<ItemStack>,
    creative: bool,
    in_water: bool,
    sneaking: bool,
    state: LivingState,
}

impl Body {
    fn new(main: ItemStack) -> Self {
        Self {
            id: ID,
            feet: FEET,
            yaw: -90.0,
            pitch: 0.0,
            main,
            off: ItemStack::EMPTY,
            inventory: vec![ItemStack::EMPTY; 36],
            creative: false,
            in_water: false,
            sneaking: false,
            state: LivingState::new_player(),
        }
    }

    /// Runs `f` with the player's living context; returns its living events.
    fn run<R>(
        &mut self,
        world: &mut MemoryWorld,
        f: impl FnOnce(&mut LivingState, &mut dyn LivingCtx) -> R,
    ) -> (R, Vec<LivingEvent>) {
        let mut state = std::mem::take(&mut self.state);
        let mut ctx = Ctx {
            world,
            body: self,
            events: LivingEvents::new(),
        };
        let result = f(&mut state, &mut ctx);
        let events = ctx.events.take();
        self.state = state;
        (result, events)
    }

    /// Starts using the main hand (B32's start).
    fn start(&mut self, world: &mut MemoryWorld) -> UseStart {
        let held = self.main.clone();
        self.run(world, |state, ctx| {
            item_use::start(state, ctx, Hand::Main, &held)
        })
        .0
    }

    /// One living tick's use update.
    fn use_tick(&mut self, world: &mut MemoryWorld) {
        self.run(world, use_state::updating_using_item);
    }

    /// One spin tick with the body's own box as the swept one.
    fn spin(&mut self, world: &mut MemoryWorld, collided: bool) -> Option<EntityRef> {
        let Vec3 { x, y, z } = self.feet;
        let swept = [x - 0.3, y, z - 0.3, x + 0.3, y + 1.8, z + 0.3];
        self.run(world, |state, ctx| {
            spin_attack_tick(state, ctx, &swept, collided)
        })
        .0
    }

    /// Releases after `ticks` use ticks (the use state's remaining time set directly).
    fn release_after(&mut self, world: &mut MemoryWorld, ticks: i32) -> Vec<LivingEvent> {
        self.state.use_state.remaining = LONG_USE - ticks;
        self.run(world, use_state::release_using_item).1
    }
}

struct Ctx<'a> {
    world: &'a mut MemoryWorld,
    body: &'a mut Body,
    events: LivingEvents,
}

impl LivingCtx for Ctx<'_> {
    fn entity_id(&self) -> i32 {
        self.body.id
    }

    fn world(&mut self) -> &mut dyn BlockWorld {
        self.world
    }

    fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
        match slot {
            EquipmentSlot::Mainhand => &self.body.main,
            EquipmentSlot::Offhand => &self.body.off,
            _ => crate::living::empty_stack(),
        }
    }

    fn abilities(&self) -> Abilities {
        Abilities {
            instabuild: self.body.creative,
            invulnerable: self.body.creative,
            ..Abilities::default()
        }
    }

    fn events(&mut self) -> &mut LivingEvents {
        &mut self.events
    }

    fn position(&self) -> Vec3 {
        self.body.feet
    }

    fn yaw(&self) -> f32 {
        self.body.yaw
    }

    fn pitch(&self) -> f32 {
        self.body.pitch
    }

    fn eye_position(&self) -> Vec3 {
        eyes(self.body.feet)
    }

    fn uuid(&self) -> u128 {
        0xA0 + u128::try_from(self.body.id).unwrap()
    }

    fn in_water(&self) -> bool {
        self.body.in_water
    }

    fn sneaking(&self) -> bool {
        self.body.sneaking
    }

    fn set_equipment(&mut self, slot: EquipmentSlot, stack: ItemStack) {
        match slot {
            EquipmentSlot::Mainhand => self.body.main = stack,
            EquipmentSlot::Offhand => self.body.off = stack,
            _ => {}
        }
    }

    fn inventory_item(&self, slot: usize) -> &ItemStack {
        self.body
            .inventory
            .get(slot)
            .unwrap_or_else(|| crate::living::empty_stack())
    }

    fn set_inventory_item(&mut self, slot: usize, stack: ItemStack) {
        if let Some(target) = self.body.inventory.get_mut(slot) {
            *target = stack;
        }
    }
}

/// What the tests read of the entity outbox.
#[derive(Debug, Clone, PartialEq)]
enum Out {
    Spawn(i32),
    Sound(u32, SoundSource),
    SoundOn(u32, i32),
    Other,
}

fn outbox(world: &mut MemoryWorld) -> Vec<Out> {
    world
        .context()
        .events
        .entities
        .take()
        .into_iter()
        .map(|event| match event {
            EntityEvent::Spawned { id } => Out::Spawn(id),
            EntityEvent::Sound { sound, source, .. } => Out::Sound(sound, source),
            EntityEvent::SoundEntity { sound, entity, .. } => Out::SoundOn(sound, entity),
            _ => Out::Other,
        })
        .collect()
}

/// The projectile records, by id.
fn records(world: &MemoryWorld) -> Vec<&Entity> {
    let mut records: Vec<&Entity> = world.context_ref().entities.iter().collect();
    records.sort_by_key(|e| e.id());
    records
}

fn kind_of(entity: &Entity) -> &ProjectileKind {
    match &entity.kind {
        crate::entity::EntityKind::Projectile(projectile) => &projectile.kind,
        _ => panic!("not a projectile"),
    }
}

fn owner_of(entity: &Entity) -> Option<u128> {
    match &entity.kind {
        crate::entity::EntityKind::Projectile(projectile) => projectile.common.owner,
        _ => None,
    }
}

fn speed(entity: &Entity) -> f64 {
    let m = entity.base.motion;
    (m.x * m.x + m.y * m.y + m.z * m.z).sqrt()
}

/// The speed of a shot of `power` with uncertainty 1: within the spread triangles.
fn assert_speed(entity: &Entity, power: f64) {
    let speed = speed(entity);
    assert!((speed - power).abs() < power * 0.04, "{speed} vs {power}");
}

fn placer(mode: GameMode) -> Placer {
    Placer {
        entity_id: ID,
        uuid: 0xA1,
        mode,
        yaw: -90.0,
        pitch: -20.0,
        eyes: eyes(FEET),
        feet: FEET,
        secondary_use: false,
        op_level: 0,
    }
}

/// `use_item` in the air with `held` in the main hand.
fn use_in_air(
    world: &mut MemoryWorld,
    mode: GameMode,
    held: &mut ItemStack,
    shooter: ShooterMotion,
) -> InteractionResult {
    let who = placer(mode);
    let mut signs = SignEditors::new();
    let mut random = LegacyRandom::new(1);
    let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
    let containers: &mut ContainerUse<'_> = &mut no_containers;
    let mut context = UseContext {
        luck: 0.0,
        fall_flying: false,
        placer: &who,
        signs: &mut signs,
        random: &mut random,
        containers,
        hotbar: None,
    };
    let mut item_use = ItemUse {
        shooter,
        ..ItemUse::new(4.5)
    };
    use_on::use_item_with(world, &mut context, Hand::Main, held, &mut item_use).result
}

fn arrow_of(entity: &Entity) -> &crate::entity::projectile::ArrowState {
    kind_of(entity).arrow().unwrap()
}

// =============================================================================================
// Bows
// =============================================================================================

/// B33: `(t² + 2t) / 3` with `t = ticks / 20`, capped at 1 (X1 S5's 12, 13 and 18 ticks gave
/// 0.521, 0.576 and 0.872).
#[test]
fn bow_power_curve_0_to_25() {
    assert_eq!(power_for_time(0), 0.0);
    let expected = [
        (1, 0.034_166_67),
        (10, 0.416_666_7),
        (12, 0.52),
        (13, 0.574_166_7),
        (18, 0.87),
        (19, 0.934_166_7),
    ];
    for (ticks, power) in expected {
        assert!((power_for_time(ticks) - power).abs() < 1e-5, "{ticks}");
    }
    for ticks in 20..=25 {
        assert_eq!(power_for_time(ticks), 1.0);
    }
    assert_eq!(power_for_time(72000), 1.0);
}

fn archer_with_bow(bow: ItemStack, arrows: i32) -> (MemoryWorld, Body) {
    let mut body = Body::new(bow);
    if arrows > 0 {
        body.inventory[9] = stack("minecraft:arrow", arrows);
    }
    (world(), body)
}

/// B33: below 0.1 (2 ticks: 0.07) nothing is shot, no sound and no arrow used; 3 ticks
/// (0.1075) shoot.
#[test]
fn bow_refused_below_01() {
    let (mut world, mut body) = archer_with_bow(stack("minecraft:bow", 1), 5);
    assert_eq!(body.start(&mut world), UseStart::Started);
    body.release_after(&mut world, 2);
    assert!(outbox(&mut world).is_empty());
    assert!(records(&world).is_empty());
    assert_eq!(body.inventory[9].count(), 5);
    assert!(!body.state.use_state.is_using());

    assert_eq!(body.start(&mut world), UseStart::Started);
    body.release_after(&mut world, 3);
    assert_eq!(records(&world).len(), 1);
    assert_eq!(body.inventory[9].count(), 4);
}

/// B33 (X1 S5): 20 ticks or more shoot at 3.0 with the crit flag; 19 ticks do not crit.
#[test]
fn bow_crit_at_full_power() {
    let (mut world, mut body) = archer_with_bow(stack("minecraft:bow", 1), 5);
    body.start(&mut world);
    body.release_after(&mut world, 25);
    let arrow = records(&world)[0];
    assert!(arrow_of(arrow).crit);
    assert_speed(arrow, 3.0);

    let (mut world, mut body) = archer_with_bow(stack("minecraft:bow", 1), 5);
    body.start(&mut world);
    body.release_after(&mut world, 19);
    let arrow = records(&world)[0];
    assert!(!arrow_of(arrow).crit);
    assert_speed(arrow, f64::from(power_for_time(19) * 3.0));
}

/// B33 (X1 S5): the arrow's spawn then `entity.arrow.shoot` (PLAYERS); the arrow at
/// `eye − 0.1f`, owned by the shooter, `pickup 1`, its weapon the bow; one arrow used, one
/// point of the bow's durability; the use stopped (living flags 0).
#[test]
fn bow_order_s5() {
    let (mut world, mut body) = archer_with_bow(stack("minecraft:bow", 1), 5);
    assert_eq!(body.start(&mut world), UseStart::Started);
    assert_eq!(body.state.use_state.living_flags(), 1);
    body.release_after(&mut world, 30);
    let out = outbox(&mut world);
    let arrow = records(&world)[0];
    let id = arrow.id();
    assert_eq!(
        out,
        [
            Out::Spawn(id),
            Out::Sound(sound("minecraft:entity.arrow.shoot"), SoundSource::Players)
        ]
    );
    let eye = eyes(FEET);
    assert_eq!(
        arrow.base.pos,
        Vec3::new(0.5, eye.y - f64::from(0.1_f32), 0.5)
    );
    assert_eq!(owner_of(arrow), Some(0xA1));
    let state = arrow_of(arrow);
    assert_eq!(state.pickup, Pickup::Allowed);
    assert_eq!(state.item, stack("minecraft:arrow", 1));
    assert_eq!(
        state.weapon.as_ref().unwrap().item().name(),
        "minecraft:bow"
    );
    assert!(arrow.base.motion.x > 2.8, "east");
    assert_eq!(body.inventory[9].count(), 4);
    assert_eq!(body.main.damage(), 1);
    assert_eq!(body.state.use_state.living_flags(), 0);
}

/// B33: `getProjectile`'s order: the off hand, the main hand, then the inventory in slot
/// order; a crossbow takes a firework from a hand but not from the inventory; a creative
/// player without ammunition gets an arrow; nothing else is ammunition.
#[test]
fn ammo_search_order() {
    let mut world = world();
    let find = |world: &mut MemoryWorld, body: &mut Body| {
        let weapon = body.main.clone();
        body.run(world, |_, ctx| find_ammunition(ctx, &weapon)).0
    };
    let mut body = Body::new(stack("minecraft:bow", 1));
    assert_eq!(find(&mut world, &mut body), None);
    body.inventory[20] = stack("minecraft:spectral_arrow", 3);
    body.inventory[30] = stack("minecraft:arrow", 3);
    assert_eq!(find(&mut world, &mut body), Some(AmmoSource::Inventory(20)));
    body.inventory[4] = stack("minecraft:tipped_arrow", 1);
    assert_eq!(find(&mut world, &mut body), Some(AmmoSource::Inventory(4)));
    body.off = stack("minecraft:arrow", 1);
    assert_eq!(find(&mut world, &mut body), Some(AmmoSource::OffHand));
    // The bow in the off hand and arrows in the main hand.
    let mut body = Body::new(stack("minecraft:arrow", 2));
    body.off = stack("minecraft:bow", 1);
    let weapon = body.off.clone();
    let found = body
        .run(&mut world, |_, ctx| find_ammunition(ctx, &weapon))
        .0;
    assert_eq!(found, Some(AmmoSource::MainHand));
    // Crossbows: fireworks from a hand only.
    let mut body = Body::new(stack("minecraft:crossbow", 1));
    body.inventory[0] = stack("minecraft:firework_rocket", 3);
    assert_eq!(find(&mut world, &mut body), None);
    body.off = stack("minecraft:firework_rocket", 3);
    assert_eq!(find(&mut world, &mut body), Some(AmmoSource::OffHand));
    // A bow never takes a firework.
    let mut body = Body::new(stack("minecraft:bow", 1));
    body.off = stack("minecraft:firework_rocket", 3);
    assert_eq!(find(&mut world, &mut body), None);
    body.creative = true;
    assert_eq!(find(&mut world, &mut body), Some(AmmoSource::Creative));
    // Not a projectile weapon.
    let mut body = Body::new(stack("minecraft:stick", 1));
    body.off = stack("minecraft:arrow", 1);
    assert_eq!(find(&mut world, &mut body), None);
}

/// B33 (X1 S5): Infinity keeps a plain arrow and shoots a `CREATIVE_ONLY` copy (the
/// `intangible_projectile` mark taken off the pickup stack); a tipped arrow is used even
/// with Infinity; a creative player uses nothing, even with no arrow at all, and the bow is
/// not worn.
#[test]
fn infinity_and_creative_intangible() {
    let (mut world, mut body) =
        archer_with_bow(tool("minecraft:bow", &[("minecraft:infinity", 1)]), 5);
    body.start(&mut world);
    body.release_after(&mut world, 25);
    assert_eq!(body.inventory[9].count(), 5);
    let arrow = arrow_of(records(&world)[0]);
    assert_eq!(arrow.pickup, Pickup::CreativeOnly);
    assert!(!arrow.item.has(ComponentType::INTANGIBLE_PROJECTILE));

    let (mut world, mut body) =
        archer_with_bow(tool("minecraft:bow", &[("minecraft:infinity", 1)]), 0);
    body.inventory[9] = stack("minecraft:tipped_arrow", 2);
    body.start(&mut world);
    body.release_after(&mut world, 25);
    assert_eq!(body.inventory[9].count(), 1);
    assert_eq!(arrow_of(records(&world)[0]).pickup, Pickup::Allowed);

    let (mut world, mut body) = archer_with_bow(stack("minecraft:bow", 1), 0);
    body.creative = true;
    assert_eq!(body.start(&mut world), UseStart::Started);
    body.release_after(&mut world, 25);
    let arrow = arrow_of(records(&world)[0]);
    assert_eq!(arrow.pickup, Pickup::CreativeOnly);
    assert_eq!(arrow.item, stack("minecraft:arrow", 1));
    assert_eq!(body.main.damage(), 0);

    // `useAmmo` itself: the infinite copy is marked.
    let weapon = stack("minecraft:bow", 1);
    let mut arrows = stack("minecraft:arrow", 3);
    let copy = ammo::use_ammo(&weapon, &mut arrows, true, false);
    assert_eq!(arrows.count(), 3);
    assert_eq!(copy.count(), 1);
    assert_eq!(
        copy.get(ComponentType::INTANGIBLE_PROJECTILE),
        Some(&ComponentValue::Unit)
    );
    // A survival bow without ammunition does not start.
    let (mut world, mut body) = archer_with_bow(stack("minecraft:bow", 1), 0);
    assert_eq!(body.start(&mut world), UseStart::Refused);
}

/// B34: Multishot's three projectiles at 0, −10° and +10° (centre first); the crossbow's
/// direction turned around the up vector keeps the pitch's plane symmetric.
#[test]
fn multishot_angles_0_m10_p10() {
    let (step, offset) = spread_steps(3, 10.0);
    let mut direction = 1.0;
    let angles: Vec<f32> = (0..3)
        .map(|i| {
            let angle = angle_of(i, step, offset, direction);
            direction = -direction;
            angle
        })
        .collect();
    assert_eq!(angles, [0.0, -10.0, 10.0]);
    assert_eq!(spread_steps(1, 0.0), (0.0, 0.0));
    let centre = crossbow_direction(-10.0, -90.0, 0.0);
    let left = crossbow_direction(-10.0, -90.0, -10.0);
    let right = crossbow_direction(-10.0, -90.0, 10.0);
    let dot = |a: Vec3, b: Vec3| a.x * b.x + a.y * b.y + a.z * b.z;
    for side in [left, right] {
        // The view vectors come from the sine table: unit within its precision.
        assert!((dot(side, side) - 1.0).abs() < 1e-3);
        let degrees = (dot(centre, side) / dot(side, side).sqrt() / dot(centre, centre).sqrt())
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees();
        assert!((degrees - 10.0).abs() < 0.05, "{degrees}");
    }
    assert!((left.z + right.z).abs() < 1e-6 && left.z * right.z < 0.0);
    assert!((left.y - right.y).abs() < 1e-6);
    // Looking east (yaw −90), +10° turns towards −z (anticlockwise seen from above).
    let flat = crossbow_direction(0.0, -90.0, 10.0);
    assert!(flat.z < 0.0, "{flat:?}");
    // Three projectiles drawn: the centre one from the stack, two forced infinite copies.
    let (mut world, mut body) = (
        world(),
        Body::new(tool("minecraft:crossbow", &[("minecraft:multishot", 1)])),
    );
    body.inventory[3] = stack("minecraft:arrow", 5);
    let weapon = body.main.clone();
    let drawn = body
        .run(&mut world, |_, ctx| {
            ammo::draw(ctx, &weapon, AmmoSource::Inventory(3))
        })
        .0;
    assert_eq!(drawn.len(), 3);
    assert!(!drawn[0].has(ComponentType::INTANGIBLE_PROJECTILE));
    assert!(drawn[1].has(ComponentType::INTANGIBLE_PROJECTILE));
    assert!(drawn[2].has(ComponentType::INTANGIBLE_PROJECTILE));
    assert_eq!(body.inventory[3].count(), 4);
}

// =============================================================================================
// Crossbows
// =============================================================================================

/// B34: `floor((1.25 + crossbow_charge_time) × 20)`: 25, 20, 15, 10.
#[test]
fn crossbow_charge_25_20_15_10() {
    assert_eq!(charge_duration(&stack("minecraft:crossbow", 1)), 25);
    for (level, ticks) in [(1, 20), (2, 15), (3, 10)] {
        let crossbow = tool("minecraft:crossbow", &[("minecraft:quick_charge", level)]);
        assert_eq!(charge_duration(&crossbow), ticks, "Quick Charge {level}");
    }
}

/// Charges a crossbow in the main hand for `ticks` living ticks; the sounds of each tick.
fn charge(world: &mut MemoryWorld, body: &mut Body, ticks: i32) -> Vec<(i32, Vec<Out>)> {
    (0..ticks)
        .map(|tick| {
            body.use_tick(world);
            (tick, outbox(world))
        })
        .filter(|(_, out)| !out.is_empty())
        .collect()
}

/// B34 (X1 S10): the start sound at 20 % (use tick 5 of 25), the middle at 50 % (tick 13),
/// the end when charged (tick 25), all PLAYERS; Quick Charge III: `quick_charge_3` at tick 2,
/// no middle, the end at tick 10.
#[test]
fn crossbow_sounds_02_05_10() {
    let players = SoundSource::Players;
    let mut world = world();
    let mut body = Body::new(stack("minecraft:crossbow", 1));
    body.inventory[0] = stack("minecraft:arrow", 2);
    assert_eq!(body.start(&mut world), UseStart::Started);
    assert_eq!(
        charge(&mut world, &mut body, 40),
        [
            (
                5,
                vec![Out::Sound(
                    sound("minecraft:item.crossbow.loading_start"),
                    players
                )]
            ),
            (
                13,
                vec![Out::Sound(
                    sound("minecraft:item.crossbow.loading_middle"),
                    players
                )]
            ),
            (
                25,
                vec![Out::Sound(
                    sound("minecraft:item.crossbow.loading_end"),
                    players
                )]
            ),
        ]
    );

    let mut world = self::world();
    let mut body = Body::new(tool("minecraft:crossbow", &[("minecraft:quick_charge", 3)]));
    body.inventory[0] = stack("minecraft:arrow", 2);
    body.start(&mut world);
    assert_eq!(
        charge(&mut world, &mut body, 20),
        [
            (
                2,
                vec![Out::Sound(
                    sound("minecraft:item.crossbow.quick_charge_3"),
                    players
                )]
            ),
            (
                10,
                vec![Out::Sound(
                    sound("minecraft:item.crossbow.loading_end"),
                    players
                )]
            ),
        ]
    );
}

/// B34 (X1 S10): the start and middle flags are one pair per server: two players charging
/// together hear one start and one middle sound in total, and two end sounds.
#[test]
fn crossbow_shared_sound_flags_s10() {
    let mut world = world();
    world.add_player(PlayerFacts::standing(2, Vec3::new(3.5, 64.0, 0.5)));
    let mut alpha = Body::new(stack("minecraft:crossbow", 1));
    alpha.inventory[0] = stack("minecraft:arrow", 2);
    let mut bravo = Body::new(stack("minecraft:crossbow", 1));
    bravo.id = 2;
    bravo.feet = Vec3::new(3.5, 64.0, 0.5);
    bravo.inventory[0] = stack("minecraft:arrow", 2);
    alpha.start(&mut world);
    bravo.start(&mut world);
    let mut heard = Vec::new();
    for _ in 0..30 {
        alpha.use_tick(&mut world);
        bravo.use_tick(&mut world);
        heard.extend(outbox(&mut world));
    }
    let count = |name: &str| {
        heard
            .iter()
            .filter(|out| matches!(out, Out::Sound(s, _) if *s == sound(name)))
            .count()
    };
    assert_eq!(count("minecraft:item.crossbow.loading_start"), 1);
    assert_eq!(count("minecraft:item.crossbow.loading_middle"), 1);
    assert_eq!(count("minecraft:item.crossbow.loading_end"), 2);
    assert!(item_use::is_charged(&alpha.main) && item_use::is_charged(&bravo.main));
}

/// B34 (X1 S10): the crossbow charges at full charge while still held and used: the hand
/// holds `charged_projectiles` with the arrow, the ammunition is used, the use goes on; a
/// release afterwards shoots nothing.
#[test]
fn crossbow_charges_while_held() {
    let mut world = world();
    let mut body = Body::new(stack("minecraft:crossbow", 1));
    body.inventory[7] = stack("minecraft:arrow", 3);
    body.start(&mut world);
    charge(&mut world, &mut body, 25);
    assert!(!item_use::is_charged(&body.main));
    charge(&mut world, &mut body, 1);
    assert!(item_use::is_charged(&body.main));
    assert_eq!(
        super::crossbow::charged_projectiles(&body.main),
        [stack("minecraft:arrow", 1)]
    );
    assert_eq!(body.inventory[7].count(), 2);
    assert!(body.state.use_state.is_using());
    assert!(item_use::is_charged(&body.state.use_state.item));
    // More ticks load nothing more.
    charge(&mut world, &mut body, 10);
    assert_eq!(body.inventory[7].count(), 2);
    body.release_after(&mut world, 40);
    assert!(records(&world).is_empty());
    assert!(!body.state.use_state.is_using());
    // A charged crossbow is not used again: its use shoots.
    assert_eq!(body.start(&mut world), UseStart::NotUsed);
}

fn charged(crossbow: ItemStack, loaded: &[ItemStack]) -> ItemStack {
    let mut crossbow = crossbow;
    crossbow.set(
        ComponentType::CHARGED_PROJECTILES,
        ComponentValue::ChargedProjectiles(std::sync::Arc::new(
            loaded
                .iter()
                .map(|s| plank_items::ItemStackTemplate {
                    item: s.item(),
                    count: s.count(),
                    patch: s.patch().clone(),
                })
                .collect(),
        )),
    );
    crossbow
}

fn intangible(mut stack: ItemStack) -> ItemStack {
    stack.set(ComponentType::INTANGIBLE_PROJECTILE, ComponentValue::Unit);
    stack
}

/// B34 (X1 S10): a charged Multishot crossbow's use: `item.crossbow.shoot` before each
/// projectile's spawn; `CONSUME`; the crossbow empty afterwards.
#[test]
fn crossbow_sound_before_each_entity() {
    let mut world = world();
    let arrow = stack("minecraft:arrow", 1);
    let mut held = charged(
        tool("minecraft:crossbow", &[("minecraft:multishot", 1)]),
        &[arrow.clone(), intangible(arrow.clone()), intangible(arrow)],
    );
    let result = use_in_air(
        &mut world,
        GameMode::Survival,
        &mut held,
        ShooterMotion::default(),
    );
    assert_eq!(result, InteractionResult::Consume);
    assert!(!item_use::is_charged(&held));
    let ids: Vec<i32> = records(&world).iter().map(|e| e.id()).collect();
    assert_eq!(ids.len(), 3);
    let shoot = Out::Sound(sound("minecraft:item.crossbow.shoot"), SoundSource::Players);
    assert_eq!(
        outbox(&mut world),
        [
            shoot.clone(),
            Out::Spawn(ids[0]),
            shoot.clone(),
            Out::Spawn(ids[1]),
            shoot,
            Out::Spawn(ids[2]),
        ]
    );
    // The extras keep their `CREATIVE_ONLY` pickup.
    let pickups: Vec<Pickup> = records(&world).iter().map(|e| arrow_of(e).pickup).collect();
    assert_eq!(
        pickups,
        [Pickup::Allowed, Pickup::CreativeOnly, Pickup::CreativeOnly]
    );
    // An uncharged crossbow's use does nothing here (its use starts in `item_use::start`).
    let mut empty = stack("minecraft:crossbow", 1);
    assert_eq!(
        use_in_air(
            &mut world,
            GameMode::Survival,
            &mut empty,
            ShooterMotion::default()
        ),
        InteractionResult::Pass
    );
}

/// A bow release that shoots awards the bow's used statistic.
#[test]
fn bow_release_awards_the_used_statistic() {
    let (mut world, mut body) = archer_with_bow(stack("minecraft:bow", 1), 5);
    let awards = crate::award::RecordingAwards::default();
    world.context().award = Box::new(awards.clone());
    body.start(&mut world);
    body.release_after(&mut world, 25);
    let log = awards.log.lock().unwrap().clone();
    assert!(
        log.iter()
            .any(|line| line == &format!("award:{ID}:Used:minecraft:bow:1")),
        "{log:?}"
    );
}

/// A charged crossbow's shot fires `shot_crossbow` and awards its used statistic.
#[test]
fn crossbow_shot_awards_its_trigger_and_used_statistic() {
    let mut world = world();
    let awards = crate::award::RecordingAwards::default();
    world.context().award = Box::new(awards.clone());
    let mut held = charged(
        stack("minecraft:crossbow", 1),
        &[stack("minecraft:arrow", 1)],
    );
    use_in_air(
        &mut world,
        GameMode::Survival,
        &mut held,
        ShooterMotion::default(),
    );
    assert_eq!(
        *awards.items.lock().unwrap(),
        [(
            ID,
            "minecraft:shot_crossbow",
            "minecraft:crossbow".to_owned()
        )]
    );
    let log = awards.log.lock().unwrap().clone();
    assert!(
        log.iter()
            .any(|line| line == &format!("award:{ID}:Used:minecraft:crossbow:1")),
        "{log:?}"
    );
}

/// B34 (X1 S10): a crossbow's arrow at 3.15, crit, `pickup 1`, the crossbow hit sound, at
/// `eye − 0.1f`; Piercing II gives pierce level 2.
#[test]
fn crossbow_arrow_315_crit_pickup() {
    let mut world = world();
    let mut held = charged(
        tool("minecraft:crossbow", &[("minecraft:piercing", 2)]),
        &[stack("minecraft:arrow", 1)],
    );
    use_in_air(
        &mut world,
        GameMode::Survival,
        &mut held,
        ShooterMotion::default(),
    );
    let entity = records(&world)[0];
    assert_speed(entity, 3.15);
    let arrow = arrow_of(entity);
    assert!(arrow.crit);
    assert_eq!(arrow.pickup, Pickup::Allowed);
    assert_eq!(arrow.pierce_level, 2);
    assert_eq!(
        arrow.sound_event.as_deref(),
        Some("minecraft:item.crossbow.hit")
    );
    assert_eq!(owner_of(entity), Some(0xA1));
    assert_eq!(entity.base.pos.y, eyes(FEET).y - f64::from(0.1_f32));
}

/// B34 (X1 S10): a firework from a crossbow at 1.6, `eye − 0.15f`, shot at an angle, owned.
#[test]
fn crossbow_firework_16_eye_015() {
    let mut world = world();
    let mut held = charged(
        stack("minecraft:crossbow", 1),
        &[stack("minecraft:firework_rocket", 1)],
    );
    use_in_air(
        &mut world,
        GameMode::Survival,
        &mut held,
        ShooterMotion::default(),
    );
    let entity = records(&world)[0];
    assert_speed(entity, 1.6);
    assert_eq!(entity.base.pos.y, eyes(FEET).y - f64::from(0.15_f32));
    match kind_of(entity) {
        ProjectileKind::FireworkRocket(rocket) => {
            assert!(rocket.shot_at_angle);
            assert_eq!(rocket.attached_to, None);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(owner_of(entity), Some(0xA1));
}

/// B34: one point per arrow, three per firework; Multishot's three arrows wear three; a
/// creative player's crossbow is spared.
#[test]
fn crossbow_durability_1_or_3() {
    let arrow = stack("minecraft:arrow", 1);
    let cases = [
        (vec![arrow.clone()], 1, GameMode::Survival),
        (
            vec![stack("minecraft:firework_rocket", 1)],
            3,
            GameMode::Survival,
        ),
        (
            vec![
                arrow.clone(),
                intangible(arrow.clone()),
                intangible(arrow.clone()),
            ],
            3,
            GameMode::Survival,
        ),
        (vec![arrow], 0, GameMode::Creative),
    ];
    for (loaded, damage, mode) in cases {
        let mut world = world();
        let mut held = charged(stack("minecraft:crossbow", 1), &loaded);
        use_in_air(&mut world, mode, &mut held, ShooterMotion::default());
        assert_eq!(held.damage(), damage, "{loaded:?} {mode:?}");
    }
    // A crossbow at its last point breaks on the first arrow and stops the volley.
    let mut world = world();
    let one = stack("minecraft:arrow", 1);
    let mut last = charged(
        tool("minecraft:crossbow", &[("minecraft:multishot", 1)]),
        &[one.clone(), one.clone(), one],
    );
    let max = last.max_damage().unwrap();
    last.set(ComponentType::DAMAGE, ComponentValue::Int(max - 1));
    use_in_air(
        &mut world,
        GameMode::Survival,
        &mut last,
        ShooterMotion::default(),
    );
    assert!(last.is_empty());
    assert_eq!(records(&world).len(), 1);
}

// =============================================================================================
// Throwers
// =============================================================================================

/// B35 (X1 S12): the projectile's spawn, then the throw sound; one item consumed (none in
/// creative mode); `SUCCESS` with the client's swing.
#[test]
fn thrower_paper_order_s12() {
    let mut world = world();
    let mut held = stack("minecraft:snowball", 3);
    let result = use_in_air(
        &mut world,
        GameMode::Survival,
        &mut held,
        ShooterMotion::default(),
    );
    assert_eq!(
        result,
        InteractionResult::Success(crate::interaction::use_on::SwingSource::Client)
    );
    let id = records(&world)[0].id();
    assert_eq!(
        outbox(&mut world),
        [
            Out::Spawn(id),
            Out::Sound(
                sound("minecraft:entity.snowball.throw"),
                SoundSource::Neutral
            )
        ]
    );
    assert_eq!(held.count(), 2);
    match kind_of(records(&world)[0]) {
        ProjectileKind::Snowball(thrown) => {
            assert_eq!(thrown.stack, stack("minecraft:snowball", 1));
        }
        other => panic!("{other:?}"),
    }
    use_in_air(
        &mut world,
        GameMode::Creative,
        &mut held,
        ShooterMotion::default(),
    );
    assert_eq!(held.count(), 2);
    assert_eq!(records(&world).len(), 2);
    // Not a thrower: nothing.
    let mut stick = stack("minecraft:stick", 1);
    assert_eq!(
        use_in_air(
            &mut world,
            GameMode::Survival,
            &mut stick,
            ShooterMotion::default()
        ),
        InteractionResult::Pass
    );
}

/// B35 (X1 S2): thrown items start at `eye − 0.1f`, the wind charge at the eye with no
/// acceleration; owned by the thrower.
#[test]
fn thrown_spawn_eye_minus_01_wind_at_eye() {
    let eye = eyes(FEET).y;
    let below = eye - f64::from(0.1_f32);
    for (item, y) in [
        ("minecraft:snowball", below),
        ("minecraft:egg", below),
        ("minecraft:ender_pearl", below),
        ("minecraft:experience_bottle", below),
        ("minecraft:splash_potion", below),
        ("minecraft:lingering_potion", below),
        ("minecraft:wind_charge", eye),
    ] {
        let mut world = world();
        let mut held = stack(item, 2);
        use_in_air(
            &mut world,
            GameMode::Survival,
            &mut held,
            ShooterMotion::default(),
        );
        let entity = records(&world)[0];
        assert_eq!(entity.base.pos, Vec3::new(0.5, y, 0.5), "{item}");
        assert_eq!(owner_of(entity), Some(0xA1), "{item}");
        if let ProjectileKind::WindCharge(charge) = kind_of(entity) {
            assert_eq!(charge.acceleration_power, 0.0);
        }
    }
    // X1 S2's eye at y −60: the snowball at −58.479999996721745.
    assert_eq!(
        -60.0 + f64::from(1.62_f32) - f64::from(0.1_f32),
        -58.479_999_996_721_745
    );
}

/// B35 (X1 S2): powers 1.5 (snowball, egg, pearl, wind charge), 0.7 (bottle) and 0.5
/// (potions); bottles and potions aim 20° higher; the known movement is added (its y only off
/// the ground).
#[test]
fn thrown_powers_and_y_offset() {
    for (item, power, raised) in [
        ("minecraft:snowball", 1.5, false),
        ("minecraft:egg", 1.5, false),
        ("minecraft:ender_pearl", 1.5, false),
        ("minecraft:wind_charge", 1.5, false),
        ("minecraft:experience_bottle", 0.7, true),
        ("minecraft:splash_potion", 0.5, true),
        ("minecraft:lingering_potion", 0.5, true),
    ] {
        let mut world = world();
        let mut held = stack(item, 2);
        use_in_air(
            &mut world,
            GameMode::Survival,
            &mut held,
            ShooterMotion::default(),
        );
        let entity = records(&world)[0];
        assert_speed(entity, power);
        // Pitch −20: sin 20° ≈ 0.342 up; with the offset the direction is (cos 20°, sin 40°)
        // normalised: 0.564 up.
        let up = entity.base.motion.y / speed(entity);
        let expected = if raised { 0.564 } else { 0.342 };
        assert!((up - expected).abs() < 0.04, "{item}: {up}");
    }
    let moving = ShooterMotion {
        known_movement: Vec3::new(0.0, 0.5, 0.25),
        on_ground: false,
        fall_flying: false,
        half_height: 0.9,
    };
    let mut world = world();
    let mut held = stack("minecraft:snowball", 4);
    use_in_air(&mut world, GameMode::Survival, &mut held, moving);
    let m = records(&world)[0].base.motion;
    assert!(m.z > 0.2 && m.y > 0.75, "{m:?}");
    let mut world = self::world();
    use_in_air(
        &mut world,
        GameMode::Survival,
        &mut held,
        ShooterMotion {
            on_ground: true,
            ..moving
        },
    );
    let m = records(&world)[0].base.motion;
    assert!(m.z > 0.2 && m.y < 0.6, "{m:?}");
}

/// B4, B35 (X1 S2): eggs and splash potions sound in PLAYERS, the others in NEUTRAL.
#[test]
fn throw_sound_sources() {
    let neutral = SoundSource::Neutral;
    let players = SoundSource::Players;
    for (item, name, source) in [
        ("snowball", "snowball", neutral),
        ("egg", "egg", players),
        ("blue_egg", "egg", players),
        ("ender_pearl", "ender_pearl", neutral),
        ("experience_bottle", "experience_bottle", neutral),
        ("splash_potion", "splash_potion", players),
        ("lingering_potion", "lingering_potion", neutral),
        ("wind_charge", "wind_charge", neutral),
    ] {
        let mut world = world();
        let mut held = stack(&format!("minecraft:{item}"), 2);
        use_in_air(
            &mut world,
            GameMode::Survival,
            &mut held,
            ShooterMotion::default(),
        );
        let out = outbox(&mut world);
        assert_eq!(
            out[1],
            Out::Sound(sound(&format!("minecraft:entity.{name}.throw")), source),
            "{item}"
        );
    }
}

/// `EnderEyeItem.use`: with a located stronghold the eye spawns at half the thrower's
/// height with no motion and no owner, targeted 12 blocks toward the feature and 8 up;
/// Paper's order (spawn, launch sound), one eye consumed in survival (none in creative),
/// the used statistic and the `used_ender_eye` trigger with the squared horizontal
/// distance to the feature.
#[test]
fn ender_eye_throw_spawns_toward_the_stronghold() {
    let mut world = world();
    let awards = crate::award::RecordingAwards::default();
    world.context().award = Box::new(awards.clone());
    let feature = BlockPos::new(100, 40, -50);
    world.set_eye_structure(Some(feature));
    let mut held = stack("minecraft:ender_eye", 2);
    let motion = ShooterMotion {
        half_height: 0.9,
        ..ShooterMotion::default()
    };
    let result = use_in_air(&mut world, GameMode::Survival, &mut held, motion);
    assert_eq!(
        result,
        InteractionResult::Success(crate::interaction::use_on::SwingSource::Server)
    );
    assert_eq!(held.count(), 1);
    let spawned = records(&world);
    assert_eq!(spawned.len(), 1);
    let entity = spawned[0];
    assert_eq!(entity.base.pos, Vec3::new(0.5, 64.9, 0.5));
    assert_eq!(entity.base.motion, Vec3::ZERO);
    assert_eq!(owner_of(entity), None);
    match kind_of(entity) {
        ProjectileKind::EyeOfEnder(state) => {
            assert_eq!(state.stack, stack("minecraft:ender_eye", 1));
            assert_eq!(state.life, 0);
            let (dx, dz) = (99.5_f64, -50.5_f64);
            let hd = (dx * dx + dz * dz).sqrt();
            let target = state.target.expect("a target");
            assert!(
                (target.x - (0.5 + dx / hd * 12.0)).abs() < 1e-9,
                "{target:?}"
            );
            assert_eq!(target.y, 72.9);
            assert!(
                (target.z - (0.5 + dz / hd * 12.0)).abs() < 1e-9,
                "{target:?}"
            );
        }
        other => panic!("{other:?}"),
    }
    let entity_id = entity.id();
    assert_eq!(
        outbox(&mut world),
        [
            Out::Spawn(entity_id),
            Out::Sound(
                sound("minecraft:entity.ender_eye.launch"),
                SoundSource::Neutral
            )
        ]
    );
    let log = awards.log.lock().unwrap().clone();
    assert!(
        log.iter()
            .any(|line| line == &format!("award:{ID}:Used:minecraft:ender_eye:1")),
        "{log:?}"
    );
    assert!(
        log.iter()
            .any(|line| line == &format!("trigger_facts:{ID}:minecraft:used_ender_eye")),
        "{log:?}"
    );
    let facts = awards.facts.lock().unwrap();
    let (player, trigger, facts) = facts.last().expect("the trigger facts");
    assert_eq!(*player, ID);
    assert_eq!(*trigger, "minecraft:used_ender_eye");
    assert_eq!(
        facts.distance,
        Some((0.5_f64 - 100.0).powi(2) + (0.5_f64 + 50.0).powi(2))
    );
    // Creative: the eye is not consumed, everything else happens.
    let mut creative = self::world();
    creative.set_eye_structure(Some(feature));
    let mut held = stack("minecraft:ender_eye", 1);
    use_in_air(&mut creative, GameMode::Creative, &mut held, motion);
    assert_eq!(held.count(), 1);
    assert_eq!(records(&creative).len(), 1);
}

/// `EnderEyeItem.use` without a located structure: `CONSUME`, the eye stays in the hand
/// and nothing happens.
#[test]
fn ender_eye_throw_without_a_stronghold_is_consumed() {
    let mut world = world();
    let mut held = stack("minecraft:ender_eye", 2);
    assert_eq!(
        use_in_air(
            &mut world,
            GameMode::Survival,
            &mut held,
            ShooterMotion::default()
        ),
        InteractionResult::Consume
    );
    assert_eq!(held.count(), 2);
    assert!(records(&world).is_empty());
    assert!(outbox(&mut world).is_empty());
}

/// `EnderEyeItem.use` aimed at an end portal frame passes, so the frame's own use runs.
#[test]
fn ender_eye_throw_passes_when_aimed_at_a_frame() {
    let mut world = world();
    world.set_eye_structure(Some(BlockPos::new(100, 40, -50)));
    let frame = plank_data::blocks::default_state("minecraft:end_portal_frame").unwrap();
    world.put(BlockPos::new(2, 66, 0), frame);
    let mut held = stack("minecraft:ender_eye", 1);
    assert_eq!(
        use_in_air(
            &mut world,
            GameMode::Survival,
            &mut held,
            ShooterMotion::default()
        ),
        InteractionResult::Pass
    );
    assert_eq!(held.count(), 1);
    assert!(records(&world).is_empty());
}

/// B35 (X1 S2): the items' `use_cooldown`: ender pearl 20 ticks, wind charge 10; the other
/// throwers none (the application applies it after the throw).
#[test]
fn pearl_and_wind_cooldowns_20_10() {
    assert_eq!(
        cooldowns::use_cooldown(&stack("minecraft:ender_pearl", 1)),
        Some(("minecraft:ender_pearl".to_owned(), 20))
    );
    assert_eq!(
        cooldowns::use_cooldown(&stack("minecraft:wind_charge", 1)),
        Some(("minecraft:wind_charge".to_owned(), 10))
    );
    for item in ["snowball", "egg", "experience_bottle", "splash_potion"] {
        let thrower = stack(&format!("minecraft:{item}"), 1);
        assert_eq!(cooldowns::use_cooldown(&thrower), None, "{item}");
        assert_eq!(item_use::use_duration(&thrower), None, "{item}");
    }
    assert_eq!(
        item_use::use_duration(&stack("minecraft:ender_pearl", 1)),
        None
    );
}

/// B30: a firework used in the air attaches only while gliding (`PASS` otherwise); used on
/// a block it starts 0.15 out of the face, owned, consumed unless creative.
#[test]
fn firework_while_gliding_or_on_a_block() {
    let mut world = world();
    let mut held = stack("minecraft:firework_rocket", 2);
    assert_eq!(
        use_in_air(
            &mut world,
            GameMode::Survival,
            &mut held,
            ShooterMotion::default()
        ),
        InteractionResult::Pass
    );
    assert!(records(&world).is_empty());
    let gliding = ShooterMotion {
        fall_flying: true,
        ..ShooterMotion::default()
    };
    use_in_air(&mut world, GameMode::Survival, &mut held, gliding);
    assert_eq!(held.count(), 1);
    let rocket = records(&world)[0];
    assert_eq!(rocket.base.pos, FEET);
    match kind_of(rocket) {
        ProjectileKind::FireworkRocket(state) => {
            assert_eq!(state.attached_to, Some(ID));
            assert_eq!(state.spawning_entity, Some(0xA1));
        }
        other => panic!("{other:?}"),
    }

    let mut world = self::world();
    let who = placer(GameMode::Creative);
    let mut signs = SignEditors::new();
    let mut random = LegacyRandom::new(1);
    let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
    let containers: &mut ContainerUse<'_> = &mut no_containers;
    let mut context = UseContext {
        luck: 0.0,
        fall_flying: false,
        placer: &who,
        signs: &mut signs,
        random: &mut random,
        containers,
        hotbar: None,
    };
    let hit = crate::interaction::place_context::Hit {
        pos: BlockPos::new(2, 63, 0),
        face: crate::world::Direction::Up,
        location: Vec3::new(2.5, 64.0, 0.5),
        inside: false,
    };
    let mut held = stack("minecraft:firework_rocket", 2);
    let outcome = use_on(&mut world, &mut context, Hand::Main, &mut held, hit).unwrap();
    assert!(outcome.result.consumes_action());
    assert_eq!(held.count(), 2);
    assert_eq!(records(&world)[0].base.pos, Vec3::new(2.5, 64.15, 0.5));
    let mut other = stack("minecraft:stick", 1);
    assert!(use_on(&mut world, &mut context, Hand::Main, &mut other, hit).is_none());
}

// =============================================================================================
// Tridents
// =============================================================================================

/// B36 (X1 S14): fewer than 10 use ticks throw nothing; at 10 the trident's spawn
/// comes before its `sound_entity` (`item.trident.throw`, on the trident); speed 2.5 from
/// `eye − 0.1f`; the hand empties; the thrown copy carries the point of durability; `pickup
/// 1`, `CREATIVE_ONLY` for a creative player (whose trident stays).
#[test]
fn trident_release_10_ticks_spawn_then_sound_entity() {
    let mut world = world();
    let mut body = Body::new(stack("minecraft:trident", 1));
    assert_eq!(body.start(&mut world), UseStart::Started);
    body.release_after(&mut world, 9);
    assert!(outbox(&mut world).is_empty());
    assert_eq!(body.main, stack("minecraft:trident", 1));

    body.start(&mut world);
    body.release_after(&mut world, 10);
    let out = outbox(&mut world);
    let entity = records(&world)[0];
    let id = entity.id();
    assert_eq!(
        out,
        [
            Out::Spawn(id),
            Out::SoundOn(sound("minecraft:item.trident.throw"), id)
        ]
    );
    assert_speed(entity, 2.5);
    assert_eq!(entity.base.pos.y, eyes(FEET).y - f64::from(0.1_f32));
    assert!(body.main.is_empty());
    match kind_of(entity) {
        ProjectileKind::Trident(trident) => {
            assert_eq!(trident.arrow.item.damage(), 1);
            assert_eq!(trident.arrow.pickup, Pickup::Allowed);
        }
        other => panic!("{other:?}"),
    }

    let mut world = self::world();
    let mut body = Body::new(stack("minecraft:trident", 1));
    body.creative = true;
    body.start(&mut world);
    body.release_after(&mut world, 30);
    assert_eq!(body.main, stack("minecraft:trident", 1));
    match kind_of(records(&world)[0]) {
        ProjectileKind::Trident(trident) => {
            // `setOwner` turns the constructor's disallowed pickup into an allowed one for a
            // player owner, and `releaseUsing` then sets creative-only for infinite
            // materials (the thrown copy is a second trident in creative).
            assert_eq!(trident.arrow.pickup, Pickup::CreativeOnly);
        }
        other => panic!("{other:?}"),
    }
}

/// `AbstractArrow`'s constructor with `intangible_projectile`: the pickup is creative-only
/// (the owner setter keeps it, it only turns `DISALLOWED` into `ALLOWED`), and the pickup
/// stack loses the component. `releaseUsing`'s creative override gives the same pickup.
#[test]
fn trident_intangible_pickup_is_creative_only() {
    for creative in [false, true] {
        let mut world = world();
        let mut trident = stack("minecraft:trident", 1);
        trident.set(ComponentType::INTANGIBLE_PROJECTILE, ComponentValue::Unit);
        let mut body = Body::new(trident);
        body.creative = creative;
        body.start(&mut world);
        body.release_after(&mut world, 10);
        match kind_of(records(&world)[0]) {
            ProjectileKind::Trident(trident) => {
                assert_eq!(trident.arrow.pickup, Pickup::CreativeOnly, "{creative}");
                assert!(!trident.arrow.item.has(ComponentType::INTANGIBLE_PROJECTILE));
            }
            other => panic!("{other:?}"),
        }
    }
}

/// B36 (X1 S14): Riptide II in water: living flags `1` while used, then `4` after the
/// release; the spin for 20 ticks; `sound_entity item.trident.riptide_2` on the player; one
/// point of durability; no trident entity; the flag cleared when the spin ends.
#[test]
fn riptide_flags_pose_sound_no_entity() {
    let mut world = world();
    let mut body = Body::new(tool("minecraft:trident", &[("minecraft:riptide", 2)]));
    body.in_water = true;
    assert_eq!(body.start(&mut world), UseStart::Started);
    assert_eq!(body.state.use_state.take_flags_change(), Some(1));
    body.release_after(&mut world, 15);
    assert_eq!(body.state.use_state.take_flags_change(), Some(SPIN_FLAG));
    assert_eq!(body.state.spin_attack_ticks, RIPTIDE_TICKS);
    assert_eq!(
        outbox(&mut world),
        [Out::SoundOn(sound("minecraft:item.trident.riptide_2"), ID)]
    );
    assert!(records(&world).is_empty());
    assert_eq!(body.main.damage(), 1);
    assert!(!body.state.spin_attack_item.is_empty());
    for _ in 0..19 {
        assert_eq!(body.spin(&mut world, false), None);
        assert_eq!(body.state.use_state.living_flags(), SPIN_FLAG);
    }
    body.spin(&mut world, false);
    assert!(body.state.spin_attack_item.is_empty());
    assert_eq!(body.state.spin_attack_ticks, 0);
    assert_eq!(body.state.use_state.take_flags_change(), Some(0));
}

/// B36: Riptide needs water or rain to start and to release; a trident one point from
/// breaking is refused; a trident without Riptide always starts.
#[test]
fn riptide_needs_water_or_rain() {
    let riptide = tool("minecraft:trident", &[("minecraft:riptide", 1)]);
    let mut world = world();
    let mut body = Body::new(riptide.clone());
    assert_eq!(body.start(&mut world), UseStart::Refused);
    body.in_water = true;
    assert_eq!(body.start(&mut world), UseStart::Started);
    // Leaving the water before the release: nothing happens.
    body.in_water = false;
    body.release_after(&mut world, 20);
    assert!(outbox(&mut world).is_empty());
    assert_eq!(body.state.spin_attack_ticks, 0);

    // Rain under the open sky (plains), away from the chunk's edges (the biome zoom).
    let plains = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|biomes| biomes.id_of("minecraft:plains"))
        .unwrap();
    let mut rainy = self::world();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    rainy.put(BlockPos::new(8, 63, 8), grass);
    rainy.fill_biome(plains);
    rainy.context().environment.raining = true;
    let mut body = Body::new(riptide);
    body.feet = Vec3::new(8.5, 64.0, 8.5);
    assert_eq!(body.start(&mut rainy), UseStart::Started);
    body.release_after(&mut rainy, 20);
    assert_eq!(body.state.spin_attack_ticks, RIPTIDE_TICKS);

    let mut world = self::world();
    let mut worn = stack("minecraft:trident", 1);
    let max = worn.max_damage().unwrap();
    worn.set(ComponentType::DAMAGE, ComponentValue::Int(max - 1));
    let mut body = Body::new(worn);
    body.in_water = true;
    assert_eq!(body.start(&mut world), UseStart::Refused);
    let mut body = Body::new(stack("minecraft:trident", 1));
    assert_eq!(body.start(&mut world), UseStart::Started);
}

/// B36 (`checkAutoSpinAttack`): a spin returns the first living entity in the swept box, a
/// player or a mob, and ends on it with the flag left for the attack; out of reach it only
/// counts down.
#[test]
fn spin_attack_meets_living_entities() {
    for mob in [false, true] {
        let mut world = world();
        let target = if mob {
            EntityRef::Stored(world.add_mob("minecraft:zombie", Vec3::new(5.5, 64.0, 0.5)))
        } else {
            world.add_player(PlayerFacts::standing(2, Vec3::new(5.5, 64.0, 0.5)));
            EntityRef::Player(2)
        };
        let mut body = Body::new(ItemStack::EMPTY);
        body.state.spin_attack_ticks = RIPTIDE_TICKS;
        body.state.use_state.flags = SPIN_FLAG;
        assert_eq!(body.spin(&mut world, false), None);
        assert_eq!(body.state.spin_attack_ticks, RIPTIDE_TICKS - 1);

        // The box of the travel reaches it.
        body.feet = Vec3::new(5.0, 64.0, 0.5);
        assert_eq!(body.spin(&mut world, false), Some(target), "mob {mob}");
        assert_eq!(body.state.spin_attack_ticks, 0);
        assert_eq!(body.state.use_state.living_flags(), SPIN_FLAG);
        finish_spin(&mut body.state);
        assert_eq!(body.state.use_state.living_flags(), 0);
        // No spin: nothing.
        assert_eq!(body.spin(&mut world, false), None);
    }
}

/// A wall ends a spin that met nothing.
#[test]
fn spin_attack_ends_on_a_wall() {
    let mut world = world();
    let mut body = Body::new(ItemStack::EMPTY);
    body.state.spin_attack_ticks = RIPTIDE_TICKS;
    body.state.use_state.flags = SPIN_FLAG;
    assert_eq!(body.spin(&mut world, true), None);
    assert_eq!(body.state.spin_attack_ticks, 0);
    assert_eq!(body.state.use_state.living_flags(), 0);
}

/// Item-use boundary vibrations: a started shield use posts `item_interact_start` at the
/// player's feet and its release posts `item_interact_finish`; a spear (its use effects
/// disable interaction vibrations) posts neither. A consumable that runs to completion
/// posts start, then the eat event, then finish.
#[test]
fn item_use_boundary_vibrations() {
    use crate::interaction::consume;
    use crate::world::game_event::GameEvent;

    let mut world = world();
    world.listen(BlockPos::new(0, 64, 0), 16);

    let mut shield = Body::new(stack("minecraft:shield", 1));
    assert_eq!(shield.start(&mut world), UseStart::Started);
    let posts = world.take_game_events();
    assert_eq!(
        posts.iter().map(|post| post.event).collect::<Vec<_>>(),
        [GameEvent::ITEM_INTERACT_START]
    );
    assert_eq!(posts[0].origin, FEET);
    shield.release_after(&mut world, 1);
    let posts = world.take_game_events();
    assert_eq!(
        posts.iter().map(|post| post.event).collect::<Vec<_>>(),
        [GameEvent::ITEM_INTERACT_FINISH]
    );
    assert_eq!(posts[0].origin, FEET);

    let mut spear = Body::new(stack("minecraft:iron_spear", 1));
    assert_eq!(spear.start(&mut world), UseStart::Started);
    assert!(world.take_game_events().is_empty(), "a spear stays silent");
    spear.release_after(&mut world, 1);
    assert!(world.take_game_events().is_empty(), "a spear stays silent");

    // Sneaking: both boundary posts carry the stepping-carefully flag (the events are
    // in `#ignore_vibrations_sneaking`, so listeners do not hear a sneaking player).
    let mut sneak_shield = Body::new(stack("minecraft:shield", 1));
    sneak_shield.sneaking = true;
    assert_eq!(sneak_shield.start(&mut world), UseStart::Started);
    let posts = world.take_game_events();
    assert_eq!(
        posts.iter().map(|post| post.event).collect::<Vec<_>>(),
        [GameEvent::ITEM_INTERACT_START]
    );
    assert!(
        posts[0].context.source_flags.stepping_carefully,
        "the sneaking start is marked"
    );
    sneak_shield.release_after(&mut world, 1);
    let posts = world.take_game_events();
    assert_eq!(
        posts.iter().map(|post| post.event).collect::<Vec<_>>(),
        [GameEvent::ITEM_INTERACT_FINISH]
    );
    assert!(
        posts[0].context.source_flags.stepping_carefully,
        "the sneaking finish is marked"
    );

    let mut eater = Body::new(stack("minecraft:bread", 2));
    eater.state.food.food_level = 10;
    let held = eater.main.clone();
    let started = eater.run(&mut world, |state, _ctx| {
        consume::start_consuming(state, Hand::Main, &held, false)
    });
    assert_eq!(
        started.0,
        consume::ConsumeStart::Started(32),
        "bread starts its 32-tick use"
    );
    for _ in 0..32 {
        eater.use_tick(&mut world);
    }
    let posts = world.take_game_events();
    assert_eq!(
        posts.iter().map(|post| post.event).collect::<Vec<_>>(),
        [
            GameEvent::ITEM_INTERACT_START,
            // Paper's forced restart in `completeUsingItem` posts the start again.
            GameEvent::ITEM_INTERACT_START,
            GameEvent::EAT,
            GameEvent::ITEM_INTERACT_FINISH
        ]
    );
}

/// Consuming the last item of a stack posts no finish: the stack object the stop
/// vibrates on was emptied by the consumption (its components read as empty), in
/// survival; a remainder (the milk bucket's bucket) does not change that.
#[test]
fn last_consumable_posts_no_finish() {
    use crate::interaction::consume;
    use crate::world::game_event::GameEvent;

    let mut world = world();
    world.listen(BlockPos::new(0, 64, 0), 16);
    for (name, consumed) in [
        ("minecraft:bread", GameEvent::EAT),
        ("minecraft:milk_bucket", GameEvent::DRINK),
    ] {
        let mut eater = Body::new(stack(name, 1));
        eater.state.food.food_level = 10;
        let held = eater.main.clone();
        let started = eater.run(&mut world, |state, _ctx| {
            consume::start_consuming(state, Hand::Main, &held, false)
        });
        assert_eq!(
            started.0,
            consume::ConsumeStart::Started(32),
            "{name} starts its use"
        );
        for _ in 0..32 {
            eater.use_tick(&mut world);
        }
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.event).collect::<Vec<_>>(),
            [
                GameEvent::ITEM_INTERACT_START,
                GameEvent::ITEM_INTERACT_START,
                consumed
            ],
            "{name}: the forced restart posts, the emptied stack posts no finish"
        );
        world.context().events.drain().for_each(drop);
    }
}

/// `FishingRodItem.use`: a cast posts `item_interact_start` only when the rod's
/// `use_effects.interact_vibrations` allows it.
#[test]
fn fishing_cast_vibration_follows_use_effects() {
    use crate::world::game_event::GameEvent;

    let mut world = world();
    world.listen(BlockPos::new(0, 64, 0), 16);
    let mut rod = stack("minecraft:fishing_rod", 1);
    use_in_air(
        &mut world,
        GameMode::Survival,
        &mut rod,
        ShooterMotion::default(),
    );
    assert!(
        world
            .take_game_events()
            .iter()
            .any(|post| post.event == GameEvent::ITEM_INTERACT_START)
    );

    let mut world = self::world();
    world.listen(BlockPos::new(0, 64, 0), 16);
    let mut rod = stack("minecraft:fishing_rod", 1);
    let mut effects = match rod.get(ComponentType::USE_EFFECTS) {
        Some(ComponentValue::UseEffects(effects)) => (**effects).clone(),
        other => panic!("{other:?}"),
    };
    effects.interact_vibrations = false;
    rod.set(
        ComponentType::USE_EFFECTS,
        ComponentValue::UseEffects(std::sync::Arc::new(effects)),
    );
    use_in_air(
        &mut world,
        GameMode::Survival,
        &mut rod,
        ShooterMotion::default(),
    );
    assert!(
        !world
            .take_game_events()
            .iter()
            .any(|post| post.event == GameEvent::ITEM_INTERACT_START)
    );
}
