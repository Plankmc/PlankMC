//! `minecraft:evoker_fangs` (M11c1 SK seam: the record and its codec; IS implements the tick,
//! the bite and the evoker's spell).
//!
//! **Tick** ([`tick`]): the warmup counts down every tick; below 0 the fangs are armed: at -8
//! every living entity in the box inflated by 0.2 in x and z takes 6 magic damage (not the
//! owner, an invulnerable or dead one, or one allied to the owner), entity event 4 goes out
//! once (the client's bite), and 22 ticks after arming the fangs are discarded. Damage is
//! `indirect_magic` with the owner as the cause, or plain `magic` without an owner. The
//! owner's post-attack enchantment effects are not applied (evokers hold no weapon).
//!
//! Saved keys (`addAdditionalSaveData`): `Warmup` (an int), then `Owner` (a UUID, omitted
//! without an owner). Until IS turns [`SIMULATED`] on, a stored fangs entity stays an opaque
//! record.

use plank_nbt::Compound;

use super::mob::MobCtx;
use super::players::PlayerPort;
use super::{Entity, EntityBase, EntityKind, EntityRef};
use crate::entity::ai::LivingFacts;
use crate::living::damage::DamageSource;

/// The bite's magic damage.
const DAMAGE: f32 = 6.0;
/// Entity event 4: the client's bite.
const SPIKE_EVENT: i8 = 4;

/// `EvokerFangs.ATTACK_DURATION`: the ticks the fangs live once they bite.
pub const ATTACK_DURATION: i32 = 20;
/// `LIFE_OFFSET`.
pub const LIFE_OFFSET: i32 = 2;
/// `ATTACK_TRIGGER_TICKS`.
pub const ATTACK_TRIGGER_TICKS: i32 = 14;

/// The keys the fangs' codec owns.
pub const KEYS: &[&str] = &["Warmup", "Owner"];

/// Whether stored fangs become records (IS turns it on).
pub const SIMULATED: bool = true;

/// The fangs' record (`EvokerFangs`'s fields).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EvokerFangs {
    /// `warmupDelayTicks` (`Warmup`).
    pub warmup: i32,
    /// `sentSpikeEvent` (not saved).
    pub sent_spike_event: bool,
    /// `lifeTicks` (not saved).
    pub life_ticks: i32,
    /// `owner` (`Owner`): the evoker's UUID.
    pub owner: Option<u128>,
}

impl EvokerFangs {
    /// The fresh record (`lifeTicks` 22).
    pub fn new(warmup: i32, owner: Option<u128>) -> Self {
        Self {
            warmup,
            sent_spike_event: false,
            life_ticks: ATTACK_DURATION + LIFE_OFFSET,
            owner,
        }
    }

    /// `readAdditionalSaveData`.
    pub fn load(stored: &Compound) -> Self {
        Self::new(
            stored.int("Warmup").unwrap_or(0),
            read_uuid(stored, "Owner"),
        )
    }

    /// `addAdditionalSaveData`.
    pub fn save(&self, out: &mut Compound) {
        out.insert("Warmup", self.warmup);
        if let Some(owner) = self.owner {
            out.insert("Owner", super::item::uuid_tag(owner));
        }
    }
}

/// Decodes stored fangs (the common keys, then the fangs' own).
pub fn decode(stored: &Compound, type_id: i32) -> Option<Box<Entity>> {
    let base: EntityBase = super::nbt::decode_common(stored, type_id, KEYS)?;
    Some(Box::new(Entity {
        base,
        kind: EntityKind::Fangs(EvokerFangs::load(stored)),
    }))
}

/// The fangs' constructor at `pos` (`EvokerFangs(level, x, y, z, rotation, warmup, owner)`):
/// a new id and the UUID drawn from `E`, the yaw in degrees from `rotation` (radians); added
/// as a fresh entity. Its id, `None` when the type is unknown.
pub fn spawn(
    world: &mut dyn crate::world::BlockWorld,
    pos: plank_types::Vec3,
    rotation: f32,
    warmup: i32,
    owner: Option<u128>,
) -> Option<i32> {
    let type_id = super::types::type_id("minecraft:evoker_fangs")?;
    let info = super::types::info(type_id)?;
    let context = world.context();
    let id = context.entity_ids.next();
    let uuid = crate::util::uuid::insecure_uuid(&mut context.entity_random);
    let mut base = EntityBase::new(id, uuid, type_id, pos, info.width, info.height);
    let yaw = rotation * (180.0_f32 / std::f32::consts::PI);
    base.yaw = yaw;
    base.old_yaw = yaw;
    Some(super::add_fresh_entity(
        world,
        Entity {
            base,
            kind: EntityKind::Fangs(EvokerFangs::new(warmup, owner)),
        },
    ))
}

/// `Entity.isAlliedTo` for the fangs' owner and a living `victim` (teams are not modelled): an
/// `#illager_friends` victim of an illager owner, an illager victim of an owner in that tag,
/// or a vex whose owner is the owner.
fn allied(cx: &MobCtx<'_>, owner: EntityRef, victim: &LivingFacts) -> bool {
    let EntityRef::Stored(owner_id) = owner else {
        return false;
    };
    let Some(owner_entity) = cx.world.context_ref().entities.get(owner_id) else {
        return false;
    };
    let owner_type = owner_entity.base.type_id;
    let owner_illager =
        matches!(&owner_entity.kind, EntityKind::Mob(mob) if mob.species.is_illager());
    if owner_illager && super::mob::kinds::illager::considers_as_ally(victim.type_id) {
        return true;
    }
    let EntityRef::Stored(victim_id) = victim.entity else {
        return false;
    };
    let Some(victim_entity) = cx.world.context_ref().entities.get(victim_id) else {
        return false;
    };
    let EntityKind::Mob(mob) = &victim_entity.kind else {
        return false;
    };
    if let super::mob::species::Species::Vex(vex) = &mob.species
        && vex.owner == Some(owner_entity.base.uuid)
    {
        return true;
    }
    mob.species.is_illager() && super::mob::kinds::illager::considers_as_ally(owner_type)
}

/// `EvokerFangs.dealDamageTo(entity)`.
fn deal_damage(cx: &mut MobCtx<'_>, id: i32, owner: Option<EntityRef>, victim: &LivingFacts) {
    if !victim.alive || victim.invulnerable || Some(victim.entity) == owner {
        return;
    }
    let source = match owner {
        None => DamageSource {
            kind: "minecraft:magic".to_owned(),
            direct: Some(EntityRef::Stored(id)),
            causing: None,
            position: None,
        },
        Some(owner) => {
            if allied(cx, owner, victim) {
                return;
            }
            DamageSource {
                kind: "minecraft:indirect_magic".to_owned(),
                direct: Some(EntityRef::Stored(id)),
                causing: Some(owner),
                position: None,
            }
        }
    };
    cx.hurt(victim.entity, &source, DAMAGE);
}

/// The fangs' tick (see the module documentation).
pub fn tick(world: &mut dyn crate::world::BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let EntityKind::Fangs(fangs) = &mut entity.kind else {
        return;
    };
    fangs.warmup -= 1;
    if fangs.warmup >= 0 {
        return;
    }
    let (warmup, owner_uuid) = (fangs.warmup, fangs.owner);
    let sent = fangs.sent_spike_event;
    let bounds = entity.base.bounding_box();
    if warmup == -8 {
        let mut cx = MobCtx {
            world: &mut *world,
            players: &mut *players,
            id,
        };
        let owner = owner_uuid.and_then(|uuid| {
            super::projectile::resolve_uuid(cx.world.as_dyn(), &*cx.players, uuid)
        });
        let area = [
            bounds[0] - 0.2,
            bounds[1],
            bounds[2] - 0.2,
            bounds[3] + 0.2,
            bounds[4],
            bounds[5] + 0.2,
        ];
        for victim in cx.living_in(&area, &mut |_| true) {
            deal_damage(&mut cx, id, owner, &victim);
        }
    }
    let Some(EntityKind::Fangs(fangs)) = world.context().entities.get_mut(id).map(|e| &mut e.kind)
    else {
        return;
    };
    if !sent {
        fangs.sent_spike_event = true;
        world
            .context()
            .events
            .entities
            .push(super::events::EntityEvent::EntityEvent {
                id,
                event: SPIKE_EVENT,
            });
    }
    let Some(EntityKind::Fangs(fangs)) = world.context().entities.get_mut(id).map(|e| &mut e.kind)
    else {
        return;
    };
    fangs.life_ticks -= 1;
    if fangs.life_ticks < 0 {
        super::remove_entity(world, id, super::RemovalReason::Discarded);
    }
}

/// `UUIDUtil.CODEC`'s four ints, most significant first.
fn read_uuid(stored: &Compound, key: &str) -> Option<u128> {
    match stored.int_array(key)? {
        parts @ [_, _, _, _] => Some(parts.iter().fold(0u128, |acc, part| {
            (acc << 32) | u128::from(part.cast_unsigned())
        })),
        _ => None,
    }
}
