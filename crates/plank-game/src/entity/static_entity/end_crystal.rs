//! End crystals (M11c2 DF): the static crystal's beam target and its destruction.
//!
//! A crystal is M10's stored static entity: its saved keys (`beam_target` or the older
//! `BeamTarget`, `ShowBottom`) live in `StaticEntity::raw`, and its `Invulnerable` flag in
//! the base entity. The dragon fight (in the application) owns when a crystal explodes and
//! what the fight does about it; this module has the crystal's own rules:
//!
//! * [`destroy`] is `EndCrystal.hurtServer`: an invulnerable crystal refuses the hit; any
//!   other is removed and explodes with power 6, no fire and the block interaction (the
//!   explosion drops what it breaks, as vanilla's `Level.ExplosionInteraction.BLOCK` does).
//!   The explosion has no source entity left (the crystal is gone), so its damage is the
//!   plain `minecraft:explosion`; vanilla names the crystal, then the player that hit it.
//! * [`set_beam_target`] is `setBeamTarget`, which the fight uses for the respawn ritual.
//! * [`tick`] is `EndCrystal.tick`'s server part: in the end (where the dragon fight is) the
//!   crystal's block becomes fire while it is air. The crystal's `time` field (a random start
//!   counted up, which only feeds the client's bottom-face animation) is not saved and not
//!   modelled, and the base tick's block effects and portal are not run for static entities.

use plank_types::{BlockPos, Vec3};

use crate::entity::{Entity, EntityKind, RemovalReason};
use crate::world::BlockWorld;
use crate::world::explosion::{self, ExplosionDamage, ExplosionParams, ExplosionVisuals};

use super::StaticKind;

/// The saved beam target key (`beam_target`; `BeamTarget` is the pre-26 form).
pub const BEAM_TARGET: &str = "beam_target";
/// The older beam target key.
pub const LEGACY_BEAM_TARGET: &str = "BeamTarget";

/// Whether `entity` is an end crystal.
pub fn is_end_crystal(entity: &Entity) -> bool {
    matches!(entity.kind, EntityKind::Static(_))
        && StaticKind::of_type(entity.base.type_id) == Some(StaticKind::EndCrystal)
}

/// The beam target of the stored crystal `entity` (`getBeamTarget`), the older compound key
/// included.
pub fn beam_target(entity: &Entity) -> Option<BlockPos> {
    let EntityKind::Static(stored) = &entity.kind else {
        return None;
    };
    stored
        .raw
        .get(BEAM_TARGET)
        .or_else(|| stored.raw.get(LEGACY_BEAM_TARGET))
        .and_then(super::block_pos_tag)
}

/// `setBeamTarget` of the crystal `id`: writes the key (dropping the older one).
pub fn set_beam_target(world: &mut dyn BlockWorld, id: i32, target: Option<BlockPos>) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let EntityKind::Static(stored) = &mut entity.kind else {
        return;
    };
    stored.raw.remove(LEGACY_BEAM_TARGET);
    match target {
        Some(pos) => {
            stored.raw.insert(BEAM_TARGET, vec![pos.x, pos.y, pos.z]);
        }
        None => {
            stored.raw.remove(BEAM_TARGET);
        }
    }
}

/// `setPermanentlyInvulnerable` of the crystal `id`: the saved `Invulnerable` flag (Paper's
/// permanent invulnerability is the entity's).
pub fn set_invulnerable(world: &mut dyn BlockWorld, id: i32, invulnerable: bool) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    entity.base.invulnerable = invulnerable;
    let EntityKind::Static(stored) = &mut entity.kind else {
        return;
    };
    if invulnerable {
        stored.raw.insert("Invulnerable", true);
    } else {
        stored.raw.remove("Invulnerable");
    }
}

/// `EndCrystal.hurtServer` of the crystal `id`: `None` when it is not a crystal or refuses
/// the hit (invulnerable); otherwise the crystal is removed and explodes, and the centre is
/// returned.
pub fn destroy(world: &mut dyn BlockWorld, id: i32) -> Option<Vec3> {
    let (pos, invulnerable) = {
        let entity = world.context_ref().entities.get(id)?;
        if !is_end_crystal(entity) {
            return None;
        }
        (entity.base.pos, entity.base.invulnerable)
    };
    if invulnerable {
        return None;
    }
    crate::entity::remove_entity(world, id, RemovalReason::Killed);
    let interaction = explosion::block_interaction(&world.context_ref().rules);
    explosion::explode(
        world,
        ExplosionParams {
            center: pos,
            radius: 6.0,
            fire: false,
            interaction,
            // The crystal is gone: it is nobody's victim and has no owner.
            source: None,
            damage_source: None,
            damage: ExplosionDamage::DEFAULT,
            particles: ExplosionVisuals::DEFAULT,
            sets_impulse: false,
        },
    );
    Some(pos)
}

/// `EndCrystal.tick`'s server part: in the end (the dimension whose level has the dragon
/// fight) the crystal's own block becomes fire when it is air, so the crystal stands in it
/// (`setBlockAndUpdate`, the fire state for the position).
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    if world.context_ref().environment.dimension != "minecraft:the_end" {
        return;
    }
    let pos = entity.base.block_pos();
    if !plank_data::blocks::is_air(world.state(pos)) {
        return;
    }
    let fire = crate::fire::place::get_state(world.as_dyn(), pos);
    world.set_block_default(pos, fire, crate::world::flags::UpdateFlags::ALL);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    /// A stored crystal at `pos` with beam target `beam`.
    fn crystal(world: &mut MemoryWorld, pos: Vec3, beam: Option<BlockPos>) -> i32 {
        let type_id = crate::entity::types::type_id("minecraft:end_crystal").unwrap();
        let mut raw = plank_nbt::Compound::new()
            .with("id", "minecraft:end_crystal")
            .with("ShowBottom", true);
        if let Some(beam) = beam {
            raw.insert(BEAM_TARGET, vec![beam.x, beam.y, beam.z]);
        }
        let base =
            crate::entity::EntityBase::new(0, u128::from(pos.x.to_bits()), type_id, pos, 2.0, 2.0);
        let entity = Entity {
            base,
            kind: EntityKind::Static(crate::entity::static_entity::StaticEntity { raw }),
        };
        world.context().entities.add(entity)
    }

    #[test]
    fn beam_target_reads_and_writes_both_keys() {
        let mut world = MemoryWorld::new();
        let id = crystal(
            &mut world,
            Vec3::new(0.5, 64.0, 0.5),
            Some(BlockPos::new(1, 2, 3)),
        );
        let entity = world.context_ref().entities.get(id).unwrap();
        assert!(is_end_crystal(entity));
        assert_eq!(beam_target(entity), Some(BlockPos::new(1, 2, 3)));
        set_beam_target(&mut world, id, None);
        assert_eq!(
            beam_target(world.context_ref().entities.get(id).unwrap()),
            None
        );
        set_beam_target(&mut world, id, Some(BlockPos::new(-4, 5, 6)));
        assert_eq!(
            beam_target(world.context_ref().entities.get(id).unwrap()),
            Some(BlockPos::new(-4, 5, 6))
        );
    }

    #[test]
    fn an_invulnerable_crystal_refuses_and_another_explodes() {
        let mut world = MemoryWorld::new();
        let id = crystal(&mut world, Vec3::new(0.5, 64.0, 0.5), None);
        set_invulnerable(&mut world, id, true);
        assert_eq!(destroy(&mut world, id), None);
        assert!(world.context_ref().entities.get(id).is_some());
        set_invulnerable(&mut world, id, false);
        assert_eq!(destroy(&mut world, id), Some(Vec3::new(0.5, 64.0, 0.5)));
        assert!(world.context_ref().entities.get(id).is_none());
        let exploded = world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|event| {
                matches!(
                    event,
                    crate::entity::events::EntityEvent::Explode(outcome)
                        if (outcome.radius - 6.0).abs() < f32::EPSILON
                            && outcome.visuals.block_particles
                )
            });
        // The explosion is queued for the client, with its block particles.
        assert!(exploded);
    }

    #[test]
    fn another_static_entity_is_not_a_crystal() {
        let mut world = MemoryWorld::new();
        let type_id = crate::entity::types::type_id("minecraft:armor_stand").unwrap();
        let base = crate::entity::EntityBase::new(0, 7, type_id, Vec3::ZERO, 0.5, 1.8);
        let entity = Entity {
            base,
            kind: EntityKind::Static(crate::entity::static_entity::StaticEntity {
                raw: plank_nbt::Compound::new().with("id", "minecraft:armor_stand"),
            }),
        };
        let id = world.context().entities.add(entity);
        assert!(!is_end_crystal(
            world.context_ref().entities.get(id).unwrap()
        ));
        assert_eq!(destroy(&mut world, id), None);
    }

    /// `EndCrystal.tick`: in the end the crystal's own block becomes fire while it is air;
    /// in another dimension or over a non-air block nothing is placed.
    #[test]
    fn the_crystal_places_fire_below_it_in_the_end() {
        let mut world = MemoryWorld::new();
        world.context().environment.dimension = "minecraft:the_end";
        // A floor under the crystal, as the obsidian of a spike or the bedrock of the portal.
        world.put(
            BlockPos::new(0, 63, 0),
            crate::blocks::families::state::default_of("minecraft:obsidian").unwrap(),
        );
        let id = crystal(&mut world, Vec3::new(0.5, 64.0, 0.5), None);
        crate::entity::static_entity::tick(&mut world, id);
        assert_eq!(
            crate::blocks::families::state::name(world.state(BlockPos::new(0, 64, 0))),
            "minecraft:fire"
        );
        // A block there stays.
        world.put(
            BlockPos::new(0, 64, 0),
            crate::blocks::families::state::default_of("minecraft:stone").unwrap(),
        );
        crate::entity::static_entity::tick(&mut world, id);
        assert_eq!(
            crate::blocks::families::state::name(world.state(BlockPos::new(0, 64, 0))),
            "minecraft:stone"
        );
        // Outside the end the crystal places nothing.
        let mut world = MemoryWorld::new();
        let id = crystal(&mut world, Vec3::new(0.5, 64.0, 0.5), None);
        crate::entity::static_entity::tick(&mut world, id);
        assert!(plank_data::blocks::is_air(
            world.state(BlockPos::new(0, 64, 0))
        ));
    }
}
