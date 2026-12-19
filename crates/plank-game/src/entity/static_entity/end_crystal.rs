//! End crystals (M11c2 DF): the static crystal's beam target and its destruction.
//!
//! A crystal is M10's stored static entity: its saved keys (`beam_target` or the older
//! `BeamTarget`, `ShowBottom`) live in `StaticEntity::raw`, and its `Invulnerable` flag in
//! the base entity. The dragon fight (in the application) owns when a crystal explodes and
//! what the fight does about it; this module has the crystal's own rules:
//!
//! * [`destroy`] is `EndCrystal.hurtServer`'s entity rules: an invulnerable crystal (unless
//!   the hit bypasses invulnerability or comes from a creative player), a fire-tagged hit,
//!   or one hit by the ender dragon, refuses; any other is removed and, when the source is not an
//!   explosion, explodes with power 6, no fire and the block interaction (the explosion drops
//!   what it breaks, as vanilla's `Level.ExplosionInteraction.BLOCK` does), its damage source
//!   naming the crystal and the source's cause. An explosion only removes it (the fight hears
//!   about it through [`hurt`]).
//! * [`hurt`] is the crystal's `hurtServer` in the entity pipeline: the rules above, then the
//!   end fight's `onDestroyedBy` signal (a [`crate::world::EndFightEvent::CrystalDestroyed`]).
//! * [`set_beam_target`] is `setBeamTarget`, which the fight uses for the respawn ritual.
//! * [`tick`] is `EndCrystal.tick`'s server part: in the end (where the dragon fight is) the
//!   crystal's block becomes fire while it is air. The crystal's `time` field (a random start
//!   counted up, which only feeds the client's bottom-face animation) is not saved and not
//!   modelled, and the base tick's block effects and portal are not run for static entities.

use plank_types::{BlockPos, Vec3};

use crate::entity::{Entity, EntityKind, EntityRef, RemovalReason};
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;
use crate::world::EndFightEvent;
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

/// `EndCrystal.hurtServer`'s entity rules: `None` when it is not a crystal or refuses the hit
/// (invulnerable, or the source's entity is the ender dragon); otherwise the crystal is
/// removed, explodes when the source is not an explosion, and its centre is returned.
pub fn destroy(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) -> Option<Vec3> {
    let (pos, invulnerable) = {
        let entity = world.context_ref().entities.get(id)?;
        if !is_end_crystal(entity) {
            return None;
        }
        (entity.base.pos, entity.base.invulnerable)
    };
    // `Entity.isInvulnerableToBase` for this fire-immune type: permanent invulnerability
    // is bypassed by `#bypasses_invulnerability` and by a creative player's hit, and a
    // `#is_fire` source never hurts.
    if invulnerable
        && !source.is_tagged("minecraft:bypasses_invulnerability")
        && !super::is_creative_player(world.as_dyn(), source.causing)
    {
        return None;
    }
    if source.is_tagged("minecraft:is_fire") {
        return None;
    }
    if source
        .causing
        .is_some_and(|entity| is_dragon(world.as_dyn(), entity))
    {
        return None;
    }
    crate::entity::remove_entity(world, id, RemovalReason::Killed);
    // `if (!source.is(DamageTypeTags.IS_EXPLOSION))`: only a crystal hurt by something else
    // explodes; the damage source names the crystal and the source's cause.
    if !source.is_tagged("minecraft:is_explosion") {
        let mut explosion_source = DamageSource::of(if source.causing.is_some() {
            "minecraft:player_explosion"
        } else {
            "minecraft:explosion"
        });
        explosion_source.direct = Some(EntityRef::Stored(id));
        explosion_source.causing = source.causing;
        // The crystal is removed already, so the store cannot resolve the direct entity's
        // position for a victim: carry it on the source, as the official fallback to the
        // removed entity's position does (shields read it).
        explosion_source.position = Some(pos);
        let interaction = explosion::block_interaction(&world.context_ref().rules);
        explosion::explode(
            world,
            ExplosionParams {
                center: pos,
                radius: 6.0,
                fire: false,
                interaction,
                source: None,
                damage_source: Some(explosion_source),
                damage: ExplosionDamage::DEFAULT,
                particles: ExplosionVisuals::DEFAULT,
                sets_impulse: false,
            },
        );
    }
    Some(pos)
}

/// `EndCrystal.hurtServer` in the entity pipeline: [`destroy`]'s rules, then the end fight's
/// `onDestroyedBy`. The dragon part runs here, inside the hurt, as officially (the fight
/// manager's own reactions — the ritual abort and the crystal count — still reach the
/// application through the queued [`EndFightEvent::CrystalDestroyed`]). Whether the hurt
/// counted.
pub fn hurt(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    if !is_end_crystal(entity) {
        return false;
    }
    let (uuid, pos) = (entity.base.uuid, entity.base.pos);
    if destroy(world, id, source).is_none() {
        return false;
    }
    // `onDestroyedBy`: only the end has the dragon fight that reacts.
    if world.context_ref().environment.dimension == "minecraft:the_end" {
        let player = match source.causing {
            Some(EntityRef::Player(id)) => Some(id),
            _ => None,
        };
        // The dragon the fight owns is told now, while its healing link still points at
        // this crystal: its next tick would clear the link (the crystal is gone) and the
        // 10 head damage would never land. The fight-linked dragons are the fight's own
        // (the application attaches the link); normally there is one.
        let dragons: Vec<i32> = {
            let entities = &world.context_ref().entities;
            entities
                .iter()
                .filter(|entity| {
                    entity.base.is_alive()
                        && crate::entity::mob::kinds::ender_dragon::record::is_dragon(entity)
                        && crate::entity::mob::kinds::ender_dragon::record::of(
                            world.as_dyn(),
                            entity.base.id,
                        )
                        .is_some_and(|data| data.fight.is_some())
                })
                .map(|entity| entity.base.id)
                .collect()
        };
        let mut dragon_told = false;
        for dragon in dragons {
            crate::entity::mob::kinds::ender_dragon::on_crystal_destroyed(
                &mut *world,
                dragon,
                id,
                pos,
                player,
            );
            dragon_told = true;
        }
        world
            .context()
            .end_fight_events
            .push(EndFightEvent::CrystalDestroyed {
                id,
                uuid,
                pos,
                player,
                dragon_told,
            });
    }
    true
}

/// Whether `entity` is an ender dragon (`source.getEntity() instanceof EnderDragon`).
fn is_dragon(world: &dyn BlockWorld, entity: EntityRef) -> bool {
    let EntityRef::Stored(id) = entity else {
        return false;
    };
    world.context_ref().entities.get(id).is_some_and(|entity| {
        matches!(
            &entity.kind,
            EntityKind::Mob(mob)
                if matches!(
                    mob.species,
                    crate::entity::mob::species::Species::EnderDragon(_)
                )
        )
    })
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
        let source = DamageSource::of("minecraft:player_attack");
        set_invulnerable(&mut world, id, true);
        assert_eq!(destroy(&mut world, id, &source), None);
        assert!(world.context_ref().entities.get(id).is_some());
        set_invulnerable(&mut world, id, false);
        assert_eq!(
            destroy(&mut world, id, &source),
            Some(Vec3::new(0.5, 64.0, 0.5))
        );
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

    /// An explosion removes the crystal without a second explosion, tells the end fight,
    /// and the ender dragon as the source refuses the hit.
    #[test]
    fn an_explosion_hurts_without_exploding_and_the_dragon_refuses() {
        let mut world = MemoryWorld::new();
        world.context().environment.dimension = "minecraft:the_end";
        let id = crystal(&mut world, Vec3::new(0.5, 64.0, 0.5), None);
        let source = DamageSource::of("minecraft:explosion");
        assert!(hurt(&mut world, id, &source));
        assert!(world.context_ref().entities.get(id).is_none());
        assert!(
            !world
                .context_ref()
                .events
                .entities
                .events()
                .iter()
                .any(|event| matches!(event, crate::entity::events::EntityEvent::Explode(_))),
            "an explosion does not make the crystal explode"
        );
        let events = &world.context_ref().end_fight_events;
        assert!(
            matches!(events.as_slice(), [EndFightEvent::CrystalDestroyed { id: hurt, .. }] if *hurt == id),
            "{events:?}"
        );

        let dragon = world.add_mob("minecraft:ender_dragon", Vec3::ZERO);
        let id = crystal(&mut world, Vec3::new(2.5, 64.0, 0.5), None);
        let mut source = DamageSource::of("minecraft:explosion");
        source.causing = Some(EntityRef::Stored(dragon));
        assert!(!hurt(&mut world, id, &source));
        assert!(
            world.context_ref().entities.get(id).is_some(),
            "the dragon's own explosion leaves the crystal"
        );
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
        assert_eq!(
            destroy(&mut world, id, &DamageSource::of("minecraft:player_attack")),
            None
        );
    }

    /// `EndCrystal.hurtServer`'s `isInvulnerableToBase`: an invulnerable crystal still
    /// falls to a creative player and to `#bypasses_invulnerability`, and a fire-tagged
    /// source never hurts it (the type is fire immune).
    #[test]
    fn invulnerable_crystal_exceptions_and_fire_immunity() {
        let mut world = MemoryWorld::new();
        let mut creative = crate::world::PlayerFacts::standing(9, Vec3::new(9.5, 64.0, 0.5));
        creative.game_mode = plank_types::GameMode::Creative;
        world.add_player(creative);
        let guarded = crystal(&mut world, Vec3::new(0.5, 64.0, 0.5), None);
        set_invulnerable(&mut world, guarded, true);
        // A creative player's hit destroys it.
        let mut hit = DamageSource::of("minecraft:player_attack");
        hit.direct = Some(EntityRef::Player(9));
        hit.causing = Some(EntityRef::Player(9));
        assert_eq!(
            destroy(&mut world, guarded, &hit),
            Some(Vec3::new(0.5, 64.0, 0.5)),
            "creative player"
        );
        // A bypasses-invulnerability type destroys it.
        let guarded = crystal(&mut world, Vec3::new(2.5, 64.0, 0.5), None);
        set_invulnerable(&mut world, guarded, true);
        assert_eq!(
            destroy(
                &mut world,
                guarded,
                &DamageSource::of("minecraft:generic_kill")
            ),
            Some(Vec3::new(2.5, 64.0, 0.5)),
            "bypasses_invulnerability"
        );
        // Fire never hurts it, vulnerable or not.
        let plain = crystal(&mut world, Vec3::new(4.5, 64.0, 0.5), None);
        assert_eq!(
            destroy(&mut world, plain, &DamageSource::of("minecraft:in_fire")),
            None,
            "fire"
        );
        assert!(world.context_ref().entities.get(plain).is_some());
    }

    /// The crystal explosion's damage source carries the crystal's position, as the
    /// official source position falls back to the (removed) crystal entity's position:
    /// a victim's shield can then tell which way the blast came from.
    #[test]
    fn the_crystal_explosion_source_has_the_crystal_position() {
        let mut world = MemoryWorld::new();
        let id = crystal(&mut world, Vec3::new(0.5, 64.0, 0.5), None);
        let victim = world.add_mob("minecraft:ravager", Vec3::new(2.5, 64.0, 0.5));
        let mut source = DamageSource::of("minecraft:player_attack");
        source.direct = Some(EntityRef::Player(3));
        source.causing = Some(EntityRef::Player(3));
        assert_eq!(
            destroy(&mut world, id, &source),
            Some(Vec3::new(0.5, 64.0, 0.5))
        );
        let hurt = world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .rev()
            .find_map(|event| match event {
                crate::entity::events::EntityEvent::DamageEvent { id, source } if *id == victim => {
                    Some(source.clone())
                }
                _ => None,
            })
            .expect("the explosion hurt the victim");
        assert_eq!(hurt.kind, "minecraft:player_explosion");
        assert_eq!(hurt.position, Some(Vec3::new(0.5, 64.0, 0.5)));
    }

    /// `EndCrystal.hurtServer` tells the fight synchronously, inside the hurt: the dragon
    /// that heals from this crystal takes its 10 head damage now, before its next tick
    /// can clear the healing link because the crystal is gone.
    #[test]
    fn a_crystal_hurt_tells_the_dragon_in_the_same_tick() {
        use crate::entity::mob::kinds::ender_dragon::{parts, phases::DragonFightLink, record};

        let mut world = MemoryWorld::new();
        world.context().environment.dimension = "minecraft:the_end";
        let dragon = world.add_mob("minecraft:ender_dragon", Vec3::new(20.5, 64.0, 0.5));
        assert!(parts::ensure(&mut world, dragon));
        let list = match &world.context_ref().entities.get(dragon).unwrap().kind {
            EntityKind::Mob(mob) => mob.mob.parts.clone().unwrap(),
            _ => panic!("not a mob"),
        };
        world.context().entities.sync_parts(dragon, &list);
        let id = crystal(&mut world, Vec3::new(5.5, 64.0, 0.5), None);
        {
            let data = record::of_mut(&mut world, dragon).unwrap();
            data.nearest_crystal = Some(id);
            data.fight = Some(DragonFightLink {
                alive_crystals: 1,
                previously_killed: false,
            });
        }
        let health =
            |world: &MemoryWorld| match &world.context_ref().entities.get(dragon).unwrap().kind {
                EntityKind::Mob(mob) => mob.living.health,
                _ => panic!("not a mob"),
            };
        let before = health(&world);
        assert!(hurt(
            &mut world,
            id,
            &DamageSource::of("minecraft:explosion")
        ));
        assert_eq!(
            health(&world),
            before - 10.0,
            "the head takes the 10 damage inside the hurt"
        );
        let events = &world.context_ref().end_fight_events;
        assert!(
            matches!(
                events.as_slice(),
                [EndFightEvent::CrystalDestroyed {
                    dragon_told: true,
                    ..
                }]
            ),
            "{events:?}"
        );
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
