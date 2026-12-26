//! `minecraft:snow_golem` (M11d IG): the kind's state, codec, synched values, goals, snowball
//! attack, snow trail, melting and shearing.
//!
//! **Saved keys** ([`SnowGolemData`]): `Pumpkin` (a boolean, true by default).
//!
//! **Synched values** ([`sync_data`]): the `DATA_PUMPKIN_ID` byte, bit 4 the pumpkin (the
//! class's default is 16).
//!
//! **Snow trail** ([`ai_step`]): with the `mob_griefing` rule, four positions around the feet
//! (±0.25 on x and z) get a snow layer when they are air and the layer can survive there.
//!
//! **Melting** ([`ai_step`]): the biome's `minecraft:gameplay/snow_golem_melts` environment
//! attribute hurts the golem by 1 (on fire) every tick. It is true in hot biomes and the
//! nether. In water or rain [`hurt_by_water`] hurts it by 1 (it is sensitive to water).
//!
//! **Attack** ([`perform_ranged_attack`]): a snowball thrown at the target, then the shoot
//! sound at a drawn pitch.
use super::cow::DispenserShear;
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::RandomStrollGoal;
use crate::entity::ai::goal::ranged::RangedAttackGoal;
use crate::entity::ai::goal::target::{EntityClass, NearestAttackableTargetGoal, TargetSelector};
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::hooks::SpawnReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::GameEvent;

/// `SnowGolem.PUMPKIN_FLAG`: bit 4 of `DATA_PUMPKIN_ID`.
pub const PUMPKIN_FLAG: u8 = 16;

/// `SnowGolem`'s fields: the pumpkin flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnowGolemData {
    /// `hasPumpkin` (synched `DATA_PUMPKIN_ID` bit 4, true by default).
    pub pumpkin: bool,
}

impl Default for SnowGolemData {
    fn default() -> Self {
        Self { pumpkin: true }
    }
}

impl SnowGolemData {
    /// `readAdditionalSaveData`: `Pumpkin`, true when absent.
    pub fn load(&mut self, nbt: &Compound) {
        self.pumpkin = nbt.boolean("Pumpkin").unwrap_or(true);
    }

    /// `addAdditionalSaveData`: `Pumpkin`.
    pub fn save(&self, out: &mut Compound) {
        out.insert("Pumpkin", self.pumpkin);
    }
}

/// `SnowGolem`'s hooks: IG overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        register_goals(ai, type_id);
    }

    fn check_spawn_rules(
        &self,
        world: &dyn BlockWorld,
        type_id: i32,
        reason: SpawnReason,
        pos: plank_types::BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        // `Mob.checkMobSpawnRules`: a spawner, or a valid spawn floor below.
        super::blaze::mob_spawn_floor(world, type_id, reason, pos)
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        ai_step(cx);
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
    }

    fn perform_ranged_attack(&self, cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
        perform_ranged_attack(cx, target, power);
    }

    fn hurt_by_water(&self, cx: &mut MobCtx<'_>) {
        hurt_by_water(cx);
    }

    fn sounds(&self, _mob: &Mob, _type_id: i32) -> super::super::sounds::MobSoundSet {
        sounds()
    }

    fn remove_when_far_away(
        &self,
        _species: &Species,
        _named: bool,
        _tick_count: i32,
    ) -> Option<bool> {
        // `AbstractGolem.removeWhenFarAway`: never.
        Some(false)
    }
}

/// The NBT keys the kind's codec owns.
pub const KEYS: &[&str] = &["Pumpkin"];

/// Writes a snow golem's synched values into `data` (the default stays unset).
pub fn sync_data(type_id: i32, data: &SnowGolemData, synched: &mut SynchedData) {
    let Some(slot) = index(type_id, "DATA_PUMPKIN_ID") else {
        return;
    };
    let byte = if data.pumpkin { PUMPKIN_FLAG } else { 0 };
    synched.set_typed(type_id, slot, DataValue::Byte(byte));
}

/// The snow golem fields of `mob`.
fn data_of(mob: &Mob) -> Option<&SnowGolemData> {
    match &mob.species {
        Species::SnowGolem(data) => Some(data),
        _ => None,
    }
}

/// The snow golem fields of `cx`, cloned.
fn data(cx: &MobCtx<'_>) -> Option<SnowGolemData> {
    data_of(cx.mob()).cloned()
}

/// Stores the snow golem fields of `cx` and writes its synched values.
fn set_data(cx: &mut MobCtx<'_>, golem: &SnowGolemData) {
    let type_id = cx.type_id();
    match &mut cx.mob_mut().species {
        Species::SnowGolem(data) => *data = golem.clone(),
        _ => return,
    }
    sync_data(type_id, golem, &mut cx.base_mut().data);
}

/// `hasPumpkin`.
pub fn has_pumpkin(mob: &Mob) -> bool {
    data_of(mob).is_none_or(|data| data.pumpkin)
}

/// `setPumpkin(pumpkin)`: the flag and its synched value.
pub fn set_pumpkin(cx: &mut MobCtx<'_>, pumpkin: bool) {
    let Some(mut golem) = data(cx) else {
        return;
    };
    golem.pumpkin = pumpkin;
    set_data(cx, &golem);
}

/// `registerGoals` in vanilla's insertion order.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    let goals = &mut ai.goals;
    goals.add(
        1,
        GoalKind::RangedAttack(RangedAttackGoal::new(1.25, 20, 10.0)),
    );
    let mut stroll = RandomStrollGoal::water_avoiding(1.0);
    // `WaterAvoidingRandomStrollGoal(1.0, 1.0000001E-5F)`.
    stroll.probability = 1.000_000_1e-5;
    goals.add(2, GoalKind::RandomStroll(stroll));
    goals.add(
        3,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 6.0)),
    );
    goals.add(
        4,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    let targets = &mut ai.targets;
    targets.add(
        1,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
            EntityClass::Mob,
            10,
            true,
            false,
            TargetSelector::Enemy,
        )),
    );
}

/// `SnowGolem.aiStep` after the living step: the melting hurt, then the snow trail.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    if data(cx).is_none() {
        return;
    }
    if snow_golem_melts(cx.world.as_dyn(), cx.base().block_pos()) {
        let id = cx.id;
        let source = DamageSource::of("minecraft:on_fire");
        super::super::living::hurt_stored(cx.world, id, &source, 1.0);
        if cx.entity().is_none() {
            return;
        }
    }
    if !cx.rules().mob_griefing {
        return;
    }
    let Some(snow) = plank_data::blocks::default_state("minecraft:snow") else {
        return;
    };
    let pos = cx.base().pos;
    for i in 0..4 {
        let ox = if i % 2 == 0 { -0.25 } else { 0.25 };
        let oz = if i / 2 % 2 == 0 { -0.25 } else { 0.25 };
        #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a coordinate")]
        let at = plank_types::BlockPos::new(
            (pos.x + ox).floor() as i32,
            pos.y.floor() as i32,
            (pos.z + oz).floor() as i32,
        );
        let empty = crate::blocks::families::state::is_air(cx.world.state(at));
        if empty && crate::blocks::families::can_survive(cx.world.as_dyn(), snow, at) {
            cx.set_block(at, snow, UpdateFlags::ALL);
            // `level.gameEvent(GameEvent.BLOCK_PLACE, snowPos, Context.of(this, snow))`.
            let id = cx.id;
            cx.world.post_game_event(
                crate::world::game_event::events::GameEvent::BLOCK_PLACE,
                crate::world::game_event::events::block_center(at),
                &crate::world::game_event::events::GameEventContext::of_entity_and_state(
                    EntityRef::Stored(id),
                    snow,
                ),
            );
        }
    }
}

/// Whether the biome at `pos` has the `minecraft:gameplay/snow_golem_melts` environment
/// attribute (false for an unknown biome, as the attribute's default is false).
pub fn snow_golem_melts(world: &dyn BlockWorld, pos: plank_types::BlockPos) -> bool {
    let biome = crate::environment::biome_zoom::biome_at(world, pos);
    usize::try_from(biome)
        .ok()
        .and_then(|index| melt_biomes().get(index).copied())
        .unwrap_or(false)
}

/// Each biome's `snow_golem_melts` attribute, by network id (parsed once).
fn melt_biomes() -> &'static [bool] {
    static MELTS: plank_data::game_data::PerVersion<Vec<bool>> =
        plank_data::game_data::PerVersion::new();
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    MELTS.get_or_init(|| {
        const REGISTRY: &str = "minecraft:worldgen/biome";
        let data = plank_data::registry::registry_data(REGISTRY).unwrap_or_default();
        let Some(registry) = plank_data::registry::synced_registry(REGISTRY) else {
            return Vec::new();
        };
        registry
            .entries
            .iter()
            .map(|name| {
                data.iter()
                    .find(|(id, _)| id == name)
                    .and_then(|(_, json)| serde_json::from_str::<serde_json::Value>(json).ok())
                    .and_then(|value| {
                        value
                            .get("attributes")?
                            .get("minecraft:gameplay/snow_golem_melts")?
                            .as_bool()
                    })
                    .unwrap_or(false)
            })
            .collect()
    })
}

/// `isSensitiveToWater`'s damage: in water or rain, 1 drown damage.
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    if data(cx).is_none() {
        return;
    }
    let base = cx.base();
    let pos = base.pos;
    let top = base.bounding_box()[4];
    let in_water = base.physics.in_water;
    let world = cx.world.as_dyn();
    let in_rain = crate::world::weather::is_raining_at(world, base.block_pos())
        || crate::world::weather::is_raining_at(
            world,
            crate::entity::ai::goal::target::block_of(Vec3::new(pos.x, top, pos.z)),
        );
    if in_water || in_rain {
        let id = cx.id;
        let source = DamageSource::of("minecraft:drown");
        super::super::living::hurt_stored(cx.world, id, &source, 1.0);
    }
}

/// `SnowGolem.mobInteract`: shears take the pumpkin off.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if item.name() != "minecraft:shears" || !has_pumpkin(cx.mob()) {
        return InteractionResult::Pass;
    }
    // Paper rolls the table (`generateDefaultDrops`), then asks the hook.
    let drops = shearing_drops(cx);
    if !super::cow::may_shear(cx, player, hand) {
        return InteractionResult::Pass;
    }
    shear_with(cx, crate::world::events::SoundSource::Players, drops);
    cx.game_event_by(GameEvent::SHEAR, EntityRef::Player(player));
    cx.wear_held(1);
    InteractionResult::Success(SwingSource::Server)
}

/// `Shearable.shear(level, SoundSource.BLOCKS, tool)` for a dispenser: the
/// pumpkin comes off. Whether it was ready.
pub fn shear_for_dispenser(cx: &mut MobCtx<'_>, by: DispenserShear) -> bool {
    if !has_pumpkin(cx.mob()) {
        return false;
    }
    let drops = shearing_drops(cx);
    if !super::cow::may_dispense_shear(cx, by) {
        return false;
    }
    shear_with(cx, crate::world::events::SoundSource::Blocks, drops);
    true
}

/// `SnowGolem.shear(level, source, tool)`: the shear sound, the pumpkin off and
/// dropped at the eye height.
pub fn shear(cx: &mut MobCtx<'_>, source: crate::world::events::SoundSource) {
    // Paper rolls the table before the golem changes (`generateDefaultDrops`).
    let drops = shearing_drops(cx);
    shear_with(cx, source, drops);
}

fn shearing_drops(cx: &mut MobCtx<'_>) -> Vec<plank_items::ItemStack> {
    crate::loot::interact::roll_shearing(cx.world, "minecraft:shearing/snow_golem", cx.id)
}

fn shear_with(
    cx: &mut MobCtx<'_>,
    source: crate::world::events::SoundSource,
    drops: Vec<plank_items::ItemStack>,
) {
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.snow_golem.shear") {
        let entity = cx.id;
        cx.world
            .context()
            .events
            .entities
            .push(crate::entity::events::EntityEvent::SoundEntity {
                sound,
                source,
                entity,
                volume: 1.0,
                pitch: 1.0,
                except: None,
            });
    }
    set_pumpkin(cx, false);
    let eye = cx.eye_pos();
    for stack in drops {
        crate::entity::mob::death::spawn_at_location(cx.world, [eye.x, eye.y, eye.z], stack);
    }
}

/// The snow golem's sound events: ambient, hurt and death (no step sound of its own).
pub fn sounds() -> super::super::sounds::MobSoundSet {
    use super::super::sounds::{MobSoundSet, sound_id};
    MobSoundSet {
        ambient: sound_id("minecraft:entity.snow_golem.ambient"),
        hurt: sound_id("minecraft:entity.snow_golem.hurt"),
        death: sound_id("minecraft:entity.snow_golem.death"),
        step: None,
    }
}

/// `RangedAttackMob.performRangedAttack`: a snowball shot at the target, then the shoot
/// sound at `0.4 / (E.nextFloat() * 0.4 + 0.8)`.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, _power: f32) {
    shoot_snowball(cx.mob, target);
}

/// The snowball shot of the golem in `cx` at `target`.
pub fn shoot_snowball(cx: &mut MobCtx<'_>, target: EntityRef) {
    let Some(facts) = cx.living(target) else {
        return;
    };
    let target_pos = facts.pos;
    let target_eye = facts.eye_pos.y;
    let pos = cx.base().pos;
    let eye = cx.eye_pos();
    let start = Vec3::new(
        pos.x,
        eye.y - f64::from(crate::interaction::shoot::EYE_OFFSET),
        pos.z,
    );
    let owner = cx.base().uuid;
    let Some(mut snowball) =
        crate::interaction::shoot::fresh_projectile(cx.world, "minecraft:snowball", start, owner)
    else {
        return;
    };
    let dx = target_pos.x - pos.x;
    let dy = target_eye - 1.1 - start.y;
    let dz = target_pos.z - pos.z;
    let lift = (dx * dx + dz * dz).sqrt() * f64::from(0.2_f32);
    let direction = Vec3::new(dx, dy + lift, dz);
    let uncertainty = 12.0;
    crate::entity::projectile::shoot::shoot(
        &mut snowball.base,
        cx.e(),
        direction,
        1.6,
        uncertainty,
    );
    crate::entity::projectile::shoot::spawn_projectile(cx.world, snowball, None, None);
    let pitch = 0.4 / (cx.e().next_float() * 0.4 + 0.8);
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.snow_golem.shoot") {
        cx.sound(sound, 1.0, pitch);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use plank_data::{GameVersion, game_data, registry};

    use super::*;

    /// `SnowGolem.aiStep` posts `block_place` for each placed snow layer (a sculk sensor of
    /// frequency 13 can hear it).
    #[test]
    fn m11d_ig_snow_trail_posts_block_place() {
        let mut world = crate::world::memory::MemoryWorld::new();
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        world.put(plank_types::BlockPos::new(0, 63, 0), stone);
        let id = world.add_mob("minecraft:snow_golem", Vec3::new(0.5, 64.0, 0.5));
        world.listen(plank_types::BlockPos::new(0, 64, 0), 8);
        {
            let mut players = crate::entity::players::NoPlayers;
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id,
            };
            ai_step(&mut cx);
        }
        let posted = world.take_game_events();
        assert_eq!(
            posted
                .iter()
                .filter(
                    |post| post.event == crate::world::game_event::events::GameEvent::BLOCK_PLACE
                )
                .count(),
            1,
            "one snow layer placed, one block_place event"
        );
    }

    /// The biome attribute is read from the running version's data: 26.4 inserts `ice_caves` at
    /// registry index 27, so a cached 26.3 array would misread every later biome.
    #[test]
    fn melt_biomes_follow_both_version_data_sets() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let melts = |version| {
            game_data::with_version(version, || {
                let entries = registry::synced_registry("minecraft:worldgen/biome").unwrap();
                entries
                    .entries
                    .iter()
                    .enumerate()
                    .map(|(id, name)| {
                        (
                            (*name).to_owned(),
                            melt_biomes().get(id).copied().unwrap_or(false),
                        )
                    })
                    .collect::<BTreeMap<_, _>>()
            })
        };
        let first = melts(GameVersion::V26_3);
        let second = melts(GameVersion::V26_4);
        for (name, value) in &first {
            assert_eq!(second.get(name), Some(value), "{name}");
        }
        assert_eq!(second.get("minecraft:ice_caves"), Some(&false));
    }

    /// Paper asks `PlayerShearEntityEvent` after `generateDefaultDrops`; a cancel passes, so
    /// the pumpkin stays on and nothing drops.
    #[test]
    fn a_cancelled_shear_leaves_the_pumpkin_on() {
        use crate::entity::ai::test_support::Harness;
        use crate::hooks::HookId;
        use crate::hooks::recording::{Answer, RecordingHooks};
        use crate::world::{BlockWorld as _, PlayerFacts};

        plank_mojang::testing::install_registries().expect("official server jar");
        let mut h = Harness::new("minecraft:snow_golem", Vec3::new(0.5, 64.0, 0.5));
        let hooks = std::sync::Arc::new(RecordingHooks::new());
        h.world.context().hooks = hooks.clone();
        hooks.answer(HookId::ShearEntity, Answer::Cancel);
        let mut facts = PlayerFacts::standing(900, Vec3::new(2.5, 64.0, 0.5));
        facts.hands[0] = plank_items::ItemId::from_name("minecraft:shears").unwrap();
        h.world.set_players(vec![facts]);
        assert_eq!(
            h.mob(|cx| interact(cx, 900, Hand::Main)),
            InteractionResult::Pass
        );
        assert_eq!(hooks.calls_of(HookId::ShearEntity).len(), 1);
        assert!(h.mob(|cx| has_pumpkin(cx.mob())));
        assert_eq!(h.world.context_ref().entities.iter().count(), 1);
    }
}
