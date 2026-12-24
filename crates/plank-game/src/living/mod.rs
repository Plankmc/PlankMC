//! Living entities (M10 design D21–D33): the living state ([`state::LivingState`]), the damage
//! pipeline ([`damage`]), knockback, the combat tracker and death messages, the living tick
//! ([`tick`]), status effects ([`effects`]), food ([`food`]), experience ([`experience`]) and
//! respawn data ([`respawn`]).
//!
//! The pipeline is pure domain over a [`LivingCtx`] port (equipment, abilities, the world
//! for the rules, the difficulty, the entity random and block reads) and writes a
//! [`LivingEvents`] outbox. The application owns the players' [`state::LivingState`] (M11's
//! mobs keep theirs in the entity store).
//!
//! M10b (design B9, B16, B29, B32, W1a seams) adds the stuck arrows' decay ([`arrows`]), the
//! impulse context ([`impulse`]), the shooter's facts and the inventory to [`LivingCtx`]
//! (pitch, eyes, known movement, UUID, inventory slots: the weapons of B33–B36 read and use
//! their ammunition through it), the projectile knockback direction of a damage source
//! ([`SourceEntity::hurt_knockback`]) and the events of shields, spears and the mace
//! ([`LivingEvent::ItemCooldown`], [`LivingEvent::StopUsingItem`],
//! [`LivingEvent::OthersSound`], [`LivingEvent::MotionToTrackers`]).

pub mod arrows;
pub mod combat_tracker;
pub mod damage;
pub mod death_message;
pub mod effects;
pub mod experience;
pub mod food;
pub mod impulse;
pub mod knockback;
pub mod respawn;
pub mod restore;
pub mod state;
pub mod tick;
pub mod travel;
pub mod waypoint_icon;

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::{GameMode, TextComponent, Vec3};

pub use state::LivingState;
pub use waypoint_icon::WaypointIcon;

use crate::entity::EntityRef;
use crate::world::BlockWorld;

/// A player's abilities as the pipeline reads them (`Abilities`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent abilities"
)]
pub struct Abilities {
    /// `invulnerable` (creative and spectator).
    pub invulnerable: bool,
    /// `flying`.
    pub flying: bool,
    /// `mayfly`.
    pub may_fly: bool,
    /// `instabuild` (creative).
    pub instabuild: bool,
}

/// Whether the flag mutes a sound an entity plays with `Entity.playSound(sound)`. 26.4 calls
/// it where 26.3 calls `playSound(sound, volume, pitch)`, which a player overrides without
/// reading the flag.
pub fn mutes_own_sound(silent: bool) -> bool {
    silent && plank_data::game_data::current() == plank_data::GameVersion::V26_4
}

/// What the living rules read and use around the entity (D22): the port the application
/// implements for a player (and M11 for mobs).
pub trait LivingCtx {
    /// The entity id of the living entity.
    fn entity_id(&self) -> i32;
    /// `LivingEntity.stopSleeping`, which `hurtServer` calls on a sleeping body. Nothing for
    /// a context without sleeping; a player's leaves the bed here and raises
    /// [`LivingEvent::StoppedSleeping`] for the rest.
    fn stop_sleeping(&mut self) {}
    /// What a kind does first in its `hurtServer`, before the living one judges the hit and
    /// also for one it refuses (`Raider.hurtServer`: the raid's bar), `health` being the
    /// body's health before the hit.
    fn hurt_server(&mut self, health: f32) {
        let _ = health;
    }
    /// The level: its rules, environment (difficulty), entity random, block reads and the
    /// entity outbox.
    fn world(&mut self) -> &mut dyn BlockWorld;
    /// The stack in `slot`.
    fn equipment(&self, slot: EquipmentSlot) -> &ItemStack;
    /// The abilities (players; `Abilities::default()` otherwise).
    fn abilities(&self) -> Abilities;
    /// The outbox of the living rules.
    fn events(&mut self) -> &mut LivingEvents;

    /// `LivingEntity.onAttributeUpdated`'s `refreshDimensions` for `minecraft:scale`: the
    /// box follows the new value at once (a mob's cached box; a player's is computed from
    /// the scale where it is used).
    fn on_scale_changed(&mut self, scale: f32) {
        let _ = scale;
    }

    /// The `minecraft:entity_type` key of the living entity (the fire-immunity and entity-type
    /// tag gates).
    fn entity_type(&self) -> &'static str {
        "minecraft:player"
    }
    /// Whether the living entity is a player (`ServerPlayer`'s gates, sounds and packets).
    fn is_player(&self) -> bool {
        true
    }
    /// Whether the living entity is a spectator (`LivingEntity.canFreeze` refuse them).
    fn is_spectator(&self) -> bool {
        false
    }
    /// Whether the living entity is sleeping (`LivingEntity.isSleeping`: a sleeping
    /// position is set; it may not use a portal). False by default.
    fn is_sleeping(&self) -> bool {
        false
    }
    /// Whether the living entity is silent (`Entity.isSilent`). Not every sound reads it: a
    /// player's `playSound(sound, volume, pitch)` does not ([`mutes_own_sound`]).
    fn is_silent(&self) -> bool {
        false
    }
    /// Whether a player carries an entity on a shoulder. False by default.
    fn has_shoulder_entities(&self) -> bool {
        false
    }
    /// Whether the living entity is sneaking (`Entity.isSteppingCarefully`, the shift
    /// key for a player): game events in `#ignore_vibrations_sneaking` carry it so
    /// listeners do not hear them.
    fn sneaking(&self) -> bool {
        false
    }
    /// `Entity.getSoundSource`: the players category by default; a mob overrides it with its
    /// own category.
    fn sound_source(&self) -> crate::world::events::SoundSource {
        crate::world::events::SoundSource::Players
    }
    /// The name the scoreboard knows the living entity by (a player's profile name); `None`
    /// when it has none.
    fn scoreboard_name(&self) -> Option<&str> {
        None
    }
    /// Feet position (the knockback direction).
    fn position(&self) -> Vec3 {
        Vec3::ZERO
    }
    /// Yaw (`hurt_animation`).
    fn yaw(&self) -> f32 {
        0.0
    }
    /// The motion (`getDeltaMovement`).
    fn motion(&self) -> Vec3 {
        Vec3::ZERO
    }
    /// Sets the motion (knockback).
    fn set_motion(&mut self, motion: Vec3) {
        let _ = motion;
    }
    /// On the ground (the knockback's vertical cap).
    fn on_ground(&self) -> bool {
        true
    }
    /// In water (the `water` fall location).
    fn in_water(&self) -> bool {
        false
    }
    /// The permanent `Invulnerable` flag.
    fn invulnerable(&self) -> bool {
        false
    }
    /// `hasClientLoaded` (players: the join and respawn windows refuse every hurt).
    fn client_loaded(&self) -> bool {
        true
    }
    /// Replaces the stack in `slot` (armor durability, the totem): the holder's equipment
    /// detection syncs the change.
    fn set_equipment(&mut self, slot: EquipmentSlot, stack: ItemStack) {
        let _ = (slot, stack);
    }
    /// What the pipeline reads about an entity behind a damage source. The default reads
    /// players from [`BlockWorld::players`] and stored entities from the entity store, without
    /// names or held items.
    fn source_entity(&mut self, entity: EntityRef) -> Option<SourceEntity> {
        default_source_entity(self.world(), entity)
    }

    // M10b (design B11, B33–B36, B45–B47): the shooter's facts and the inventory.

    /// The UUID (a shot projectile's owner, B10).
    fn uuid(&self) -> u128 {
        0
    }
    /// Pitch (`shootFromRotation`, the spear's ray).
    fn pitch(&self) -> f32 {
        0.0
    }
    /// `getMainArm() == HumanoidArm.RIGHT`: which side the entity's main arm is on (a
    /// player's from their client information, synched data 15; a mob's from its
    /// left-handed flag). The default is the right-handed player vanilla assumes
    /// without client information.
    fn main_arm_is_right(&self) -> bool {
        true
    }
    /// The eye position (a player's eyes: feet + 1.62, crouching 1.27).
    fn eye_position(&self) -> Vec3 {
        let feet = self.position();
        Vec3::new(
            feet.x,
            feet.y + crate::interaction::rules::STANDING_EYE_HEIGHT,
            feet.z,
        )
    }
    /// The known movement (`getKnownMovement`: a player's last accepted move delta; B11, B46).
    fn known_movement(&self) -> Vec3 {
        Vec3::ZERO
    }
    /// The stack in inventory slot `slot` (0–35: hotbar then main inventory; `Player
    /// .getProjectile`'s search after the hands, B33). Empty by default.
    fn inventory_item(&self, slot: usize) -> &ItemStack {
        let _ = slot;
        empty_stack()
    }
    /// Replaces the stack in inventory slot `slot` (0–35; ammunition used, B33). A slot that
    /// is also the main hand is the same stack.
    fn set_inventory_item(&mut self, slot: usize, stack: ItemStack) {
        let _ = (slot, stack);
    }
}

/// The empty stack, for the default slot reads.
pub fn empty_stack() -> &'static ItemStack {
    static EMPTY: std::sync::OnceLock<ItemStack> = std::sync::OnceLock::new();
    EMPTY.get_or_init(|| ItemStack::EMPTY)
}

/// An entity behind a damage source, as the pipeline reads it.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the source entity"
)]
pub struct SourceEntity {
    /// Feet position.
    pub position: Vec3,
    /// A living entity (difficulty scaling, combat entry, kill credit).
    pub living: bool,
    /// A player (pvp, kill credit).
    pub player: bool,
    /// A creative player (`DamageSource.isCreativePlayer`).
    pub creative: bool,
    /// The display name (death messages).
    pub name: TextComponent,
    /// The display name of the main-hand item when it has a custom name (the `.item` death
    /// messages); `None` otherwise or for non-living entities.
    pub held_item_name: Option<TextComponent>,
    /// The weapon (`getWeaponItem`: a player's main hand), for Breach.
    pub weapon: ItemStack,
    /// The knockback direction when this entity is the direct entity of a hurt (M10b B16:
    /// the projectile's own hurt knockback direction negated, the `(x, z)` handed to
    /// `knockback`); `None`: the pipeline's default (from the source's position).
    pub hurt_knockback: Option<(f64, f64)>,
    /// The entity is using an item other than its weapon (M10b B41: `getActiveItem` is the
    /// used item while using, the main hand otherwise, and `getSecondsToDisableBlocking`
    /// counts only when the weapon is the active item): a player raising its own shield
    /// with an axe in the main hand does not disable the defender's shield.
    pub using_other_item: bool,
}

/// [`LivingCtx::source_entity`]'s default (also for implementations that adjust it).
pub fn default_source_entity(
    world: &mut dyn BlockWorld,
    entity: EntityRef,
) -> Option<SourceEntity> {
    match entity {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|player| player.entity_id == id)
            .map(|player| SourceEntity {
                position: player.feet,
                living: true,
                player: true,
                creative: player.game_mode == GameMode::Creative,
                name: TextComponent::text(""),
                held_item_name: None,
                weapon: ItemStack::EMPTY,
                hurt_knockback: None,
                using_other_item: false,
            }),
        EntityRef::Stored(id) => world.context_ref().entities.get(id).map(|stored| {
            let living = u16::try_from(stored.base.type_id)
                .ok()
                .and_then(plank_data::entities::entity_type)
                .is_some_and(plank_data::entities::EntityType::is_living);
            SourceEntity {
                position: stored.base.pos,
                living,
                player: false,
                creative: false,
                name: TextComponent::text(""),
                held_item_name: None,
                // M11a (MB): a mob's weapon is its main hand (`getWeaponItem`).
                weapon: match &stored.kind {
                    crate::entity::EntityKind::Mob(mob) => {
                        mob.mob.equipment.get(EquipmentSlot::Mainhand).clone()
                    }
                    // 26.4: a ThrowableBallProjectile's weapon is its item (empty in 26.3).
                    _ => crate::entity::projectile::weapon_of(stored),
                },
                hurt_knockback: crate::entity::projectile::hurt_knockback(stored),
                using_other_item: false,
            }
        }),
    }
}

/// One side effect of the living rules, in the order it happened.
#[derive(Debug, Clone, PartialEq)]
pub enum LivingEvent {
    /// Health, absorption or food changed (the player's `set_health` and synched data). The
    /// pipeline raises it on every `setHealth` call, also when the value stays (Paper's lone
    /// `max_health` snapshot, D33), before the hurt's `damage_event`.
    HealthChanged,
    /// The entity entered combat (`onEnterCombat`: `player_combat_enter` to a player), before
    /// the first hurt's health change.
    CombatEnter,
    /// The entity left combat (`onLeaveCombat`: `player_combat_end` with the duration).
    CombatEnd {
        /// The combat's duration in ticks.
        duration: i32,
    },
    /// `damage_event` to the trackers (and self) after full damage.
    DamageEvent {
        /// The source.
        source: damage::DamageSource,
    },
    /// `hurt_animation` to the player, with the hurt direction's yaw.
    HurtAnimation {
        /// The yaw.
        yaw: f32,
    },
    /// `entity_event` for the entity (2 hurt, 3 death, 35 totem, 67 drowning, ...).
    EntityEvent(i8),
    /// `removeEntitiesOnShoulder`: a player with shoulder entities was hurt or launched
    /// itself with Riptide; they come off unless they only just landed.
    ReleaseShoulders,
    /// A sound at the entity (hurt, death, eating, burp, level-up, ...).
    Sound {
        /// `minecraft:sound_event` registry id.
        sound: u32,
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: f32,
        /// The entity itself does not hear it (the hurt sound for players).
        exclude_self: bool,
    },
    /// The entity died from `source` (death handling follows, D31).
    Died {
        /// The killing source.
        source: damage::DamageSource,
        /// Paper's `silentDeath`: the killing hurt was a partial one inside the damage
        /// cooldown, so the death sound is not played.
        silent: bool,
    },
    /// An effect was added or updated (`update_mob_effect`).
    EffectUpdated {
        /// `minecraft:mob_effect` registry id.
        effect: u32,
        /// The entity that applied the effect (`addEffect(effect, source)`), `None` for
        /// the single-argument form.
        source: Option<crate::entity::EntityRef>,
    },
    /// An effect was removed (`remove_mob_effect`).
    EffectRemoved {
        /// `minecraft:mob_effect` registry id.
        effect: u32,
    },
    /// The motion changed and must be synced (`hurtMarked`).
    MotionChanged,
    /// The player's part of `ServerPlayer.stopSleepInBed` after a hurt woke it: the bed is
    /// already left, the player stands at `pos`. The application sends the wake-up
    /// animation, announces the level's sleep counts and teleports, before the hurt's
    /// packets.
    StoppedSleeping {
        /// Where the player stands.
        pos: Vec3,
        /// Its yaw.
        yaw: f32,
        /// Its pitch.
        pitch: f32,
    },
    /// Paper's immediate `set_health` after a food change (`FoodLevelChangeEvent`: a food
    /// decrement from exhaustion, also at food 0, and every `FoodData.eat`), sent at once with
    /// the current values; the tick's own check still follows (D28, D30).
    HealthSync,
    /// A sound at the entity in `source` (the consume sound of food, D30): heard by everyone
    /// in range, the entity excepted when `exclude_self` (`Player.playSound`).
    SourcedSound {
        /// `minecraft:sound_event` registry id.
        sound: u32,
        /// Category.
        source: crate::world::events::SoundSource,
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: f32,
        /// The entity itself does not hear it (`Player.playSound` passes the player as the
        /// excepted entity).
        exclude_self: bool,
    },
    /// `entity_event` to the player itself only (9: the item use finished, D30).
    OwnEntityEvent(i8),
    // M10b (design B35, B40, B41, B45–B47).
    /// `addCooldown(group, ticks)` and its `cooldown` packet to the player (a disabled
    /// shield's group, B41).
    ItemCooldown {
        /// The cooldown group.
        group: String,
        /// Its length in ticks.
        ticks: i32,
    },
    /// `stopUsingItem` (a disabled shield, B41): the use state and the living flags.
    StopUsingItem,
    /// A sound at `pos` heard by the players in range, the entity itself left out when
    /// `except_self` (the spear's use sound to others, B46; the shield's block sound to all,
    /// B40).
    OthersSound {
        /// `minecraft:sound_event` registry id.
        sound: u32,
        /// Category.
        source: crate::world::events::SoundSource,
        /// Where.
        pos: Vec3,
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: f32,
        /// The entity itself does not hear it.
        except_self: bool,
    },
    /// A sound at `pos` heard by every player in range, also from a silent entity
    /// (`level.playSound` without an excepted player: the second Thorns sound).
    LevelSound {
        /// `minecraft:sound_event` registry id.
        sound: u32,
        /// Category.
        source: crate::world::events::SoundSource,
        /// Where.
        pos: Vec3,
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: f32,
    },
    /// An inline sound at `pos` (`Holder.Direct`: a resource pack's own event): the direct
    /// event with its optional fixed range, in `source`, heard by everyone in range, the
    /// entity itself left out when `except_self`.
    DirectSound {
        /// The inline event.
        sound: crate::world::events::DirectSound,
        /// Category.
        source: crate::world::events::SoundSource,
        /// Where.
        pos: Vec3,
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: f32,
        /// The entity itself does not hear it.
        except_self: bool,
        /// Played by the level (`level.playSound`, like [`LivingEvent::LevelSound`]) rather
        /// than by the entity: a silent entity plays it too.
        level_played: bool,
    },
    /// The entity's motion goes to its trackers only (not to a player itself) at once: a
    /// partial shield block's push of the defender (B40), a jab's knockback (B45).
    MotionToTrackers(Vec3),
    /// A stack thrown from the hand (`LivingEntity.drop`): the application swings the main
    /// hand for the viewers and spawns the item (a bundle's dropped entry).
    DropItem {
        /// The stack.
        stack: ItemStack,
    },
    /// The awards queued so far go out now, before the events behind this one: a player
    /// hurt that a shield blocked in full fires its hurt triggers inside the hurt (Paper's
    /// duplicate trigger point), so their advancement updates and announcements precede
    /// the block sound the hurt's tail plays.
    FlushAwards,
}

/// The outbox of the living rules.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LivingEvents {
    events: Vec<LivingEvent>,
}

impl LivingEvents {
    /// An empty outbox.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends an event.
    pub fn push(&mut self, event: LivingEvent) {
        self.events.push(event);
    }

    /// The events not taken yet, in order.
    pub fn events(&self) -> &[LivingEvent] {
        &self.events
    }

    /// Removes and returns every event, in order.
    pub fn take(&mut self) -> Vec<LivingEvent> {
        std::mem::take(&mut self.events)
    }
}
