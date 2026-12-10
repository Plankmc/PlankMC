//! The `Bucketable` seam (M11d design §3.6, SK-M): the default bucket data compound and its
//! load, shared by the fish (FI) and later the axolotl, tadpole and sulfur cube.
//!
//! `saveDefaultDataToBucketTag` writes only what differs from the defaults: `NoAI`,
//! `Silent`, `NoGravity`, `Glowing`, `Invulnerable` and `PersistenceRequired` when set, then
//! `Health`. `loadDefaultDataFromBucketTag` reads the same keys and clamps the health to the
//! maximum. The kind's own `BucketVariantTag` (a fish's size or pattern, an axolotl's
//! variant, a tadpole's age) and the `FromBucket` flag are the caller's: this module never
//! chooses a species.

use plank_nbt::Compound;

use super::Mob;
use crate::entity::EntityBase;

/// `saveDefaultDataToBucketTag(entity, player)`: the shared keys into `tag`, in the
/// source's order.
pub fn save_default_data(base: &EntityBase, mob: &Mob, tag: &mut Compound) {
    if mob.mob.no_ai {
        tag.insert("NoAI", true);
    }
    if base.silent {
        tag.insert("Silent", true);
    }
    if base.no_gravity {
        tag.insert("NoGravity", true);
    }
    if base.glowing {
        tag.insert("Glowing", true);
    }
    if base.invulnerable {
        tag.insert("Invulnerable", true);
    }
    if mob.mob.persistence_required {
        tag.insert("PersistenceRequired", true);
    }
    tag.insert("Health", mob.living.health);
}

/// `loadDefaultDataFromBucketTag(entity, tag)`: the shared keys of `tag` onto the entity's
/// base and the mob (a key that is absent keeps the current value; the health is clamped).
pub fn load_default_data(base: &mut EntityBase, mob: &mut Mob, tag: &Compound) {
    if let Some(value) = tag.boolean("NoAI") {
        mob.mob.no_ai = value;
    }
    if let Some(value) = tag.boolean("Silent") {
        base.silent = value;
    }
    if let Some(value) = tag.boolean("NoGravity") {
        base.no_gravity = value;
    }
    if let Some(value) = tag.boolean("Glowing") {
        base.glowing = value;
    }
    if let Some(value) = tag.boolean("Invulnerable") {
        base.invulnerable = value;
    }
    if tag.boolean("PersistenceRequired") == Some(true) {
        mob.mob.persistence_required = true;
    }
    if let Some(health) = tag.float("Health") {
        let max = mob.living.max_health();
        mob.living.health = health.clamp(0.0, max);
    }
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::entity::EntityKind;
    use crate::world::memory::MemoryWorld;

    fn fish(world: &mut MemoryWorld) -> crate::entity::Entity {
        let type_id = crate::entity::types::type_id("minecraft:cod").unwrap();
        crate::entity::mob::spawn::create(world, type_id, Vec3::new(0.5, 64.0, 0.5))
    }

    #[test]
    fn m11d_seam_mob_bucket_default_data_round_trips() {
        let mut world = MemoryWorld::new();
        let mut entity = fish(&mut world);
        entity.base.silent = true;
        entity.base.no_gravity = true;
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a cod is a mob");
        };
        mob.mob.no_ai = true;
        mob.mob.persistence_required = true;
        mob.living.health = 2.0;
        let mut tag = Compound::new();
        save_default_data(&entity.base, mob, &mut tag);
        let keys: Vec<&str> = tag.iter().map(|(key, _)| key).collect();
        assert_eq!(
            keys,
            [
                "NoAI",
                "Silent",
                "NoGravity",
                "PersistenceRequired",
                "Health"
            ]
        );

        let mut loaded = fish(&mut world);
        let EntityKind::Mob(loaded_mob) = &mut loaded.kind else {
            panic!("a cod is a mob");
        };
        load_default_data(&mut loaded.base, loaded_mob, &tag);
        assert!(loaded.base.silent && loaded.base.no_gravity);
        assert!(!loaded.base.glowing, "an absent key keeps the default");
        assert!(loaded_mob.mob.no_ai && loaded_mob.mob.persistence_required);
        assert_eq!(loaded_mob.living.health, 2.0);
    }

    #[test]
    fn m11d_seam_mob_bucket_health_is_clamped() {
        let mut world = MemoryWorld::new();
        let mut entity = fish(&mut world);
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a cod is a mob");
        };
        let tag = Compound::new().with("Health", 1000.0_f32);
        load_default_data(&mut entity.base, mob, &tag);
        assert_eq!(mob.living.health, mob.living.max_health());
    }
}
