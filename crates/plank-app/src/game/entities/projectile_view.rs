//! The trackers' view of projectiles and area effect clouds (M10b design B5, B16): the
//! `add_entity` data (the owner's entity id, 0 without one), the arrows' position-and-rotation
//! rule, the hurting projectiles' `projectile_power` bundles, the item projectiles' stack in the
//! bundle and again at the first update, the crossbow arrows' flags and pierce level, the
//! crossbow fireworks' shot-at-angle data, and the clouds' radius, waiting and particle.
//!
//! The outbox's `sound_entity` (118, the trident's throw and Riptide) and `game_event` to one
//! player (6, an arrow that hit another player, to its owner) are sent here too
//! ([`ServerState::send_projectile_event`]).
//!
//! # The view
//!
//! A projectile's or cloud's view is the generic one (the base's synched values) plus the
//! values vanilla keeps in the kind's synched data and Plank in the kind's fields
//! ([`kind_values`]; a value the base's data holds wins, so a rule that writes one there keeps
//! working). The tracker ([`Pairing`]'s M10b fields, `tracking/generic.rs`) then:
//!
//! * resolves the owner's entity id at every pairing (`getOwner` in `getAddEntityPacket`:
//!   owners are UUIDs, B10; a player owner in the level, else 0 — record owners need mobs,
//!   M11);
//! * moves arrows, spectral arrows and tridents with position and rotation at every update;
//! * bundles a hurting projectile's motion with `projectile_power` (its `accelerationPower`:
//!   a summoned wind charge 0.1; a thrown one never changes its motion, so sends none);
//! * sends the kind's values again with the first update (the creation set them: Paper's
//!   thrown item stack, X1 S2) and later whenever they change (an arrow landing: in ground,
//!   no crit; a cloud's radius and waiting flag).
//!
//! Values per kind: arrows index 8 (flags: crit 1, no physics 2), 9 (pierce level), 10 (in
//! ground), arrows 11 (the potion colour, −1 without contents), tridents 11 (Loyalty) and 12
//! (foil); thrown items and fireballs 8 (the stack, always sent: vanilla's stack is never the
//! default object); fireworks 8 (the stack), 9 (the gliding player it is attached to), 10
//! (shot at angle); clouds 8 (radius), 9 (waiting: after its first tick while younger than
//! its wait time), 10 (the custom particle, else `entity_effect` in the potion colour).

use plank_game::entity::cloud::AreaEffectCloud;
use plank_game::entity::events::EntityEvent;
use plank_game::entity::projectile::{ArrowState, ProjectileKind};
use plank_game::entity::store::EntityStore;
use plank_game::entity::{Entity, EntityKind};
use plank_items::ItemStack;
use plank_items::components::potion::PotionContents;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::ops::NbtOps;
use plank_nbt::Tag;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::entity::SoundEntity;
use plank_protocol::packets::play::particles::{ParticleOptions, particle_type};
use plank_protocol::packets::play::{EntityDataItem, EntityDataValue, GameEvent, SoundEventRef};
use plank_protocol::types::VarInt;
use plank_types::Vec3;
use rustc_hash::FxHashMap;

use super::super::ServerState;
use super::super::player::Player;
use super::super::tracking::EntityView;
use super::player_port::DEFERRED_DEATH_EVENT;
use super::{encode, generic_view, tracking_range, type_info};

/// `PotionContents.BASE_POTION_COLOR`: the colour of contents without a visible effect.
const BASE_POTION_COLOR: i32 = -13_083_194;
/// `Arrow.NO_EFFECT_COLOR`.
const NO_EFFECT_COLOR: i32 = -1;
/// `AbstractArrow.FLAG_CRIT`.
const FLAG_CRIT: u8 = 1;
/// `AbstractArrow.FLAG_NOPHYSICS`.
const FLAG_NO_PHYSICS: u8 = 2;
/// A cloud's default radius (`DATA_RADIUS`).
const DEFAULT_CLOUD_RADIUS: f32 = 3.0;
/// The default particle's colour (`ColorParticleOption.create(ENTITY_EFFECT, -1)`).
const DEFAULT_PARTICLE_COLOR: u32 = 0xFFFF_FFFF;

/// The tracker view of a projectile or a cloud, `None` for another kind or a type that is
/// never tracked; see the module documentation.
pub(super) fn view(entity: &Entity) -> Option<EntityView> {
    let range = tracking_range(type_info(entity.base.type_id)?.tracking)?;
    let mut view = generic_view(entity, range);
    let kind: Vec<(EntityDataItem, bool)> = kind_values(entity)
        .into_iter()
        .filter(|(value, _)| entity.base.data.get(value.index).is_none())
        .collect();
    if !kind.is_empty() {
        let shown: Vec<EntityDataItem> = kind
            .iter()
            .filter(|(_, default)| !default)
            .map(|(value, _)| value.clone())
            .collect();
        view.data = merged(&view.data, &shown);
        view.pairing.kind_values = Some(kind.into_iter().map(|(value, _)| value).collect());
    }
    match &entity.kind {
        EntityKind::Projectile(projectile) => {
            view.pairing.owner = projectile.common.owner;
            view.pairing.always_position_and_rotation = projectile.kind.is_arrow();
            view.pairing.projectile_power = match &projectile.kind {
                ProjectileKind::SmallFireball(fireball)
                | ProjectileKind::LargeFireball(fireball) => Some(fireball.acceleration_power),
                ProjectileKind::WindCharge(hurting) => Some(hurting.acceleration_power),
                _ => None,
            };
        }
        EntityKind::AreaEffectCloud(_) => {}
        _ => return None,
    }
    Some(view)
}

/// The `add_entity` data of a projectile or a cloud before the owner is resolved: 0. The
/// owner (a UUID, B10) is resolved by the tracker at every pairing from the view's
/// `Pairing::owner`, where the players are at hand; a cloud's data is always 0 (X1 S11).
pub(super) fn spawn_data(entity: &Entity) -> i32 {
    let _ = entity;
    0
}

/// `base` with every value of `extra` in index order (an extra value replaces one at the same
/// index).
fn merged(base: &[EntityDataItem], extra: &[EntityDataItem]) -> Vec<EntityDataItem> {
    let mut out: Vec<EntityDataItem> = base
        .iter()
        .filter(|v| !extra.iter().any(|e| e.index == v.index))
        .cloned()
        .collect();
    out.extend(extra.iter().cloned());
    out.sort_by_key(|v| v.index);
    out
}

fn item(index: u8, value: EntityDataValue) -> EntityDataItem {
    EntityDataItem { index, value }
}

/// The values the kind keeps in its own fields, each with whether it is the class's default
/// (`getNonDefaultValues` leaves those out of the pairing); see the module documentation.
pub(super) fn kind_values(entity: &Entity) -> Vec<(EntityDataItem, bool)> {
    match &entity.kind {
        EntityKind::Projectile(projectile) => match &projectile.kind {
            ProjectileKind::Arrow(arrow) => {
                let mut values = arrow_values(arrow);
                let color = arrow_color(&arrow.item);
                values.push((
                    item(11, EntityDataValue::Int(color)),
                    color == NO_EFFECT_COLOR,
                ));
                values
            }
            ProjectileKind::SpectralArrow(arrow) => arrow_values(arrow),
            ProjectileKind::Trident(trident) => {
                let mut values = arrow_values(&trident.arrow);
                let loyalty = loyalty(&trident.arrow.item);
                let foil = has_foil(&trident.arrow.item);
                values.push((item(11, EntityDataValue::Byte(loyalty)), loyalty == 0));
                values.push((item(12, EntityDataValue::Boolean(foil)), !foil));
                values
            }
            ProjectileKind::Snowball(thrown)
            | ProjectileKind::Egg(thrown)
            | ProjectileKind::EnderPearl(thrown)
            | ProjectileKind::ExperienceBottle(thrown)
            | ProjectileKind::SplashPotion(thrown)
            | ProjectileKind::LingeringPotion(thrown) => {
                vec![(super::item::stack_value(&thrown.stack), false)]
            }
            ProjectileKind::SmallFireball(fireball) | ProjectileKind::LargeFireball(fireball) => {
                vec![(super::item::stack_value(&fireball.stack), false)]
            }
            ProjectileKind::WindCharge(_) => Vec::new(),
            ProjectileKind::FireworkRocket(firework) => {
                let attached = firework.attached_to.and_then(|id| u32::try_from(id).ok());
                vec![
                    (super::item::stack_value(&firework.stack), false),
                    (
                        item(9, EntityDataValue::OptionalUnsignedInt(attached)),
                        attached.is_none(),
                    ),
                    (
                        item(10, EntityDataValue::Boolean(firework.shot_at_angle)),
                        !firework.shot_at_angle,
                    ),
                ]
            }
        },
        EntityKind::AreaEffectCloud(cloud) => cloud_values(cloud, entity.base.tick_count),
        _ => Vec::new(),
    }
}

/// `AbstractArrow`'s values: flags (crit, no physics), pierce level, in ground.
fn arrow_values(arrow: &ArrowState) -> Vec<(EntityDataItem, bool)> {
    let mut flags = 0;
    if arrow.crit {
        flags |= FLAG_CRIT;
    }
    if arrow.no_physics {
        flags |= FLAG_NO_PHYSICS;
    }
    let pierce = arrow.pierce_level.cast_unsigned();
    vec![
        (item(8, EntityDataValue::Byte(flags)), flags == 0),
        (item(9, EntityDataValue::Byte(pierce)), pierce == 0),
        (
            item(10, EntityDataValue::Boolean(arrow.in_ground)),
            !arrow.in_ground,
        ),
    ]
}

/// A cloud's values: radius, waiting, particle.
fn cloud_values(cloud: &AreaEffectCloud, age: i32) -> Vec<(EntityDataItem, bool)> {
    // `setWaiting` runs in the cloud's own tick: false (the default) before the first.
    let waiting = age > 0 && age < cloud.wait_time;
    let particle = cloud_particle(cloud);
    let default_particle = particle == ParticleOptions::EntityEffect(DEFAULT_PARTICLE_COLOR);
    #[allow(clippy::float_cmp, reason = "vanilla's `equals` of the synched float")]
    let default_radius = cloud.radius == DEFAULT_CLOUD_RADIUS;
    vec![
        (
            item(8, EntityDataValue::Float(cloud.radius)),
            default_radius,
        ),
        (item(9, EntityDataValue::Boolean(waiting)), !waiting),
        (
            item(10, EntityDataValue::Particle(particle)),
            default_particle,
        ),
    ]
}

/// `AreaEffectCloud.updateParticle`: the custom particle, else `entity_effect` in the potion
/// contents' colour made opaque (the base potion colour without contents).
fn cloud_particle(cloud: &AreaEffectCloud) -> ParticleOptions {
    if let Some(custom) = cloud.custom_particle.as_ref().and_then(custom_particle) {
        return custom;
    }
    let color = cloud
        .potion_contents
        .as_ref()
        .and_then(|tag| {
            match ComponentValue::decode(ComponentType::POTION_CONTENTS, &NbtOps, tag) {
                Ok(ComponentValue::PotionContents(contents)) => Some(potion_color(&contents)),
                _ => None,
            }
        })
        .unwrap_or(BASE_POTION_COLOR);
    ParticleOptions::EntityEffect(color.cast_unsigned() | 0xFF00_0000)
}

/// A stored `custom_particle` Plank can send: `entity_effect` with an ARGB int (or four
/// floats, RGBA) or a type without options; `None` for the others (the potion colour then).
fn custom_particle(tag: &Tag) -> Option<ParticleOptions> {
    let (name, options) = match tag {
        Tag::String(name) => (name.as_str(), None),
        Tag::Compound(compound) => match compound.get("type") {
            Some(Tag::String(name)) => (name.as_str(), Some(compound)),
            _ => return None,
        },
        _ => return None,
    };
    let name = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    if name == "minecraft:entity_effect" {
        let color = match options?.get("color")? {
            Tag::Int(color) => color.cast_unsigned(),
            Tag::List(parts) if parts.len() == 4 => {
                let channel = |i: usize| match parts.get(i) {
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "`ARGB.as8BitChannel` of a unit float"
                    )]
                    Some(Tag::Float(v)) => (v.clamp(0.0, 1.0) * 255.0).floor() as u32,
                    _ => 0,
                };
                (channel(3) << 24) | (channel(0) << 16) | (channel(1) << 8) | channel(2)
            }
            _ => return None,
        };
        return Some(ParticleOptions::EntityEffect(color));
    }
    let id = plank_items::registry::id_of("minecraft:particle_type", &name)
        .and_then(|id| i32::try_from(id).ok())?;
    particle_type::SIMPLE
        .contains(&id)
        .then_some(ParticleOptions::Simple(id))
}

/// `Arrow.updateColor`: the colour of the pickup stack's potion contents, −1 without.
fn arrow_color(stack: &ItemStack) -> i32 {
    match stack.get(ComponentType::POTION_CONTENTS) {
        Some(ComponentValue::PotionContents(contents))
            if **contents != PotionContents::default() =>
        {
            potion_color(contents)
        }
        _ => NO_EFFECT_COLOR,
    }
}

/// `PotionContents.getColor`: the custom colour, else the visible effects' colours weighted
/// by amplifier + 1 (integer averages, opaque), else the base potion colour.
pub(super) fn potion_color(contents: &PotionContents) -> i32 {
    if let Some(color) = contents.custom_color {
        return color;
    }
    let mut effects: Vec<(u32, i32, bool)> = Vec::new();
    if let Some(potion) = contents
        .potion
        .and_then(|p| u16::try_from(p.id()).ok())
        .and_then(plank_data::effects::potion)
    {
        effects.extend(
            potion
                .effects
                .iter()
                .map(|e| (u32::from(e.effect), i32::from(e.amplifier), e.visible)),
        );
    }
    effects.extend(
        contents
            .custom_effects
            .iter()
            .map(|e| (e.effect.id(), e.details.amplifier, e.details.show_particles)),
    );
    let (mut r, mut g, mut b, mut total) = (0_i32, 0_i32, 0_i32, 0_i32);
    for (effect, amplifier, visible) in effects {
        let Some(color) = u16::try_from(effect)
            .ok()
            .and_then(plank_data::effects::mob_effect)
            .map(|e| e.color)
        else {
            continue;
        };
        if !visible {
            continue;
        }
        let weight = amplifier + 1;
        let channel = |shift: u32| i32::try_from((color >> shift) & 0xFF).unwrap_or(0);
        r += weight * channel(16);
        g += weight * channel(8);
        b += weight * channel(0);
        total += weight;
    }
    if total == 0 {
        return BASE_POTION_COLOR;
    }
    let argb = 0xFF00_0000_u32
        | ((r / total).cast_unsigned() & 0xFF) << 16
        | ((g / total).cast_unsigned() & 0xFF) << 8
        | ((b / total).cast_unsigned() & 0xFF);
    argb.cast_signed()
}

/// `ThrownTrident.getLoyaltyFromItem`: the stack's `trident_return_acceleration`, clamped to
/// a byte.
fn loyalty(stack: &ItemStack) -> u8 {
    let mut random = plank_game::util::java_random::JavaRandom::new(0);
    let value = plank_game::enchant::process_item_value(
        "trident_return_acceleration",
        stack,
        stack,
        0,
        &mut random,
    );
    u8::try_from(value.clamp(0, 127)).unwrap_or(0)
}

/// `ItemStack.hasFoil`: the glint override, else enchanted.
fn has_foil(stack: &ItemStack) -> bool {
    match stack.get(ComponentType::ENCHANTMENT_GLINT_OVERRIDE) {
        Some(ComponentValue::Bool(glint)) => *glint,
        _ => matches!(
            stack.get(ComponentType::ENCHANTMENTS),
            Some(ComponentValue::Enchantments(e)) if !e.levels.is_empty()
        ),
    }
}

/// `PlayerList.broadcast(except, x, y, z, range, ...)`: `packet` to every player but `except`
/// (an entity id) strictly within `range` of `at`, in connection order.
pub(super) fn broadcast_near(
    players: &mut FxHashMap<ConnectionId, Player>,
    except: Option<i32>,
    at: Vec3,
    range: f64,
    packet: &bytes::Bytes,
) {
    let mut ids: Vec<ConnectionId> = players
        .iter()
        .filter(|(_, p)| Some(p.entity_id()) != except)
        .filter(|(_, p)| p.pos().distance_squared(at) < range * range)
        .map(|(id, _)| *id)
        .collect();
    ids.sort_unstable();
    for id in ids {
        if let Some(player) = players.get_mut(&id) {
            player.send_bytes(packet);
        }
    }
}

/// The packets of [`EntityEvent::SoundEntity`] (`playSound(except, entity, ...)`:
/// `sound_entity` to every player but `except` within `16 × max(volume, 1)` blocks of the
/// entity, a record of `store` or a player) and [`EntityEvent::GameEventTo`] (`game_event`
/// to that player only). Other events send nothing.
pub(super) fn send_event(
    players: &mut FxHashMap<ConnectionId, Player>,
    store: &EntityStore,
    event: &EntityEvent,
    seed: i64,
) {
    match *event {
        EntityEvent::SoundEntity {
            sound,
            source,
            entity,
            volume,
            pitch,
            except,
        } => {
            let at = store.get(entity).map(|e| e.base.pos).or_else(|| {
                players
                    .values()
                    .find(|p| p.entity_id() == entity)
                    .map(Player::pos)
            });
            let Some(at) = at else {
                return;
            };
            let Some(packet) = encode(&SoundEntity {
                sound: SoundEventRef::Registry(i32::try_from(sound).unwrap_or(i32::MAX)),
                source: VarInt(source as i32),
                entity_id: VarInt(entity),
                volume,
                pitch,
                seed,
            }) else {
                return;
            };
            let range = 16.0 * f64::from(volume.max(1.0));
            broadcast_near(players, except, at, range, &packet);
        }
        EntityEvent::GameEventTo {
            player,
            event,
            value,
        } => {
            if let Some(target) = players.values_mut().find(|p| p.entity_id() == player) {
                target.send(&GameEvent {
                    event,
                    param: value,
                });
            }
        }
        _ => {}
    }
}

impl ServerState {
    /// The packets of [`EntityEvent::SoundEntity`] (to the players within the sound's range
    /// of the entity, but `except`) and [`EntityEvent::GameEventTo`] (to that player only);
    /// the player port's death marker runs the deferred death instead
    /// (`entities::player_port`).
    pub(super) fn send_projectile_event(&mut self, event: &EntityEvent) {
        if let EntityEvent::GameEventTo {
            player,
            event: DEFERRED_DEATH_EVENT,
            value,
        } = *event
        {
            self.deferred_death(player, value != 0.0);
            return;
        }
        let seed = self.block_changes.next_seed();
        send_event(
            &mut self.players,
            &self.block_changes.context.entities,
            event,
            seed,
        );
    }
}

#[cfg(test)]
mod tests;
