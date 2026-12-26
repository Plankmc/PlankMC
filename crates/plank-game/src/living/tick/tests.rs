//! The player living tick (M10 design D24 living side, D25, D33): order, cadences, falls and
//! the `set_health` sentinels. The damage pipeline is LS's; these tests read the hurts the tick
//! asked for from its report.

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, GameMode, Vec3};

use super::*;
use crate::living::{Abilities, LivingEvents};
use crate::world::memory::MemoryWorld;
use crate::world::{Environment, PlayerFacts};

const ID: i32 = 7;

struct Ctx<'a> {
    world: &'a mut MemoryWorld,
    equipment: Vec<ItemStack>,
    abilities: Abilities,
    events: LivingEvents,
    spectator: bool,
    known_movement: Vec3,
}

impl LivingCtx for Ctx<'_> {
    fn entity_id(&self) -> i32 {
        ID
    }

    fn world(&mut self) -> &mut dyn BlockWorld {
        self.world
    }

    fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
        let index = EQUIPMENT_ORDER.iter().position(|s| *s == slot).unwrap();
        &self.equipment[index]
    }

    fn abilities(&self) -> Abilities {
        self.abilities
    }

    fn is_spectator(&self) -> bool {
        self.spectator
    }

    fn events(&mut self) -> &mut LivingEvents {
        &mut self.events
    }

    fn known_movement(&self) -> Vec3 {
        self.known_movement
    }
}

struct Rig {
    world: MemoryWorld,
    state: LivingState,
    body: PlayerBody,
    equipment: Vec<ItemStack>,
    abilities: Abilities,
    input: TickInput,
    known_movement: Vec3,
}

impl Rig {
    fn new(feet: Vec3) -> Self {
        let mut world = MemoryWorld::new();
        world.add_player(PlayerFacts::standing(ID, feet));
        Self {
            world,
            state: LivingState::new_player(),
            body: PlayerBody::new_player(),
            equipment: vec![ItemStack::EMPTY; EQUIPMENT_ORDER.len()],
            abilities: Abilities::default(),
            input: TickInput::standing(feet),
            known_movement: Vec3::ZERO,
        }
    }

    /// One entity phase tick plus one player tick.
    fn tick(&mut self) -> (TickReport, Vec<LivingEvent>) {
        common_tick(&mut self.state);
        common_tick_body(&mut self.body);
        let mut ctx = Ctx {
            world: &mut self.world,
            equipment: self.equipment.clone(),
            abilities: self.abilities,
            events: LivingEvents::new(),
            spectator: self.input.game_mode == GameMode::Spectator,
            known_movement: self.known_movement,
        };
        let report = player_tick(&mut self.state, &mut self.body, &mut ctx, &self.input);
        (report, ctx.events.take())
    }

    fn hurts(&mut self, ticks: usize) -> Vec<(i32, String, f32)> {
        let mut out = Vec::new();
        for _ in 0..ticks {
            let (report, _) = self.tick();
            for hurt in report.hurts {
                out.push((self.body.tick_count, hurt.kind, hurt.amount));
            }
        }
        out
    }
}

/// Water (or air) in the player's column, feet to above the head.
fn flood(rig: &mut Rig, water: bool) {
    let state = if water {
        state_of("minecraft:water")
    } else {
        0
    };
    for y in 0..3 {
        rig.world.put(BlockPos::new(0, y, 0), state);
    }
}

fn state_of(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

fn stack(name: &str) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).unwrap(), 1)
}

/// `LivingEntity.baseTick`: `lastHurtByMob` is forgotten 100 ticks after its stamp
/// (still there at exactly 100).
#[test]
fn last_hurt_by_mob_expires_after_100_ticks() {
    let mut rig = Rig::new(Vec3::new(0.5, 0.0, 0.5));
    rig.state.last_hurt_by_mob = Some((EntityRef::Player(ID), 0));
    rig.world.set_game_time(100);
    rig.tick();
    assert!(
        rig.state.last_hurt_by_mob.is_some(),
        "100 ticks: still remembered"
    );
    rig.world.set_game_time(101);
    rig.tick();
    assert_eq!(rig.state.last_hurt_by_mob, None);
}

#[test]
fn living_tick_order() {
    let mut rig = Rig::new(Vec3::new(0.5, 0.0, 0.5));
    let environment = Environment {
        difficulty: 0,
        ..Environment::default()
    };
    rig.world.set_environment(environment);
    // Tick 20: the combat recheck runs; the first tick runs the location hook.
    rig.body.tick_count = 19;
    let (report, _) = rig.tick();
    assert_eq!(
        report.steps,
        [
            TickStep::EnchantTick,
            TickStep::Burning,
            TickStep::Void,
            TickStep::Suffocation,
            TickStep::Air,
            TickStep::LocationChanged,
            TickStep::HurtTime,
            TickStep::Effects,
            TickStep::UseItem,
            TickStep::EquipmentChanges,
            TickStep::CombatRecheck,
            TickStep::PeacefulRegeneration,
            TickStep::FallResets,
            TickStep::BlockEffects,
            TickStep::Freezing,
            TickStep::Pushing,
            TickStep::DirtyAttributes,
            TickStep::TurtleHelmet,
            TickStep::Cooldowns,
            TickStep::Food,
        ]
    );
    // Standing still in the same block: no location hook, no recheck off the 20-tick phase.
    let (report, _) = rig.tick();
    assert!(!report.steps.contains(&TickStep::LocationChanged));
    assert!(!report.steps.contains(&TickStep::CombatRecheck));
}

#[test]
fn common_tick_counts_down_the_cooldown_and_up_the_tick_count() {
    let mut state = LivingState::new_player();
    let mut body = PlayerBody::new_player();
    state.damage_cooldown = 2;
    state.invulnerable_time = 1;
    common_tick(&mut state);
    common_tick(&mut state);
    common_tick(&mut state);
    assert_eq!(state.damage_cooldown, 0);
    assert_eq!(state.invulnerable_time, 0);
    common_tick_body(&mut body);
    assert_eq!(body.tick_count, 1);
}

/// A wither rose spares a player who is invulnerable after a hurt.
#[test]
fn a_wither_rose_spares_a_temporarily_invulnerable_player() {
    let wither = crate::living::effects::behaviour::effect_id("minecraft:wither");
    for (invulnerable_time, withered) in [(0, true), (10, false)] {
        let mut rig = Rig::new(Vec3::new(0.5, 0.0, 0.5));
        rig.world
            .put(BlockPos::new(0, 0, 0), state_of("minecraft:wither_rose"));
        rig.state.invulnerable_time = invulnerable_time;
        rig.tick();
        let has = rig.state.effects.has(wither);
        assert_eq!(has, withered, "{invulnerable_time}");
    }
}

#[test]
fn burning_every_20() {
    let mut rig = Rig::new(Vec3::new(0.5, 0.0, 0.5));
    rig.state.fire_ticks = 41;
    let hurts = rig.hurts(45);
    // Fire ticks 40 and 20 hurt (`% 20 == 0`), each `on_fire` 1.0.
    assert_eq!(
        hurts,
        [
            (2, "minecraft:on_fire".to_owned(), 1.0),
            (22, "minecraft:on_fire".to_owned(), 1.0),
        ]
    );
    // Burnt out: the contact pass puts the fire ticks back to the player's −20.
    assert!(rig.state.fire_ticks <= 0);
    assert!(!is_on_fire(&rig.state));
    // In lava the burning tick does not hurt (lava hurts on its own).
    let mut rig = Rig::new(Vec3::new(0.5, 0.0, 0.5));
    rig.state.fire_ticks = 20;
    rig.world
        .put(BlockPos::new(0, 0, 0), state_of("minecraft:lava"));
    rig.state.fall_distance = 8.0;
    rig.body.tick_count = 5;
    let hurts = rig.hurts(1);
    assert!(hurts.iter().all(|(_, kind, _)| kind != "minecraft:on_fire"));
    assert!(rig.state.fall_distance <= 4.0);
}

#[test]
fn suffocation_eye_box() {
    let feet = Vec3::new(0.5, 0.0, 0.5);
    let mut rig = Rig::new(feet);
    rig.world
        .put(BlockPos::new(0, 1, 0), state_of("minecraft:sand"));
    assert_eq!(
        rig.hurts(2),
        [
            (1, "minecraft:in_wall".to_owned(), 1.0),
            (2, "minecraft:in_wall".to_owned(), 1.0),
        ]
    );
    // Glass does not suffocate.
    let mut rig = Rig::new(feet);
    rig.world
        .put(BlockPos::new(0, 1, 0), state_of("minecraft:glass"));
    assert!(rig.hurts(2).is_empty());
    // The eye box is 0.48 wide: sand in the next block reaches it from 0.25 away, not from
    // 0.3 (at x = 0.75 the box ends at 0.99; at 0.78 it reaches 1.02).
    let mut rig = Rig::new(Vec3::new(0.75, 0.0, 0.5));
    rig.world
        .put(BlockPos::new(1, 1, 0), state_of("minecraft:sand"));
    assert!(rig.hurts(1).is_empty());
    let mut rig = Rig::new(Vec3::new(0.78, 0.0, 0.5));
    rig.world
        .put(BlockPos::new(1, 1, 0), state_of("minecraft:sand"));
    assert_eq!(rig.hurts(1).len(), 1);
    // Spectators never suffocate.
    let mut rig = Rig::new(feet);
    rig.world
        .put(BlockPos::new(0, 1, 0), state_of("minecraft:sand"));
    rig.input.game_mode = GameMode::Spectator;
    assert!(rig.hurts(1).is_empty());
}

/// `Entity.isInWall` probes with 0.8 × the entity's current width, so a wider (scaled)
/// player suffocates where the normal-width probe misses.
#[test]
fn the_suffocation_probe_uses_the_scaled_width() {
    let feet = Vec3::new(0.55, 0.0, 0.5);
    let mut rig = Rig::new(feet);
    // Twice the normal width: the 0.96-wide probe reaches the wall at x = 1.
    rig.input.bounding_box = [
        feet.x - 0.6,
        feet.y,
        feet.z - 0.6,
        feet.x + 0.6,
        feet.y + 1.8,
        feet.z + 0.6,
    ];
    rig.world
        .put(BlockPos::new(1, 1, 0), state_of("minecraft:sand"));
    assert_eq!(rig.hurts(1).len(), 1);
    // The normal width does not reach it.
    let mut rig = Rig::new(feet);
    rig.world
        .put(BlockPos::new(1, 1, 0), state_of("minecraft:sand"));
    assert!(rig.hurts(1).is_empty());
}

#[test]
fn air_and_drowning_cadence() {
    let mut rig = Rig::new(Vec3::new(0.5, 0.0, 0.5));
    flood(&mut rig, true);
    let mut drowns = Vec::new();
    let mut events_67 = 0;
    for _ in 0..360 {
        let (report, events) = rig.tick();
        if report.hurts.iter().any(|h| h.kind == "minecraft:drown") {
            drowns.push(rig.body.tick_count);
            assert!(
                report
                    .hurts
                    .iter()
                    .any(|h| h.kind == "minecraft:drown" && h.amount == 2.0)
            );
            assert_eq!(rig.state.air, 0);
        }
        events_67 += events
            .iter()
            .filter(|e| **e == LivingEvent::EntityEvent(67))
            .count();
        if rig.body.tick_count == 300 {
            assert_eq!(rig.state.air, 0);
        }
    }
    // 300 ticks to empty, 20 more to −20; then every 20 ticks.
    assert_eq!(drowns, [320, 340, 360]);
    assert_eq!(events_67, 3);
    // Out of the water: +4 per tick up to 300.
    flood(&mut rig, false);
    rig.tick();
    assert_eq!(rig.state.air, 4);
    for _ in 0..80 {
        rig.tick();
    }
    assert_eq!(rig.state.air, MAX_AIR);
    // Water breathing through the abilities' invulnerability: no air lost.
    let mut rig = Rig::new(Vec3::new(0.5, 0.0, 0.5));
    flood(&mut rig, true);
    rig.abilities.invulnerable = true;
    rig.tick();
    assert_eq!(rig.state.air, MAX_AIR);
}

#[test]
fn oxygen_bonus_skip() {
    let mut rig = Rig::new(Vec3::new(0.5, 0.0, 0.5));
    flood(&mut rig, true);
    rig.state.attributes.set_base("minecraft:oxygen_bonus", 3.0);
    rig.world.context().entity_random = JavaRandom::new(42);
    let mut model = JavaRandom::new(42);
    let mut expected = MAX_AIR;
    for _ in 0..50 {
        if model.next_int(4) == 0 {
            expected -= 1;
        }
        rig.tick();
        assert_eq!(rig.state.air, expected);
    }
    // Most draws skip the decrement (3 in 4).
    assert!(expected > MAX_AIR - 25);
}

#[test]
fn void_damage_bypasses_creative() {
    // The overworld's floor is −64: below −128 the void hurts, in creative too (the pipeline's
    // `bypasses_invulnerability` and its 10-tick cooldown decide the rest).
    let mut rig = Rig::new(Vec3::new(0.5, -130.0, 0.5));
    rig.input.game_mode = GameMode::Creative;
    rig.abilities.invulnerable = true;
    let hurts = rig.hurts(3);
    assert_eq!(hurts.len(), 3);
    assert!(
        hurts
            .iter()
            .all(|(_, kind, amount)| kind == "minecraft:out_of_world" && *amount == 4.0)
    );
    let mut rig = Rig::new(Vec3::new(0.5, -128.0, 0.5));
    assert!(rig.hurts(1).is_empty());
}

/// Paper's `environment.nether-ceiling-void-damage-height` (disabled by default): in the
/// nether at or above the height the void hurt lands on a non-invulnerable player, and
/// only there (an invulnerable player is exempt from the ceiling branch alone).
/// The border hurt of `LivingEntity.baseTick` (official 26.3 and 26.4, players only):
/// outside the box, past the safe zone, `max(1, floor(-distance * damagePerBlock))` with
/// the default border (29,999,984 half-size, safe zone 5, 0.2 per block).
#[test]
fn border_damage_matches_the_official_formula() {
    let world = MemoryWorld::new();
    let damage_at = |x: f64| {
        let feet = Vec3::new(x, 64.0, 0.5);
        let aabb = [x - 0.3, 64.0, 0.2, x + 0.3, 65.8, 0.8];
        border_damage(&world, feet, &aabb)
    };
    // 116 blocks past the east side: -(−116 + 5) * 0.2 = 22.2, floored to 22.
    assert_eq!(damage_at(30_000_100.0), Some(22.0));
    // Inside the safe zone past the side (3 blocks out, 5 safe): nothing.
    assert_eq!(damage_at(29_999_987.0), None);
    // Comfortably inside: nothing.
    assert_eq!(damage_at(0.5), None);
}

#[test]
fn nether_ceiling_void_damage() {
    let rig_at = |y: f64, invulnerable: bool| {
        let mut rig = Rig::new(Vec3::new(0.5, y, 0.5));
        rig.world.context().environment.dimension = "minecraft:the_nether";
        rig.world
            .context()
            .environment
            .nether_ceiling_void_damage_height = Some(128);
        rig.abilities.invulnerable = invulnerable;
        rig.hurts(1)
    };
    let hurts = rig_at(130.0, false);
    assert!(
        hurts
            .iter()
            .any(|(_, kind, amount)| kind == "minecraft:out_of_world" && *amount == 4.0),
        "{hurts:?}"
    );
    assert!(
        rig_at(130.0, true).is_empty(),
        "invulnerable players skip the ceiling"
    );
    assert!(
        rig_at(127.0, false).is_empty(),
        "below the height nothing lands"
    );
    // Outside the nether the setting does nothing.
    let mut rig = Rig::new(Vec3::new(0.5, 130.0, 0.5));
    rig.world
        .context()
        .environment
        .nether_ceiling_void_damage_height = Some(128);
    assert!(rig.hurts(1).is_empty());
}

#[test]
fn freezing_140_and_40() {
    let feet = Vec3::new(0.5, 0.0, 0.5);
    let mut rig = Rig::new(feet);
    rig.world
        .put(BlockPos::new(0, 0, 0), state_of("minecraft:powder_snow"));
    rig.world
        .put(BlockPos::new(0, -1, 0), state_of("minecraft:stone"));
    let mut freezes = Vec::new();
    for tick in 1..=240 {
        let (report, _) = rig.tick();
        assert_eq!(rig.state.ticks_frozen, tick.min(140));
        // The slowdown follows the frozen ticks (−0.000357 per tick).
        let modifier = rig
            .state
            .attributes
            .modifier(names::MOVEMENT_SPEED, POWDER_SNOW_MODIFIER_ID)
            .unwrap();
        assert_eq!(modifier.amount, powder_snow_modifier(tick.min(140)).amount);
        if report.hurts.iter().any(|h| h.kind == "minecraft:freeze") {
            freezes.push(rig.body.tick_count);
        }
    }
    assert!((powder_snow_modifier(1).amount + 0.000_357).abs() < 1e-6);
    // Fully frozen from tick 140: the hurt lands on the 40-tick phase of the tick count.
    assert_eq!(freezes, [160, 200, 240]);
    // Out of the snow: −2 per tick, the modifier follows while frozen and leaves at 0.
    rig.world.put(BlockPos::new(0, 0, 0), 0);
    rig.tick();
    assert_eq!(rig.state.ticks_frozen, 138);
    for _ in 0..69 {
        rig.tick();
    }
    assert_eq!(rig.state.ticks_frozen, 0);
    assert!(
        !rig.state
            .attributes
            .has_modifier(names::MOVEMENT_SPEED, POWDER_SNOW_MODIFIER_ID)
    );
    // Leather boots: no frozen ticks.
    let mut rig = Rig::new(feet);
    rig.world
        .put(BlockPos::new(0, 0, 0), state_of("minecraft:powder_snow"));
    let feet_index = EQUIPMENT_ORDER
        .iter()
        .position(|s| *s == EquipmentSlot::Feet)
        .unwrap();
    rig.equipment[feet_index] = stack("minecraft:leather_boots");
    for _ in 0..10 {
        rig.tick();
    }
    assert_eq!(rig.state.ticks_frozen, 0);
}

#[test]
fn players_push_players_max_8() {
    let feet = Vec3::new(0.0, 0.0, 0.0);
    let me = TickInput::standing(feet);
    let others: Vec<(i32, Aabb)> = (0..10)
        .map(|i| {
            let x = 0.1 + f64::from(i) * 0.01;
            (
                100 + i,
                TickInput::standing(Vec3::new(x, 0.0, 0.0)).bounding_box,
            )
        })
        .collect();
    let pushes = push_entities(feet, &me.bounding_box, &others);
    assert_eq!(pushes.len(), MAX_ENTITY_COLLISIONS);
    assert_eq!(pushes[0].0, 100);
    // `Entity.push`: 0.1 apart → sqrt → scale capped at 1, × 0.05 laterally.
    let push = push_share(feet, Vec3::new(0.1, 0.0, 0.0)).unwrap();
    let d = 0.1_f64.sqrt();
    assert_eq!(push.x, 0.1 / d * 1.0 * f64::from(0.05_f32));
    assert_eq!(push.y, 0.0);
    // Far apart (4 blocks): the scale is 1 / sqrt(4).
    let far = push_share(feet, Vec3::new(4.0, 0.0, 0.0)).unwrap();
    assert_eq!(far.x, 4.0 / 2.0 * 0.5 * f64::from(0.05_f32));
    // Closer than 0.01 on both axes: no push.
    assert!(push_share(feet, Vec3::new(0.005, 0.0, 0.005)).is_none());
    // A player not touching is not pushed.
    let apart = [(
        1,
        TickInput::standing(Vec3::new(2.0, 0.0, 0.0)).bounding_box,
    )];
    assert!(push_entities(feet, &me.bounding_box, &apart).is_empty());
}

#[test]
fn no_player_cramming_damage() {
    let feet = Vec3::new(0.5, 0.0, 0.5);
    let mut rig = Rig::new(feet);
    rig.input.others = (0..30)
        .map(|i| (100 + i, TickInput::standing(feet).bounding_box))
        .collect();
    let (report, _) = rig.tick();
    assert!(report.hurts.is_empty());
    // Everyone sits on the same spot: nobody is pushed either (closer than 0.01).
    assert!(report.pushes.is_empty());
}

#[test]
fn fall_damage_epsilon_counts_a_four_block_fall_that_sums_just_short() {
    // The client predicts damage with `distance + 1e-6 - safe`; so must the server.
    assert_eq!(fall_damage(&FallDamage::plain(3.999_999_5), 3.0, 1.0), 1);
    assert_eq!(fall_damage(&FallDamage::plain(3.999_998), 3.0, 1.0), 0);
    assert_eq!(fall_damage(&FallDamage::plain(3.0), 3.0, 1.0), 0);
}

#[test]
fn fall_damage_per_s13() {
    // Onto stone (safe 3, multiplier 1): 3 / 4 / 10 / 23.5 → 0 / 1 / 7 / 20 (floor).
    for (distance, damage) in [(3.0, 0), (4.0, 1), (10.0, 7), (23.5, 20)] {
        assert_eq!(
            fall_damage(&FallDamage::plain(distance), 3.0, 1.0),
            damage,
            "{distance}"
        );
    }
    // Three −1 moves in the air, then a −1 landing move: the landing delta counts (4 → 1).
    let mut distance = 0.0;
    for _ in 0..3 {
        let FallCheck::Falling(next) = check_fall(distance, -1.0, false, false, false, 1.0) else {
            panic!("no landing in the air");
        };
        distance = next;
    }
    assert_eq!(
        check_fall(distance, -1.0, true, false, false, 1.0),
        FallCheck::Landed(4.0)
    );
    // Moving up keeps the distance; water, flying and slow falling reset it.
    assert_eq!(
        check_fall(2.0, 0.5, false, false, false, 1.0),
        FallCheck::Falling(2.0)
    );
    assert_eq!(
        check_fall(5.0, -1.0, false, true, false, 1.0),
        FallCheck::Falling(0.0)
    );
    assert_eq!(
        check_fall(5.0, -1.0, true, false, true, 1.0),
        FallCheck::Falling(0.0)
    );
    // Landing without a fall asks nothing.
    assert_eq!(
        check_fall(0.0, 0.0, true, false, false, 1.0),
        FallCheck::Falling(0.0)
    );
    // `fall_damage false` and creative refuse in the pipeline; the sound follows the damage.
    assert_eq!(fall_sound(4), "minecraft:entity.player.small_fall");
    assert_eq!(fall_sound(5), "minecraft:entity.player.big_fall");
}

/// The fall distance accumulates each downward delta as a float in 26.3 but as the double
/// itself in 26.4: twenty 0.1-block steps sum to slightly more than 2.0 through the float
/// cast and to 2.0 (within double addition error) without it.
#[test]
fn fall_distance_accumulation_precision_by_version() {
    use plank_data::GameVersion;

    for (version, over_two) in [(GameVersion::V26_3, true), (GameVersion::V26_4, false)] {
        plank_data::game_data::with_version(version, || {
            let mut distance = 0.0;
            for _ in 0..20 {
                let FallCheck::Falling(next) = check_fall(distance, -0.1, false, false, false, 1.0)
                else {
                    panic!("no landing in the air");
                };
                distance = next;
            }
            assert_eq!(
                distance > 2.000_000_02,
                over_two,
                "{version:?}: distance {distance}"
            );
            assert!(distance < 2.000_000_1, "{version:?}: distance {distance}");
        });
    }
}

#[test]
fn fall_on_multipliers() {
    let at = |distance: f64, multiplier: f32| FallDamage {
        distance,
        multiplier,
        kind: "minecraft:fall",
        called: true,
    };
    // Hay and honey: × 0.2 damage (10 → 1, 23.5 → 4).
    assert_eq!(fall_damage(&at(10.0, 0.2), 3.0, 1.0), 1);
    assert_eq!(fall_damage(&at(23.5, 0.2), 3.0, 1.0), 4);
    // Beds: half the distance (10 → 2, 23.5 → 8).
    assert_eq!(fall_damage(&at(5.0, 1.0), 3.0, 1.0), 2);
    assert_eq!(fall_damage(&at(11.75, 1.0), 3.0, 1.0), 8);
    // Pointed dripstone: + 2.5 and × 2 (3 → 5, 4 → 7, 10 → 19).
    for (fall, damage) in [(3.0, 5), (4.0, 7), (10.0, 19)] {
        assert_eq!(fall_damage(&at(fall + 2.5, 2.0), 3.0, 1.0), damage);
    }
    // Slime (not sneaking), water and powder snow: nothing.
    assert_eq!(fall_damage(&at(23.5, 0.0), 3.0, 1.0), 0);
    // The attribute multiplier scales inside the floor.
    assert_eq!(fall_damage(&at(10.0, 1.0), 3.0, 0.5), 3);
}

#[test]
fn movement_exhaustion_per_move() {
    let sprint = MoveKind {
        on_ground: true,
        sprinting: true,
        ..MoveKind::default()
    };
    // Sprinting 0.28 blocks: 28 cm × 0.1 × 0.01.
    let delta = Vec3::new(0.28, 0.0, 0.0);
    assert_eq!(super::movement_exhaustion(delta, sprint), 0.1 * 28.0 * 0.01);
    // Walking costs nothing; under water the whole move counts.
    assert_eq!(super::movement_exhaustion(delta, MoveKind::default()), 0.0);
    let under = MoveKind {
        eyes_in_water: true,
        ..MoveKind::default()
    };
    assert_eq!(
        super::movement_exhaustion(Vec3::new(0.3, -0.4, 0.0), under),
        0.01 * 50.0 * 0.01
    );
    // On water only the lateral part.
    let on_water = MoveKind {
        in_water: true,
        ..MoveKind::default()
    };
    assert_eq!(
        super::movement_exhaustion(Vec3::new(0.3, -0.4, 0.0), on_water),
        0.01 * 30.0 * 0.01
    );
    let flying = MoveKind {
        flying: true,
        ..sprint
    };
    assert_eq!(super::movement_exhaustion(delta, flying), 0.0);
    // On a climbable the ground branch never runs: no sprint exhaustion.
    let climbable = MoveKind {
        climbable: true,
        ..sprint
    };
    assert_eq!(super::movement_exhaustion(delta, climbable), 0.0);
    assert_eq!(jump_exhaustion(false), 0.05);
    assert_eq!(jump_exhaustion(true), 0.2);
}

/// Breath of the Nautilus counts as water breathing (`MobEffectUtil.hasWaterBreathing`
/// in both versions): a player with it underwater neither loses air nor refills it
/// (Breath of the Nautilus alone does not refill).
#[test]
fn breath_of_the_nautilus_keeps_a_players_air_underwater() {
    let mut rig = Rig::new(Vec3::new(0.5, 0.0, 0.5));
    flood(&mut rig, true);
    rig.state.air = 100;
    let effect = effect_id("minecraft:breath_of_the_nautilus").unwrap();
    rig.state
        .effects
        .add(MobEffectInstance::new(effect, 600, 0));
    rig.tick();
    assert_eq!(rig.state.air, 100, "no drowning loss, no refill");
    rig.tick();
    assert_eq!(rig.state.air, 100);
}

/// Water Breathing and Conduit Power refill the player's air by 4 per tick underwater
/// (`shouldEffectsRefillAirsupply` in both versions), Breath of the Nautilus with one
/// of them included.
#[test]
fn water_breathing_and_conduit_power_refill_air_underwater() {
    for names in [
        &["minecraft:water_breathing"][..],
        &["minecraft:conduit_power"][..],
        &[
            "minecraft:breath_of_the_nautilus",
            "minecraft:water_breathing",
        ][..],
    ] {
        let mut rig = Rig::new(Vec3::new(0.5, 0.0, 0.5));
        flood(&mut rig, true);
        rig.state.air = 100;
        for name in names {
            let effect = effect_id(name).unwrap();
            rig.state
                .effects
                .add(MobEffectInstance::new(effect, 600, 0));
        }
        rig.tick();
        assert_eq!(rig.state.air, 104, "{names:?} refills");
    }
}

#[test]
fn set_health_sentinels_and_changes() {
    let mut sync = HealthSync::new();
    let mut state = LivingState::new_player();
    // The sentinels force one send after a join.
    assert_eq!(sync.check(&state), Some((20.0, 20, 5.0)));
    assert_eq!(sync.check(&state), None);
    state.health = 17.0;
    assert_eq!(sync.check(&state), Some((17.0, 20, 5.0)));
    // A saturation drop alone sends nothing until it reaches 0.
    state.food.saturation = 3.0;
    assert_eq!(sync.check(&state), None);
    state.food.saturation = 0.0;
    assert_eq!(sync.check(&state), Some((17.0, 20, 0.0)));
    state.food.food_level = 19;
    assert_eq!(sync.check(&state), Some((17.0, 19, 0.0)));
    // A respawn restarts the sentinels.
    sync = HealthSync::new();
    assert!(sync.check(&state).is_some());
}

#[test]
fn health_clamped_to_a_lower_maximum() {
    let mut rig = Rig::new(Vec3::new(0.5, 0.0, 0.5));
    rig.tick();
    rig.state.attributes.set_base(names::MAX_HEALTH, 10.0);
    let (_, events) = rig.tick();
    assert_eq!(rig.state.health, 10.0);
    assert!(events.contains(&LivingEvent::HealthChanged));
}

/// 26.4's freezing effect freezes through `freezeForTicks`, which asks `canFreeze`:
/// a spectator's is false, so the effect adds nothing (only the −2 melt runs).
#[test]
fn the_freezing_effect_does_not_freeze_a_spectator() {
    use plank_data::{GameVersion, game_data};

    game_data::with_version(GameVersion::V26_4, || {
        let mut rig = Rig::new(Vec3::new(0.5, 0.0, 0.5));
        rig.input.game_mode = GameMode::Spectator;
        rig.state.ticks_frozen = 5;
        let freezing = effect_id("minecraft:freezing").unwrap();
        rig.state
            .effects
            .add(MobEffectInstance::new(freezing, 600, 0));
        rig.tick();
        assert_eq!(rig.state.ticks_frozen, 3, "only the melt");
    });
}

/// MV-B2: 26.4 drops the non-air support gate of the frozen speed penalty; 26.3 keeps it.
#[test]
fn mv_b2_frozen_speed_penalty_needs_no_support_in_26_4() {
    use plank_data::{GameVersion, game_data};

    assert!(!super::applies_frozen_speed_penalty(true, 5), "26.3");
    assert!(super::applies_frozen_speed_penalty(false, 5));
    assert!(!super::applies_frozen_speed_penalty(true, 0));
    game_data::with_version(GameVersion::V26_4, || {
        assert!(super::applies_frozen_speed_penalty(true, 5));
        assert!(super::applies_frozen_speed_penalty(false, 5));
        assert!(!super::applies_frozen_speed_penalty(true, 0));
    });
}

/// The stats `RecordingFallStatsIgnoringOtherAwards` records: `(player, stat, amount)` rows
/// behind a lock.
type FallStats = std::sync::Arc<std::sync::Mutex<Vec<(i32, &'static str, i32)>>>;

/// An award sink recording the stats the fall rule awards and ignoring every other award
/// method on purpose, written out one by one.
#[derive(Debug, Default)]
struct RecordingFallStatsIgnoringOtherAwards {
    stats: FallStats,
}

impl crate::award::AwardSink for RecordingFallStatsIgnoringOtherAwards {
    fn award_stat(&mut self, player: i32, stat: &'static str, amount: i32) {
        if let Ok(mut stats) = self.stats.lock() {
            stats.push((player, stat, amount));
        }
    }

    fn award(&mut self, _player: i32, _kind: crate::stat::StatKind, _value: &str, _amount: i32) {}

    fn trigger(&mut self, _player: i32, _trigger: &'static str) {}

    fn placed_block(&mut self, _player: i32, _pos: BlockPos, _state: u16) {}

    fn item_used_on_block(&mut self, _player: i32, _pos: BlockPos, _state: u16, _item: &ItemStack) {
    }

    fn consume_item(&mut self, _player: i32, _item: &ItemStack) {}

    fn trigger_item(&mut self, _player: i32, _trigger: &'static str, _item: &ItemStack) {}

    fn trigger_entity(&mut self, _player: i32, _trigger: &'static str, _entity_type: &str) {}

    fn trigger_loot(&mut self, _player: i32, _loot_table: &str) {}

    fn trigger_beacon(&mut self, _player: i32, _level: i32) {}

    fn bred_animals(&mut self, _player: i32, _child: Option<&str>, _parent: &str, _partner: &str) {}

    fn tamed_animal(&mut self, _player: i32, _animal: &crate::award::EntityFact) {}

    fn villager_trade(&mut self, _player: i32) {}

    fn trigger_facts(
        &mut self,
        _player: i32,
        _trigger: &'static str,
        _facts: crate::award::TriggerFacts,
    ) {
    }
}

/// R4: `Player.causeFallDamage` refuses everything with `mayfly`: no statistic, no sound, no
/// hurt.
#[test]
fn mv_b2_a_player_fall_with_may_fly_does_nothing() {
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, -1, 0), state_of("minecraft:stone"));
    let awards = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    world.context().award = Box::new(RecordingFallStatsIgnoringOtherAwards {
        stats: awards.clone(),
    });
    let mut state = LivingState::new_player();
    let mut ctx = Ctx {
        world: &mut world,
        equipment: vec![ItemStack::EMPTY; EQUIPMENT_ORDER.len()],
        abilities: Abilities {
            may_fly: true,
            ..Abilities::default()
        },
        events: LivingEvents::new(),
        spectator: false,
        known_movement: Vec3::ZERO,
    };
    let mut fall = FallDamage::plain(9.0);
    assert_eq!(
        cause_player_fall(&mut state, &mut ctx, &mut fall, 0.0),
        (0, false)
    );
    assert_eq!(state.health, 20.0);
    assert!(ctx.events.take().is_empty());
    assert!(awards.lock().is_ok_and(|stats| stats.is_empty()));
}

/// R4: the fall statistic is the fall distance before the impulse, in centimetres, from 2.0.
#[test]
fn mv_b2_a_player_fall_awards_the_fall_statistic() {
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, -1, 0), state_of("minecraft:stone"));
    let awards = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    world.context().award = Box::new(RecordingFallStatsIgnoringOtherAwards {
        stats: awards.clone(),
    });
    let mut state = LivingState::new_player();
    let mut ctx = Ctx {
        world: &mut world,
        equipment: vec![ItemStack::EMPTY; EQUIPMENT_ORDER.len()],
        abilities: Abilities::default(),
        events: LivingEvents::new(),
        spectator: false,
        known_movement: Vec3::ZERO,
    };
    let mut fall = FallDamage::plain(9.0);
    assert_eq!(cause_player_fall(&mut state, &mut ctx, &mut fall, 0.0).0, 6);
    // The fall distance stat, and the damage-taken stat for the 6 damage the fall dealt.
    assert_eq!(
        awards
            .lock()
            .map_or_else(|_| Vec::new(), |stats| stats.clone()),
        [
            (ID, crate::award::stat::FALL_ONE_CM, 900),
            (ID, crate::award::stat::DAMAGE_TAKEN, 60),
        ]
    );
    // Below 2.0 there is no fall-distance statistic (and no damage to take): the
    // count stays at the first fall's two entries.
    let mut ctx = Ctx {
        world: &mut world,
        equipment: vec![ItemStack::EMPTY; EQUIPMENT_ORDER.len()],
        abilities: Abilities::default(),
        events: LivingEvents::new(),
        spectator: false,
        known_movement: Vec3::ZERO,
    };
    let mut fall = FallDamage::plain(1.9);
    let _ = cause_player_fall(&mut state, &mut ctx, &mut fall, 0.0);
    assert_eq!(awards.lock().map_or(0, |stats| stats.len()), 2);
}

/// A refused hurt (`fall_damage false` or the damage cooldown) plays no fall sound and no
/// block fall sound: Paper hurts first and stays silent when the hurt does not go through.
#[test]
fn mv_b2_a_refused_player_fall_hurt_plays_no_fall_sounds() {
    for cooldown in [false, true] {
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, -1, 0), state_of("minecraft:stone"));
        if !cooldown {
            world.context().rules.fall_damage = false;
        }
        let mut state = LivingState::new_player();
        if cooldown {
            state.damage_cooldown = 11;
            state.last_hurt = 100.0;
        }
        let mut ctx = Ctx {
            world: &mut world,
            equipment: vec![ItemStack::EMPTY; EQUIPMENT_ORDER.len()],
            abilities: Abilities::default(),
            events: LivingEvents::new(),
            spectator: false,
            known_movement: Vec3::ZERO,
        };
        let mut fall = FallDamage::plain(10.0);
        assert_eq!(
            cause_player_fall(&mut state, &mut ctx, &mut fall, 0.0),
            (7, false),
            "cooldown={cooldown}"
        );
        assert_eq!(state.health, 20.0, "cooldown={cooldown}");
        let events = ctx.events.take();
        assert!(
            events.is_empty(),
            "cooldown={cooldown}: refused hurt events {events:?}"
        );
    }
}

/// With the hurt going through, the hurt's own events come first, then the fall sound and
/// the block's fall sound (the order Paper sends them to other players).
#[test]
fn mv_b2_player_fall_sounds_come_after_the_hurt() {
    let big = crate::blocks::sign::sound_id("minecraft:entity.player.big_fall").unwrap();
    let stone_fall = plank_data::physics::state(state_of("minecraft:stone"))
        .unwrap()
        .sound_type()
        .fall_event()
        .unwrap();
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, -1, 0), state_of("minecraft:stone"));
    let mut state = LivingState::new_player();
    let mut ctx = Ctx {
        world: &mut world,
        equipment: vec![ItemStack::EMPTY; EQUIPMENT_ORDER.len()],
        abilities: Abilities::default(),
        events: LivingEvents::new(),
        spectator: false,
        known_movement: Vec3::ZERO,
    };
    let mut fall = FallDamage::plain(10.0);
    assert_eq!(
        cause_player_fall(&mut state, &mut ctx, &mut fall, 0.0),
        (7, true)
    );
    let events = ctx.events.take();
    let at = |want: &dyn Fn(&LivingEvent) -> bool| {
        events
            .iter()
            .position(want)
            .unwrap_or_else(|| panic!("no matching event in {events:?}"))
    };
    let hurt_at = at(&|event| matches!(event, LivingEvent::HealthChanged));
    let big_at =
        at(&|event| matches!(event, LivingEvent::OthersSound { sound, .. } if *sound == big));
    let stone_at = at(
        &|event| matches!(event, LivingEvent::OthersSound { sound, .. } if *sound == stone_fall),
    );
    assert!(
        hurt_at < big_at && big_at < stone_at,
        "hurt {hurt_at}, fall sound {big_at}, block sound {stone_at}: {events:?}"
    );
}

/// The freezing effect alone freezes a player to 140 and hurts for 1.5 every 40 ticks (26.4).
#[test]
fn the_freezing_effect_freezes_the_player_and_deals_one_and_a_half() {
    use plank_data::{GameVersion, game_data};

    game_data::with_version(GameVersion::V26_4, || {
        let feet = Vec3::new(0.5, 0.0, 0.5);
        let mut rig = Rig::new(feet);
        let freezing = plank_data::effects::mob_effect_id("minecraft:freezing").unwrap();
        rig.state
            .effects
            .add(crate::living::effects::MobEffectInstance::new(
                u32::from(freezing),
                400,
                0,
            ));
        let hurts = rig.hurts(200);
        assert_eq!(rig.state.ticks_frozen, 140, "capped at 140");
        assert_eq!(
            hurts,
            [
                (160, "minecraft:freeze".to_owned(), 1.5),
                (200, "minecraft:freeze".to_owned(), 1.5)
            ]
        );
    });
}

/// The fire gate of `canFreeze` is 26.4-only: an in-powder-snow player keeps its frozen ticks
/// in 26.3 but loses them in 26.4. The fire comes from `igniteForTicks`.
#[test]
fn fire_melts_frozen_players_only_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let feet = Vec3::new(0.5, 0.0, 0.5);
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        game_data::with_version(version, || {
            let mut rig = Rig::new(feet);
            rig.state.ticks_frozen = 50;
            ignite_for_ticks(&mut rig.state, 100, false);
            rig.body.is_in_powder_snow = true;
            let mut report = TickReport::default();
            let mut ctx = Ctx {
                world: &mut rig.world,
                equipment: rig.equipment.clone(),
                abilities: rig.abilities,
                events: LivingEvents::new(),
                spectator: rig.input.game_mode == GameMode::Spectator,
                known_movement: Vec3::ZERO,
            };
            super::tick_freezing(
                &mut rig.state,
                &mut rig.body,
                &mut ctx,
                &rig.input,
                &rig.equipment,
                &mut report,
            );
            let expected = if version == GameVersion::V26_3 {
                50
            } else {
                48
            };
            assert_eq!(rig.state.ticks_frozen, expected, "{version:?}");
        });
    }
}

/// The movement statistic of an accepted move follows `checkMovementStatistics`'s order and
/// its centimetre rounding.
#[test]
fn movement_statistics_follow_the_official_order() {
    use crate::award::stat;

    let at = |x: f64, y: f64, z: f64| Vec3::new(x, y, z);
    let kind = MoveKind {
        swimming: true,
        ..MoveKind::default()
    };
    assert_eq!(
        movement_stat(at(3.0, 4.0, 0.0), kind),
        Some((stat::SWIM_ONE_CM, 500))
    );
    // Nothing for a still player or a passenger.
    assert_eq!(movement_stat(Vec3::ZERO, kind), None);
    assert_eq!(
        movement_stat(
            at(3.0, 4.0, 0.0),
            MoveKind {
                passenger: true,
                ..kind
            }
        ),
        None
    );
    // Under water counts the whole move, on water only the lateral part.
    let under = MoveKind {
        eyes_in_water: true,
        ..MoveKind::default()
    };
    assert_eq!(
        movement_stat(at(3.0, 4.0, 0.0), under),
        Some((stat::WALK_UNDER_WATER_ONE_CM, 500))
    );
    let on_water = MoveKind {
        in_water: true,
        ..MoveKind::default()
    };
    assert_eq!(
        movement_stat(at(3.0, 4.0, 0.0), on_water),
        Some((stat::WALK_ON_WATER_ONE_CM, 300))
    );
    // Climbing counts only upwards, in the vertical distance.
    let climb = MoveKind {
        on_climbable: true,
        ..MoveKind::default()
    };
    assert_eq!(
        movement_stat(at(0.0, 0.5, 0.0), climb),
        Some((stat::CLIMB_ONE_CM, 50))
    );
    assert_eq!(movement_stat(at(0.0, -0.5, 0.0), climb), None);
    // On the ground: sprinting, crouching, walking; nothing under a centimetre.
    let ground = MoveKind {
        on_ground: true,
        ..MoveKind::default()
    };
    assert_eq!(
        movement_stat(at(0.5, 0.0, 0.0), ground),
        Some((stat::WALK_ONE_CM, 50))
    );
    assert_eq!(
        movement_stat(
            at(0.5, 0.0, 0.0),
            MoveKind {
                sprinting: true,
                ..ground
            }
        ),
        Some((stat::SPRINT_ONE_CM, 50))
    );
    assert_eq!(
        movement_stat(
            at(0.5, 0.0, 0.0),
            MoveKind {
                crouching: true,
                ..ground
            }
        ),
        Some((stat::CROUCH_ONE_CM, 50))
    );
    assert_eq!(movement_stat(at(0.004, 0.0, 0.0), ground), None);
    // Gliding counts the whole move; airborne otherwise only above 25 cm.
    let air = MoveKind::default();
    assert_eq!(
        movement_stat(
            at(3.0, 4.0, 0.0),
            MoveKind {
                fall_flying: true,
                ..air
            }
        ),
        Some((stat::AVIATE_ONE_CM, 500))
    );
    assert_eq!(
        movement_stat(at(0.26, 0.0, 0.0), air),
        Some((stat::FLY_ONE_CM, 26))
    );
    assert_eq!(movement_stat(at(0.25, 0.0, 0.0), air), None);
}

/// The riding statistic names the vehicle kind.
#[test]
fn riding_statistics_name_the_vehicle() {
    use crate::award::stat;

    let at = Vec3::new(1.0, 0.0, 0.0);
    assert_eq!(
        riding_stat("minecraft:oak_chest_boat", at),
        Some((stat::BOAT_ONE_CM, 100))
    );
    assert_eq!(
        riding_stat("minecraft:bamboo_raft", at),
        Some((stat::BOAT_ONE_CM, 100))
    );
    assert_eq!(
        riding_stat("minecraft:chest_minecart", at),
        Some((stat::MINECART_ONE_CM, 100))
    );
    assert_eq!(
        riding_stat("minecraft:pig", at),
        Some((stat::PIG_ONE_CM, 100))
    );
    assert_eq!(
        riding_stat("minecraft:donkey", at),
        Some((stat::HORSE_ONE_CM, 100))
    );
    assert_eq!(
        riding_stat("minecraft:strider", at),
        Some((stat::STRIDER_ONE_CM, 100))
    );
    assert_eq!(
        riding_stat("minecraft:happy_ghast", at),
        Some((stat::HAPPY_GHAST_ONE_CM, 100))
    );
    assert_eq!(
        riding_stat("minecraft:nautilus", at),
        Some((stat::NAUTILUS_ONE_CM, 100))
    );
    assert_eq!(riding_stat("minecraft:armor_stand", at), None);
    assert_eq!(riding_stat("minecraft:pig", Vec3::ZERO), None);
}

/// Soul Speed's location modifiers follow the boots, not the block: equipping the boots
/// while standing still on soul sand activates them at once (`collectEquipmentChanges`
/// runs the new slot's location effects), and taking them off removes them even though
/// the player never leaves the block.
#[test]
fn soul_speed_modifier_follows_equipping_and_removing_the_boots() {
    let feet = Vec3::new(0.5, 1.0, 0.5);
    let mut rig = Rig::new(feet);
    rig.world
        .put(BlockPos::new(0, 0, 0), state_of("minecraft:soul_sand"));
    let has = |rig: &Rig| {
        rig.state.attributes.has_modifier(
            "minecraft:movement_speed",
            "minecraft:enchantment.soul_speed/feet",
        )
    };
    // Bare feet: a tick to settle in the block.
    rig.tick();
    assert!(!has(&rig));
    // Boots on, same block: the modifier is active after the tick.
    let boots = crate::loot::tests::tool("minecraft:diamond_boots", &[("soul_speed", 3)]);
    let feet_index = EQUIPMENT_ORDER
        .iter()
        .position(|slot| *slot == EquipmentSlot::Feet)
        .unwrap();
    rig.equipment[feet_index] = boots;
    rig.tick();
    assert!(has(&rig), "equipping activates Soul Speed at once");
    assert!(rig.state.attributes.has_modifier(
        "minecraft:movement_efficiency",
        "minecraft:enchantment.soul_speed/feet"
    ));
    // Boots off, same block: both modifiers leave with the item.
    rig.equipment[feet_index] = ItemStack::EMPTY;
    rig.tick();
    assert!(!has(&rig), "removing the boots deactivates Soul Speed");
    assert!(!rig.state.attributes.has_modifier(
        "minecraft:movement_efficiency",
        "minecraft:enchantment.soul_speed/feet"
    ));
}

/// Soul Speed's tick particles for a player: the facts carry the player's known
/// movement (the last accepted move's delta), so a moving player in Soul Speed boots
/// on soul sand sheds a soul particle every fifth tick, as a mob does.
#[test]
fn soul_speed_player_sheds_particles_while_moving() {
    let feet = Vec3::new(0.5, 1.0, 0.5);
    let mut rig = Rig::new(feet);
    rig.world
        .put(BlockPos::new(0, 0, 0), state_of("minecraft:soul_sand"));
    let boots = crate::loot::tests::tool("minecraft:diamond_boots", &[("soul_speed", 3)]);
    let feet_index = EQUIPMENT_ORDER
        .iter()
        .position(|slot| *slot == EquipmentSlot::Feet)
        .unwrap();
    rig.equipment[feet_index] = boots;
    rig.known_movement = Vec3::new(0.2, 0.0, 0.0);
    rig.world.context().events.drain().for_each(drop);
    for _ in 0..10 {
        rig.tick();
    }
    let soul = crate::world::events::Particle::Simple(
        plank_items::registry::id_of("minecraft:particle_type", "minecraft:soul").unwrap(),
    );
    let bursts = rig
        .world
        .context()
        .events
        .events()
        .iter()
        .filter(|event| {
            matches!(
                event,
                crate::world::events::WorldEvent::Particles {
                    particle,
                    count: 0,
                    ..
                } if *particle == soul
            )
        })
        .count();
    assert_eq!(bursts, 2, "one soul burst every fifth tick while moving");

    // Standing still (no known movement): no particles.
    let mut rig = Rig::new(feet);
    rig.world
        .put(BlockPos::new(0, 0, 0), state_of("minecraft:soul_sand"));
    rig.equipment[feet_index] =
        crate::loot::tests::tool("minecraft:diamond_boots", &[("soul_speed", 3)]);
    rig.world.context().events.drain().for_each(drop);
    for _ in 0..10 {
        rig.tick();
    }
    let bursts = rig
        .world
        .context()
        .events
        .events()
        .iter()
        .filter(|event| {
            matches!(
                event,
                crate::world::events::WorldEvent::Particles {
                    particle,
                    count: 0,
                    ..
                } if *particle == soul
            )
        })
        .count();
    assert_eq!(bursts, 0, "a standing player sheds no soul particles");
}

#[test]
fn landing_dust_moves_to_the_border_of_a_neighbour_block() {
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let under = BlockPos::new(0, 63, 0);
    let dust = |feet, distance| landing_dust(distance, 3.0, stone, feet, under);
    let own = dust(Vec3::new(0.25, 64.0, 0.75), 10.0).unwrap();
    assert_eq!(own.pos, Vec3::new(0.25, 64.0, 0.75));
    assert_eq!((own.block, own.count), (stone, 100));
    let beside = dust(Vec3::new(1.2, 64.0, 0.75), 10.0).unwrap();
    let offset_x: f64 = 1.2 - 0.0 - 0.5;
    let offset_z: f64 = 0.75 - 0.0 - 0.5;
    assert_eq!(
        beside.pos,
        Vec3::new(1.0, 64.0, 0.5 + offset_z / offset_x * 0.5)
    );
    // The burst is capped, and a fall within the safe distance raises none.
    assert_eq!(dust(Vec3::new(0.5, 64.0, 0.5), 100.0).unwrap().count, 375);
    assert_eq!(dust(Vec3::new(0.5, 64.0, 0.5), 3.5), None);
}

/// The combat tracker counts the player's own ticks: under `/tick freeze` (the game time
/// stands still, players still tick) a fight ends more than 300 player ticks after the
/// last hit, with the length counted in those ticks.
#[test]
fn a_fight_ends_after_300_player_ticks_in_a_frozen_game() {
    let mut rig = Rig::new(Vec3::new(0.5, 0.0, 0.5));
    rig.world.set_game_time(1000);
    rig.tick();
    rig.state.combat.record(
        crate::living::combat_tracker::CombatEntry::new(
            DamageSource::of("minecraft:player_attack"),
            1.0,
            0.0,
        ),
        1000,
    );
    assert!(rig.state.combat.enter_combat(true, true, 1000));
    let mut ends = Vec::new();
    for tick in 1..=330 {
        let (_, events) = rig.tick();
        for event in events {
            if let LivingEvent::CombatEnd { duration } = event {
                ends.push((tick, duration));
            }
        }
    }
    let &[(tick, duration)] = ends.as_slice() else {
        panic!("one end of combat, got {ends:?}");
    };
    assert!((301..=320).contains(&tick), "ended after {tick} ticks");
    assert_eq!(duration, tick);
}

/// While the game runs, the tracker's stamps stay the game time's.
#[test]
fn a_running_game_leaves_the_fight_stamps_alone() {
    let mut rig = Rig::new(Vec3::new(0.5, 0.0, 0.5));
    rig.state.combat.record(
        crate::living::combat_tracker::CombatEntry::new(
            DamageSource::of("minecraft:generic"),
            1.0,
            0.0,
        ),
        0,
    );
    for game_time in 1..=50 {
        rig.world.set_game_time(game_time);
        rig.tick();
    }
    assert_eq!(rig.state.combat.last_damage_time, 0);
}
