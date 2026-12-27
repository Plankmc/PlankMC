//! `minecraft:copper_golem` (M11d CG): the species data, its codec and synched values, the
//! oxidation stages and their timer, waxing and scraping, the statue conversion, the
//! antenna shearing and the sounds by oxidation.
//!
//! **Record** ([`CopperGolemData`]): `next_weather_age` (the saved `next_weather_age`, -1
//! unset, -2 waxed), the saved `weather_state` ([`WeatherState`]), the synched
//! [`CopperGolemState`] (idle, getting item, getting no item, dropping item, dropping no
//! item), the opened chest position and the last lightning bolt's UUID (both transient).
//! The copper golem is a `PathfinderMob` with a brain, not an `Animal`: no ageable
//! fields.
//!
//! **Synched values** ([`sync_data`]): index 16 `DATA_WEATHER_STATE` (the stage's ordinal
//! as a varint, `unaffected` unset) and index 17 `COPPER_GOLEM_STATE` (its id as a
//! varint, `idle` unset).
//!
//! **Weathering** ([`update_weathering`], every server tick from `Hooks::post_tick`):
//! with a timer of -1 the next aging tick is `gameTime + L.nextInt(48001) + 504000`; once
//! the game time reaches it the stage advances and, unless it reached `oxidized`, the
//! timer grows by another draw. A waxed golem (-2) never ages. A fully oxidized golem
//! may turn into an oxidized `copper_golem_statue` (a random pose from `E`, the facing
//! from its yaw) when the block it stands in is air and `L.nextFloat() <= 0.0058`; it then
//! drops its preserved equipment, its leash and is discarded.
//!
//! **Interactions** ([`interact`]): an empty player hand throws the golem's held item at
//! the player; shears take the antenna off (the saddle equipment slot) and drop it;
//! honeycomb waxes it; an axe un-waxes it or scrapes one stage off. A lightning strike
//! scrapes one stage off too (once per bolt).
//!
//! **Sounds** ([`sounds`]): the hurt, death and step sounds follow the oxidation stage
//! (the exposed stage shares the unaffected sounds, the weathered and oxidized stages
//! have their own); the golem has no ambient sound of its own.
//!
//! **Brain** (`ai`): the copper golem's brain spec and its item transport between
//! containers.
//!
//! Known differences: the client animation states (idle head spin, the four interaction
//! animations) are not modelled; the game events beyond the existing hooks (shear,
//! block change) and the advancement trigger are not implemented; a thrown item's velocity
//! toward the player is the shared item throw helper's.

use super::cow::DispenserShear;
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::ai::brain::Brain;
use crate::entity::ai::brain::memory::{MemoryId, MemoryValue};
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::{Entity, EntityKind, EntityRef};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::game_event::GameEvent;

/// `CopperGolem.WEATHERING_TICK_FROM`: the shortest delay before the next oxidation.
pub const WEATHERING_TICK_FROM: i32 = 504_000;
/// `CopperGolem.WEATHERING_TICK_TO`: the longest delay before the next oxidation.
pub const WEATHERING_TICK_TO: i32 = 552_000;
/// `CopperGolem.TURN_TO_STATUE_CHANCE`.
pub const TURN_TO_STATUE_CHANCE: f32 = 0.0058;
/// `CopperGolem.IGNORE_WEATHERING_TICK`: waxed.
pub const IGNORE_WEATHERING_TICK: i64 = -2;
/// `CopperGolem.UNSET_WEATHERING_TICK`: draw the next tick.
pub const UNSET_WEATHERING_TICK: i64 = -1;
/// `CopperGolem.SPAWN_COOLDOWN_MIN` / max: the constructor's transport cooldown memory.
pub const SPAWN_COOLDOWN: (i32, i32) = (60, 100);

/// `WeatheringCopper.WeatherState`: the four oxidation stages (its ordinal is the synched
/// id).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WeatherState {
    /// `UNAFFECTED`.
    #[default]
    Unaffected,
    /// `EXPOSED`.
    Exposed,
    /// `WEATHERED`.
    Weathered,
    /// `OXIDIZED`.
    Oxidized,
}

impl WeatherState {
    /// Every stage, in order.
    pub const ALL: [Self; 4] = [
        Self::Unaffected,
        Self::Exposed,
        Self::Weathered,
        Self::Oxidized,
    ];

    /// The stage's ordinal (the synched id).
    pub const fn ordinal(self) -> usize {
        match self {
            Self::Unaffected => 0,
            Self::Exposed => 1,
            Self::Weathered => 2,
            Self::Oxidized => 3,
        }
    }

    /// The stage of an ordinal (`ByIdMap.continuous` clamps).
    pub const fn of_ordinal(id: usize) -> Self {
        match id {
            0 => Self::Unaffected,
            1 => Self::Exposed,
            2 => Self::Weathered,
            _ => Self::Oxidized,
        }
    }

    /// `WeatherState.next()`: one stage further, the last one clamped.
    #[must_use]
    pub const fn next(self) -> Self {
        Self::of_ordinal(self.ordinal() + 1)
    }

    /// `WeatherState.previous()`: one stage back, the first one clamped.
    #[must_use]
    pub const fn previous(self) -> Self {
        Self::of_ordinal(self.ordinal().saturating_sub(1))
    }

    /// The `weather_state` saved name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Unaffected => "unaffected",
            Self::Exposed => "exposed",
            Self::Weathered => "weathered",
            Self::Oxidized => "oxidized",
        }
    }

    /// The stage named `name`, the codec's names.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.name() == name)
    }
}

/// `CopperGolemState`: the synched pose state (its id is the ordinal).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CopperGolemState {
    /// `IDLE`.
    #[default]
    Idle,
    /// `GETTING_ITEM`.
    GettingItem,
    /// `GETTING_NO_ITEM`.
    GettingNoItem,
    /// `DROPPING_ITEM`.
    DroppingItem,
    /// `DROPPING_NO_ITEM`.
    DroppingNoItem,
}

impl CopperGolemState {
    /// Every state, in id order.
    pub const ALL: [Self; 5] = [
        Self::Idle,
        Self::GettingItem,
        Self::GettingNoItem,
        Self::DroppingItem,
        Self::DroppingNoItem,
    ];

    /// The state's id (the ordinal).
    pub const fn id(self) -> usize {
        match self {
            Self::Idle => 0,
            Self::GettingItem => 1,
            Self::GettingNoItem => 2,
            Self::DroppingItem => 3,
            Self::DroppingNoItem => 4,
        }
    }

    /// The state of an id (`ByIdMap.continuous` falls back to idle).
    pub const fn of_id(id: usize) -> Self {
        match id {
            1 => Self::GettingItem,
            2 => Self::GettingNoItem,
            3 => Self::DroppingItem,
            4 => Self::DroppingNoItem,
            _ => Self::Idle,
        }
    }

    /// The state's `getSerializedName`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::GettingItem => "getting_item",
            Self::GettingNoItem => "getting_no_item",
            Self::DroppingItem => "dropping_item",
            Self::DroppingNoItem => "dropping_no_item",
        }
    }
}

/// `CopperGolem`'s fields: the saved weathering timer and stage, the synched state, the
/// opened chest and the last lightning bolt (both transient).
#[derive(Debug, Clone, PartialEq)]
pub struct CopperGolemData {
    /// `nextWeatheringTick` (saved as `next_weather_age`; -1 unset, -2 waxed).
    pub next_weather_age: i64,
    /// `weather_state` (synched `DATA_WEATHER_STATE`).
    pub weather_state: WeatherState,
    /// `COPPER_GOLEM_STATE` (synched; never saved).
    pub state: CopperGolemState,
    /// `openedChestPos` (never saved).
    pub opened_chest_pos: Option<BlockPos>,
    /// `lastLightningBoltUUID` (never saved).
    pub last_lightning_bolt: Option<u128>,
}

impl Default for CopperGolemData {
    fn default() -> Self {
        Self {
            next_weather_age: UNSET_WEATHERING_TICK,
            weather_state: WeatherState::Unaffected,
            state: CopperGolemState::Idle,
            opened_chest_pos: None,
            last_lightning_bolt: None,
        }
    }
}

impl CopperGolemData {
    /// `readAdditionalSaveData`: `next_weather_age` (-1 when absent) and `weather_state`
    /// (unaffected when absent or unknown).
    pub fn load(&mut self, nbt: &Compound) {
        self.next_weather_age = nbt
            .long("next_weather_age")
            .unwrap_or(UNSET_WEATHERING_TICK);
        self.weather_state = nbt
            .string("weather_state")
            .and_then(WeatherState::from_name)
            .unwrap_or(WeatherState::Unaffected);
    }

    /// `addAdditionalSaveData`: both keys always.
    pub fn save(&self, out: &mut Compound) {
        out.insert("next_weather_age", Tag::Long(self.next_weather_age));
        out.insert(
            "weather_state",
            Tag::String(self.weather_state.name().to_owned()),
        );
    }
}

/// `CopperGolem`'s hooks: CG overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        ai::register_goals(ai, type_id);
    }

    fn constructor_draws(&self, ai: &mut MobAi, e: &mut crate::util::java_random::JavaRandom) {
        constructor_draws(ai, e);
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        _pos: plank_types::Vec3,
        _yaw: f32,
    ) {
        play_spawn_sound(fin);
        fin.generic(group);
    }

    /// `SpawnPlacements` registers no rule for this type: it passes.
    fn check_spawn_rules(
        &self,
        _world: &dyn BlockWorld,
        _type_id: i32,
        _reason: crate::hooks::SpawnReason,
        _pos: BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        true
    }

    fn custom_server_ai_step(&self, cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
        if let Some(brain) = brain {
            brain.tick(cx);
            ai::update_activity(brain);
        }
    }

    fn post_tick(&self, cx: &mut MobCtx<'_>) {
        update_weathering(cx);
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> MobSoundSet {
        sounds(mob)
    }

    fn on_hurt(&self, cx: &mut MobCtx<'_>, _source: &DamageSource, outcome: &HurtOutcome) {
        if outcome.hurt {
            set_state(cx, CopperGolemState::Idle);
        }
    }

    fn thunder_hit(
        &self,
        cx: &mut MobCtx<'_>,
        bolt: i32,
    ) -> crate::entity::lightning::ThunderOutcome {
        thunder_hit(cx, bolt)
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

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["next_weather_age", "weather_state"];

/// Writes a copper golem's synched values into `synched` (the defaults stay unset).
pub fn sync_data(type_id: i32, data: &CopperGolemData, synched: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_WEATHER_STATE") {
        if data.weather_state == WeatherState::Unaffected {
            synched.reset(slot);
        } else {
            synched.set(
                slot,
                DataValue::Encoded(super::cow::varint(data.weather_state.ordinal())),
            );
        }
    }
    if let Some(slot) = index(type_id, "COPPER_GOLEM_STATE") {
        if data.state == CopperGolemState::Idle {
            synched.reset(slot);
        } else {
            synched.set(
                slot,
                DataValue::Encoded(super::cow::varint(data.state.id())),
            );
        }
    }
}

/// The copper golem fields of `mob`.
fn data_of(mob: &Mob) -> Option<&CopperGolemData> {
    match &mob.species {
        Species::CopperGolem(data) => Some(data),
        _ => None,
    }
}

/// The copper golem fields of `cx`, cloned.
fn data(cx: &MobCtx<'_>) -> Option<CopperGolemData> {
    data_of(cx.mob()).cloned()
}

/// Stores the copper golem fields of `cx` and writes its synched values.
fn set_data(cx: &mut MobCtx<'_>, golem: &CopperGolemData) {
    let type_id = cx.type_id();
    match &mut cx.mob_mut().species {
        Species::CopperGolem(data) => *data = golem.clone(),
        _ => return,
    }
    sync_data(type_id, golem, &mut cx.base_mut().data);
}

/// The oxidation stage (unaffected for any other mob).
pub fn weather_state(mob: &Mob) -> WeatherState {
    data_of(mob).map_or(WeatherState::Unaffected, |data| data.weather_state)
}

/// The synched pose state (idle for any other mob).
pub fn golem_state(mob: &Mob) -> CopperGolemState {
    data_of(mob).map_or(CopperGolemState::Idle, |data| data.state)
}

/// `setWeatherState(state)`: the stage and its synched value.
pub fn set_weather_state(cx: &mut MobCtx<'_>, state: WeatherState) {
    let Some(mut golem) = data(cx) else {
        return;
    };
    golem.weather_state = state;
    set_data(cx, &golem);
}

/// `setState(state)`: the pose state and its synched value.
pub fn set_state(cx: &mut MobCtx<'_>, state: CopperGolemState) {
    let Some(mut golem) = data(cx) else {
        return;
    };
    golem.state = state;
    set_data(cx, &golem);
}

/// `setOpenedChestPos(pos)`.
pub fn set_opened_chest_pos(cx: &mut MobCtx<'_>, pos: BlockPos) {
    let Some(mut golem) = data(cx) else {
        return;
    };
    golem.opened_chest_pos = Some(pos);
    set_data(cx, &golem);
}

/// `clearOpenedChestPos`.
pub fn clear_opened_chest_pos(cx: &mut MobCtx<'_>) {
    let Some(mut golem) = data(cx) else {
        return;
    };
    golem.opened_chest_pos = None;
    set_data(cx, &golem);
}

/// `CopperGolem.getContainerInteractionRange`.
pub const CONTAINER_INTERACTION_RANGE: f64 = 3.0;

/// `CopperGolem.hasContainerOpen`: `entity` is a copper golem that opened the block at
/// `pos`, or the chest whose double chest has its other half there.
pub fn has_container_open(world: &dyn BlockWorld, entity: &Entity, pos: BlockPos) -> bool {
    let EntityKind::Mob(mob) = &entity.kind else {
        return false;
    };
    let Some(opened) = data_of(mob).and_then(|data| data.opened_chest_pos) else {
        return false;
    };
    opened == pos || crate::container::other_chest_half(opened, world.state(opened)) == Some(pos)
}

/// The item in the golem's main hand.
pub fn main_hand(mob: &Mob) -> ItemStack {
    mob.mob.equipment.get(EquipmentSlot::Mainhand).clone()
}

/// `setItemSlot(MAINHAND, stack)`.
pub fn set_main_hand(cx: &mut MobCtx<'_>, stack: ItemStack) -> ItemStack {
    super::super::pickup::replace_item_slot(cx, EquipmentSlot::Mainhand, stack)
}

/// `EQUIPMENT_SLOT_ANTENNA` is the saddle equipment slot.
pub const ANTENNA_SLOT: EquipmentSlot = EquipmentSlot::Saddle;

/// `readyForShearing`: the antenna is in `#minecraft:shearable_from_copper_golem`.
pub fn ready_for_shearing(mob: &Mob) -> bool {
    let antenna = mob.mob.equipment.get(ANTENNA_SLOT).item();
    !antenna.is_air() && super::cow::item_tagged(antenna, "minecraft:shearable_from_copper_golem")
}

/// `mobInteract` (see the module documentation).
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    // An empty player hand takes the held item back: thrown at the player, hand cleared.
    if item.is_air() {
        let held = main_hand(cx.mob());
        if !held.is_empty() {
            let target = cx
                .living(EntityRef::Player(player))
                .map_or(cx.base().pos, |facts| facts.pos);
            set_main_hand(cx, ItemStack::EMPTY);
            super::piglin::throw_item(cx, held, target);
            return InteractionResult::Success(SwingSource::None);
        }
    }
    // Shears take the antenna off.
    if item.name() == "minecraft:shears" && ready_for_shearing(cx.mob()) {
        if !super::cow::may_shear(cx, player, hand) {
            return InteractionResult::Pass;
        }
        shear(cx, crate::world::events::SoundSource::Players);
        cx.game_event_by(GameEvent::SHEAR, EntityRef::Player(player));
        cx.wear_held(1);
        return InteractionResult::Success(SwingSource::Client);
    }
    // Honeycomb waxes it.
    if item.name() == "minecraft:honeycomb"
        && data(cx).is_some_and(|golem| golem.next_weather_age != IGNORE_WEATHERING_TICK)
    {
        let pos = cx.base().block_pos();
        cx.world
            .context()
            .events
            .push(crate::world::events::WorldEvent::LevelEvent {
                event: 3003,
                pos,
                data: 0,
                global: false,
                except: None,
            });
        if let Some(sound) = sound_id("minecraft:item.honeycomb.wax_on") {
            cx.world
                .context()
                .events
                .push(crate::world::events::WorldEvent::Sound {
                    sound,
                    source: crate::world::events::SoundSource::Blocks,
                    pos: [
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ],
                    volume: 1.0,
                    pitch: 1.0,
                    except: None,
                });
        }
        set_next_weather_age(cx, IGNORE_WEATHERING_TICK);
        cx.use_player_item();
        return InteractionResult::Success(SwingSource::Server);
    }
    // An axe un-waxes it, or scrapes one stage off.
    if super::cow::item_tagged(item, "minecraft:axes") {
        if data(cx).is_some_and(|golem| golem.next_weather_age == IGNORE_WEATHERING_TICK) {
            play_sound_at(cx, "minecraft:item.axe.wax_off");
            level_event_at_golem(cx, 3004);
            set_next_weather_age(cx, UNSET_WEATHERING_TICK);
            cx.wear_held(1);
            return InteractionResult::Success(SwingSource::Server);
        }
        let state = weather_state(cx.mob());
        if state != WeatherState::Unaffected {
            play_sound_at(cx, "minecraft:item.axe.scrape");
            level_event_at_golem(cx, 3005);
            set_next_weather_age(cx, UNSET_WEATHERING_TICK);
            set_weather_state(cx, state.previous());
            cx.wear_held(1);
            return InteractionResult::Success(SwingSource::Server);
        }
    }
    InteractionResult::Pass
}

/// `Shearable.shear(level, SoundSource.BLOCKS, tool)` for a dispenser: the
/// antenna comes off. Whether it was ready.
pub fn shear_for_dispenser(cx: &mut MobCtx<'_>, by: DispenserShear) -> bool {
    if !ready_for_shearing(cx.mob()) {
        return false;
    }
    if !super::cow::may_dispense_shear(cx, by) {
        return false;
    }
    shear(cx, crate::world::events::SoundSource::Blocks);
    true
}

/// `Shearable.shear(level, source, tool)` for the copper golem: the shear sound,
/// the antenna off and dropped 1.5 blocks above its feet.
pub fn shear(cx: &mut MobCtx<'_>, source: crate::world::events::SoundSource) {
    if let Some(sound) = sound_id("minecraft:entity.copper_golem.shear") {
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
    let antenna = super::super::pickup::replace_item_slot(cx, ANTENNA_SLOT, ItemStack::EMPTY);
    let pos = cx.base().pos;
    crate::entity::mob::death::spawn_at_location(cx.world, [pos.x, pos.y + 1.5, pos.z], antenna);
}

/// A sound at the golem, in its own sound source, without drawing a pitch.
fn play_sound_at(cx: &mut MobCtx<'_>, name: &str) {
    if let Some(sound) = sound_id(name) {
        cx.sound(sound, 1.0, 1.0);
    }
}

/// `level.levelEvent(3004/3005, blockPosition(), 0)` at the golem.
fn level_event_at_golem(cx: &mut MobCtx<'_>, event: i32) {
    let pos = cx.base().block_pos();
    cx.world
        .context()
        .events
        .push(crate::world::events::WorldEvent::LevelEvent {
            event,
            pos,
            data: 0,
            global: false,
            except: None,
        });
}

/// `next_weather_age` in the record, without touching the synched values.
fn set_next_weather_age(cx: &mut MobCtx<'_>, value: i64) {
    if let Species::CopperGolem(data) = &mut cx.mob_mut().species {
        data.next_weather_age = value;
    }
}

/// `CopperGolem.updateWeathering` (see the module documentation).
pub fn update_weathering(cx: &mut MobCtx<'_>) {
    let Some(golem) = data(cx) else {
        return;
    };
    match golem.next_weather_age {
        IGNORE_WEATHERING_TICK => {}
        UNSET_WEATHERING_TICK => {
            let due = cx.game_time() + draw_weathering_delay(cx);
            set_next_weather_age(cx, due);
        }
        // The last stage has no aging left, only the statue check, whatever the time.
        _ if golem.weather_state == WeatherState::Oxidized => {
            if can_turn_to_statue(cx) {
                turn_to_statue(cx);
            }
        }
        due if cx.game_time() >= due => age_one_stage(cx, golem.weather_state, due),
        _ => {}
    }
}

/// The ticks until the next stage, one level-random draw.
fn draw_weathering_delay(cx: &mut MobCtx<'_>) -> i64 {
    i64::from(
        cx.l()
            .next_int_between_inclusive(WEATHERING_TICK_FROM, WEATHERING_TICK_TO),
    )
}

/// Oxidizes one stage past `from`. The next time counts from the one that was due, not from
/// now; reaching the last stage sets zero and draws nothing.
fn age_one_stage(cx: &mut MobCtx<'_>, from: WeatherState, due: i64) {
    let reached = from.next();
    set_weather_state(cx, reached);
    let next = if reached == WeatherState::Oxidized {
        0
    } else {
        due + draw_weathering_delay(cx)
    };
    set_next_weather_age(cx, next);
}

/// `canTurnToStatue`: air at the golem's block and `L.nextFloat() <= 0.0058`.
fn can_turn_to_statue(cx: &mut MobCtx<'_>) -> bool {
    let pos = cx.base().block_pos();
    if !crate::blocks::families::state::is_air(cx.world.state(pos)) {
        return false;
    }
    cx.l().next_float() <= TURN_TO_STATUE_CHANCE
}

/// `CopperGolem.Pose`: the statue poses, in id order.
pub const STATUE_POSES: [&str; 4] = ["standing", "sitting", "running", "star"];

/// `turnToStatue`: the oxidized statue with a random pose from `E` and the facing from the
/// yaw, the custom name kept by the block entity, the preserved equipment dropped, the
/// golem discarded and its leash dropped (or removed without the entity drops gamerule).
pub fn turn_to_statue(cx: &mut MobCtx<'_>) {
    let pos = cx.base().block_pos();
    let Some(block) = plank_data::blocks::block("minecraft:oxidized_copper_golem_statue") else {
        return;
    };
    let pose_count = i32::try_from(STATUE_POSES.len()).unwrap_or(i32::MAX);
    let pose_index = cx.e().next_int_origin_bound(0, pose_count);
    let pose = STATUE_POSES[usize::try_from(pose_index).unwrap_or(0)];
    let facing = crate::blocks::families::state::from_y_rot(f64::from(cx.base().yaw));
    let facing_name = crate::blocks::families::state::dir_name(facing);
    let Some(state) = block.state_with(&[("copper_golem_pose", pose), ("facing", facing_name)])
    else {
        return;
    };
    let flags = crate::world::flags::UpdateFlags::ALL;
    cx.world
        .set_block(pos, state, flags, crate::world::flags::UPDATE_LIMIT);
    // The block entity: the golem's custom name.
    let custom_name = cx.base().custom_name.clone();
    if let Some(kind) = plank_world::expected_block_entity(state)
        && let Some(mut be) = plank_world::BlockEntity::new_at(kind, pos.x, pos.y, pos.z)
    {
        if let Some(name) = custom_name {
            let components = plank_nbt::Compound::new().with("minecraft:custom_name", name);
            be.nbt
                .insert("components", plank_nbt::Tag::Compound(components));
        }
        cx.world.put_block_entity(pos, be);
    }
    drop_preserved_equipment(cx);
    // The leash: the lead drops with the entity drops gamerule, the leash is only removed
    // without it (Paper's unleash event keeps its decision).
    let drop_lead = cx.rules().entity_drops;
    crate::entity::mob::leash::drop_leash(
        cx.world,
        cx.id,
        drop_lead,
        crate::hooks::UnleashReason::Unknown,
    );
    let sound = sound_id("minecraft:entity.copper_golem_become_statue");
    if let Some(sound) = sound {
        cx.sound(sound, 1.0, 1.0);
    }
    super::super::remove_mob(cx.world, cx.id, crate::entity::RemovalReason::Discarded);
}

/// `dropPreservedEquipment`: every equipment slot with a preserved drop chance (above 1)
/// drops its stack, undamaged, at the mob, from the entity random (the item's constructor).
fn drop_preserved_equipment(cx: &mut MobCtx<'_>) {
    let mut dropped: Vec<ItemStack> = Vec::new();
    for slot in crate::enchant::EQUIPMENT_ORDER {
        if !cx.mob().mob.drop_chances.is_preserved(slot) {
            continue;
        }
        let stack = super::super::pickup::replace_item_slot(cx, slot, ItemStack::EMPTY);
        if !stack.is_empty() {
            dropped.push(stack);
        }
    }
    let pos = cx.base().pos;
    for stack in dropped {
        crate::entity::mob::death::spawn_at_location(cx.world, [pos.x, pos.y, pos.z], stack);
    }
}

/// `CopperGolem.thunderHit`: a new bolt scrapes one stage off (no draw).
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> crate::entity::lightning::ThunderOutcome {
    let bolt_uuid = cx
        .world
        .context_ref()
        .entities
        .get(bolt)
        .map(|entity| entity.base.uuid);
    let Some(bolt_uuid) = bolt_uuid else {
        return crate::entity::lightning::ThunderOutcome::Base;
    };
    let Some(mut golem) = data(cx) else {
        return crate::entity::lightning::ThunderOutcome::Base;
    };
    if golem.last_lightning_bolt == Some(bolt_uuid) {
        return crate::entity::lightning::ThunderOutcome::Base;
    }
    golem.last_lightning_bolt = Some(bolt_uuid);
    let state = golem.weather_state;
    if state != WeatherState::Unaffected {
        golem.next_weather_age = UNSET_WEATHERING_TICK;
        golem.weather_state = state.previous();
    }
    set_data(cx, &golem);
    crate::entity::lightning::ThunderOutcome::Base
}

/// The hurt, death and step sounds of the golem's oxidation stage.
pub fn sounds(mob: &Mob) -> MobSoundSet {
    let (hurt, death, step) = match weather_state(mob) {
        WeatherState::Unaffected | WeatherState::Exposed => (
            "minecraft:entity.copper_golem.hurt",
            "minecraft:entity.copper_golem.death",
            "minecraft:entity.copper_golem.step",
        ),
        WeatherState::Weathered => (
            "minecraft:entity.copper_golem_weathered.hurt",
            "minecraft:entity.copper_golem_weathered.death",
            "minecraft:entity.copper_golem_weathered.step",
        ),
        WeatherState::Oxidized => (
            "minecraft:entity.copper_golem_oxidized.hurt",
            "minecraft:entity.copper_golem_oxidized.death",
            "minecraft:entity.copper_golem_oxidized.step",
        ),
    };
    MobSoundSet {
        ambient: None,
        hurt: sound_id(hurt),
        death: sound_id(death),
        step: sound_id(step),
    }
}

/// The spin-head sound of the oxidation stage (the client's idle animation; kept for the
/// animation data).
pub fn spin_sound(mob: &Mob) -> Option<u32> {
    sound_id(match weather_state(mob) {
        WeatherState::Unaffected | WeatherState::Exposed => "minecraft:entity.copper_golem.spin",
        WeatherState::Weathered => "minecraft:entity.copper_golem_weathered.spin",
        WeatherState::Oxidized => "minecraft:entity.copper_golem_oxidized.spin",
    })
}

/// `playSpawnSound` during a `finalizeSpawn`: the spawn sound at the mob (no draw).
fn play_spawn_sound(fin: &mut Finalize<'_, '_>) {
    queue_spawn_sound(fin.world, fin.id);
}

/// `playSpawnSound` of the stored mob `id`: `entity.copper_golem.spawn` at it.
pub fn queue_spawn_sound(world: &mut dyn BlockWorld, id: i32) {
    let Some(sound) = sound_id("minecraft:entity.copper_golem.spawn") else {
        return;
    };
    world
        .context()
        .events
        .entities
        .push(crate::entity::events::EntityEvent::SoundEntity {
            sound,
            source: crate::world::events::SoundSource::Neutral,
            entity: id,
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
}

/// The constructor's draws after the sensor delays: the half-open sixty to one
/// hundred draw from `E` for the transport items cooldown memory.
fn constructor_draws(ai: &mut MobAi, e: &mut crate::util::java_random::JavaRandom) {
    let cooldown = e.next_int_origin_bound(SPAWN_COOLDOWN.0, SPAWN_COOLDOWN.1);
    if let Some(brain) = ai.brain.as_deref_mut() {
        brain.memories.set(
            MemoryId::TransportItemsCooldownTicks,
            MemoryValue::Int(cooldown),
        );
    }
}

#[cfg(test)]
#[path = "copper_golem/tests.rs"]
mod tests;

#[path = "copper_golem/ai.rs"]
mod ai;
