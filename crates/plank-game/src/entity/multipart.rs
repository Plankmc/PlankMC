//! Multipart entities (M11c2 MP): a parent entity with a fixed list of child hitboxes.
//!
//! Vanilla 26.3 has one multipart entity, the ender dragon: eight `EnderDragonPart`s
//! (head, neck, body, three tails, two wings) with entity ids reserved after the parent's,
//! no saved data and no tracking of their own (the client derives them from the parent).
//! The server files them in `ServerLevel.dragonParts` so `Level.getEntities` and collision
//! rays can hit them, and a hit on a part is routed to the parent with the part's rule (the
//! dragon's own hurt rules then run once, on the parent).
//!
//! In Plank the parts of a parent are filed in the [`EntityStore`](super::store::EntityStore)
//! as index entries of their own ids (see [`EntityStore::sync_parts`](super::store::EntityStore::sync_parts)):
//! a query finds a part id, the store resolves it to its parent, and the exact hit test uses
//! the part's own box. The parent's tick calls [`PartList::update`] to place them, and the
//! entity phase re-files them after it.
//!
//! The confirmed vanilla constants are in the research note `dev-notes/m11c2/notes/mp.md`.

use plank_data::shapes::Aabb;
use plank_types::Vec3;

use crate::living::damage::DamageSource;

/// The most parts a multipart entity has (the ender dragon's eight).
pub const MAX_PARTS: usize = 8;

/// What a part is made of: its name and its box size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PartSpec {
    /// The vanilla part name (`head`, `neck`, `body`, `tail`, `wing`).
    pub name: &'static str,
    /// Box width.
    pub width: f32,
    /// Box height.
    pub height: f32,
}

impl PartSpec {
    /// A part spec.
    pub const fn new(name: &'static str, width: f32, height: f32) -> Self {
        Self {
            name,
            width,
            height,
        }
    }
}

/// Where a part hangs from its parent, which decides its offset every tick (the dragon's
/// `tickPart` calls).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartAnchor {
    /// The head: in front, with the head's Y offset.
    Head,
    /// The neck: in front, a little closer than the head.
    Neck,
    /// The body: the parent's centre.
    Body,
    /// A wing: `true` for the first one (`wing1`), `false` for the second.
    Wing(bool),
    /// A tail segment, 0..3 from the body.
    Tail(usize),
}

/// One child hitbox: an entity id of its own, a name, a size, and the position and box the
/// parent's tick gives it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Part {
    /// The entity id (reserved after the parent's).
    pub id: i32,
    /// The vanilla name.
    pub name: &'static str,
    /// Where it hangs from the parent.
    pub anchor: PartAnchor,
    /// Box size: width, height.
    pub size: (f32, f32),
    /// The position (bottom centre).
    pub pos: Vec3,
    /// The position at the start of the tick (`xo`, `yo`, `zo`).
    pub old_pos: Vec3,
    /// The exact box at [`Part::pos`].
    pub bounds: Aabb,
}

impl Part {
    /// The box of a part of `size` at `pos` (`makeBoundingBox`: centred horizontally, from the
    /// feet up).
    pub fn box_at(pos: Vec3, size: (f32, f32)) -> Aabb {
        let half = f64::from(size.0) / 2.0;
        let height = f64::from(size.1);
        [
            pos.x - half,
            pos.y,
            pos.z - half,
            pos.x + half,
            pos.y + height,
            pos.z + half,
        ]
    }

    /// Whether a hit on this part reaches the parent undiminished (the dragon's head and
    /// neck).
    pub const fn takes_full_damage(&self) -> bool {
        matches!(self.anchor, PartAnchor::Head | PartAnchor::Neck)
    }
}

/// One sample of the parent's past flight, `age` ticks ago: its Y and body yaw.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FlightSample {
    /// The Y position.
    pub y: f64,
    /// The body yaw, in degrees.
    pub yaw: f32,
}

/// The parent's recent flight, read by age (0 = this tick). The dragon's flight history
/// (`DragonFlightHistory`, DE) implements it.
pub trait FlightHistory {
    /// The sample `age` ticks ago.
    fn sample(&self, age: usize) -> FlightSample;

    /// Whether the parent is sitting (the dragon's head drops by one block); false unless a
    /// kind says otherwise.
    fn sitting(&self) -> bool {
        false
    }
}

/// A hit on a part routed to its parent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PartHit {
    /// The part's index in its list.
    pub part: usize,
    /// The damage the parent takes.
    pub damage: f32,
}

/// The child hitboxes of one multipart parent, with ids reserved after the parent's
/// ([`crate::entity::EntityIds::reserve_ids`]).
#[derive(Debug, Clone, PartialEq)]
pub struct PartList<const N: usize> {
    parts: [Part; N],
    /// The parent's hurt animation time, as the view reads it.
    hurt_flash: i32,
}

impl<const N: usize> PartList<N> {
    /// The parts of a parent whose first part id is `first_id` (the parent's id plus one):
    /// part `i` takes `first_id + i`, at the origin until the first [`PartList::update`].
    pub fn new(first_id: i32, specs: [(PartSpec, PartAnchor); N]) -> Self {
        Self {
            parts: std::array::from_fn(|i| {
                let (spec, anchor) = specs[i];
                let id = first_id.saturating_add(i32::try_from(i).unwrap_or(i32::MAX));
                Part {
                    id,
                    name: spec.name,
                    anchor,
                    size: (spec.width, spec.height),
                    pos: Vec3::ZERO,
                    old_pos: Vec3::ZERO,
                    bounds: Part::box_at(Vec3::ZERO, (spec.width, spec.height)),
                }
            }),
            hurt_flash: 0,
        }
    }

    /// The parts.
    pub const fn parts(&self) -> &[Part; N] {
        &self.parts
    }

    /// The parts, mutably.
    pub const fn parts_mut(&mut self) -> &mut [Part; N] {
        &mut self.parts
    }

    /// The part with entity id `id`.
    pub fn get(&self, id: i32) -> Option<&Part> {
        self.parts.iter().find(|part| part.id == id)
    }

    /// The part with entity id `id`, mutably.
    pub fn get_mut(&mut self, id: i32) -> Option<&mut Part> {
        self.parts.iter_mut().find(|part| part.id == id)
    }

    /// The first part named `name` (`tail` finds the first tail segment).
    pub fn by_name(&self, name: &str) -> Option<&Part> {
        self.parts.iter().find(|part| part.name == name)
    }

    /// The part ids, in order.
    pub fn ids(&self) -> impl Iterator<Item = i32> + '_ {
        self.parts.iter().map(|part| part.id)
    }

    /// The parent's hurt animation time as of the last update.
    pub const fn hurt_flash(&self) -> i32 {
        self.hurt_flash
    }

    /// Places every part from the parent's position and yaw, its recent flight and the
    /// parent's hurt time (`EnderDragon.aiStep`'s `tickPart` calls; see the research note).
    ///
    /// `yaw` is the parent's head-facing yaw in degrees. Vanilla also offsets the head by
    /// `yRotA * 0.01`, the head's yaw lag, which the seam keeps at zero: DE can nudge the
    /// head and neck afterwards with [`PartList::get_mut`].
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "vanilla's float layout math"
    )]
    pub fn update(
        &mut self,
        parent_pos: Vec3,
        yaw: f32,
        history: &dyn FlightHistory,
        hurt_flash: i32,
    ) {
        let tilt = (((history.sample(5).y - history.sample(10).y) * 10.0).to_radians()) as f32;
        let cc_tilt = tilt.cos();
        let ss_tilt = tilt.sin();
        let rot = yaw.to_radians();
        let ss1 = rot.sin();
        let cc1 = rot.cos();
        let ss2 = rot.sin();
        let cc2 = rot.cos();
        let p1 = history.sample(5);
        let y_offset = if history.sitting() {
            -1.0
        } else {
            (p1.y - history.sample(0).y) as f32
        };
        for part in &mut self.parts {
            let (ox, oy, oz) = match part.anchor {
                PartAnchor::Body => (ss1 * 0.5, 0.0, -cc1 * 0.5),
                PartAnchor::Wing(first) => {
                    let side = if first { 4.5 } else { -4.5 };
                    (cc1 * side, 2.0, ss1 * side)
                }
                PartAnchor::Head => (
                    ss2 * 6.5 * cc_tilt,
                    y_offset + ss_tilt * 6.5,
                    -cc2 * 6.5 * cc_tilt,
                ),
                PartAnchor::Neck => (
                    ss2 * 5.5 * cc_tilt,
                    y_offset + ss_tilt * 5.5,
                    -cc2 * 5.5 * cc_tilt,
                ),
                PartAnchor::Tail(segment) => {
                    let i = segment as f32;
                    let p0 = history.sample(12 + segment * 2);
                    let tail = rot + wrap_degrees(p0.yaw - p1.yaw).to_radians();
                    let ss = tail.sin();
                    let cc = tail.cos();
                    let dd = (i + 1.0) * 2.0;
                    (
                        -(ss1 * 1.5 + ss * dd) * cc_tilt,
                        (p0.y - p1.y) as f32 - (dd + 1.5) * ss_tilt + 1.5,
                        (cc1 * 1.5 + cc * dd) * cc_tilt,
                    )
                }
            };
            part.old_pos = part.pos;
            part.pos = Vec3::new(
                parent_pos.x + f64::from(ox),
                parent_pos.y + f64::from(oy),
                parent_pos.z + f64::from(oz),
            );
            part.bounds = Part::box_at(part.pos, part.size);
        }
        self.hurt_flash = hurt_flash;
    }

    /// Routes a hit on part `id` to the parent: the part's index and the damage the parent
    /// takes (`EnderDragon.hurt`'s part rule, [`part_damage`]). `None` when `id` is not a
    /// part.
    pub fn route_hit(&self, id: i32, damage: f32) -> Option<PartHit> {
        let index = self.parts.iter().position(|part| part.id == id)?;
        let part = &self.parts[index];
        Some(PartHit {
            part: index,
            damage: part_damage(part.takes_full_damage(), damage),
        })
    }
}

/// The damage a hit on a part deals to its parent (`EnderDragon.hurt`): full for the head
/// and neck, a quarter plus at most one point otherwise.
pub fn part_damage(full: bool, damage: f32) -> f32 {
    if full {
        damage
    } else {
        damage / 4.0 + damage.min(1.0)
    }
}

/// The parent side of [`hurt_part`]: what a multipart entity does with a hit on one of its
/// parts.
pub trait PartParent {
    /// `EnderDragon.hurt(level, part, source, damage)`: handles the hit (the phase rules, the
    /// damage pipeline) and answers whether it was accepted.
    fn hurt_from_part(&mut self, part: &Part, source: &DamageSource, damage: f32) -> bool;
}

/// Routes a hit on part `part_id` of `list` to `parent` (the parent's own rules for a part
/// hit come from [`PartParent`]), doing nothing when the id is not one of its parts.
pub fn hurt_part<const N: usize>(
    list: &PartList<N>,
    parent: &mut dyn PartParent,
    part_id: i32,
    source: &DamageSource,
    damage: f32,
) -> bool {
    let Some(index) = list.parts().iter().position(|part| part.id == part_id) else {
        return false;
    };
    let part = list.parts()[index];
    parent.hurt_from_part(&part, source, part_damage(part.takes_full_damage(), damage))
}

/// `Mth.wrapDegrees`: the angle in `[-180, 180)`.
fn wrap_degrees(degrees: f32) -> f32 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::float_cmp,
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "test data"
    )]

    use super::*;
    use crate::entity::EntityIds;

    /// The dragon's eight parts, in constructor order.
    fn dragon_specs() -> [(PartSpec, PartAnchor); MAX_PARTS] {
        [
            (PartSpec::new("head", 1.0, 1.0), PartAnchor::Head),
            (PartSpec::new("neck", 3.0, 3.0), PartAnchor::Neck),
            (PartSpec::new("body", 5.0, 3.0), PartAnchor::Body),
            (PartSpec::new("tail", 2.0, 2.0), PartAnchor::Tail(0)),
            (PartSpec::new("tail", 2.0, 2.0), PartAnchor::Tail(1)),
            (PartSpec::new("tail", 2.0, 2.0), PartAnchor::Tail(2)),
            (PartSpec::new("wing", 4.0, 2.0), PartAnchor::Wing(true)),
            (PartSpec::new("wing", 4.0, 2.0), PartAnchor::Wing(false)),
        ]
    }

    fn dragon(first_id: i32) -> PartList<MAX_PARTS> {
        PartList::new(first_id, dragon_specs())
    }

    /// A history whose every sample is the same.
    struct Still {
        y: f64,
        yaw: f32,
        sitting: bool,
    }

    impl Still {
        fn at(y: f64) -> Self {
            Self {
                y,
                yaw: 0.0,
                sitting: false,
            }
        }
    }

    impl FlightHistory for Still {
        fn sample(&self, _age: usize) -> FlightSample {
            FlightSample {
                y: self.y,
                yaw: self.yaw,
            }
        }

        fn sitting(&self) -> bool {
            self.sitting
        }
    }

    fn at(x: f64, y: f64, z: f64) -> Vec3 {
        Vec3::new(x, y, z)
    }

    /// Asserts two positions agree to a small tolerance (the layout is float math).
    fn close(found: Vec3, expected: Vec3) {
        let ok = (found.x - expected.x).abs() < 1.0e-4
            && (found.y - expected.y).abs() < 1.0e-4
            && (found.z - expected.z).abs() < 1.0e-4;
        assert!(ok, "{found:?} != {expected:?}");
    }

    #[test]
    fn m11c2_mp_part_ids_follow_the_parents() {
        let ids = EntityIds::new();
        let parent = ids.next();
        let first = ids.reserve_ids(i32::try_from(MAX_PARTS).unwrap());
        assert_eq!(first, parent + 1);
        let list = dragon(first);
        let expected: Vec<i32> = (1..=8).map(|i| parent + i).collect();
        assert_eq!(list.ids().collect::<Vec<_>>(), expected);
        assert_eq!(ids.next(), parent + 9);
    }

    #[test]
    fn m11c2_mp_parts_are_found_by_id_and_name() {
        let list = dragon(10);
        assert_eq!(list.get(10).map(|p| p.name), Some("head"));
        assert_eq!(list.get(12).map(|p| p.name), Some("body"));
        assert_eq!(list.get(15).map(|p| p.name), Some("tail"));
        assert_eq!(list.by_name("wing").map(|p| p.id), Some(16));
        assert_eq!(list.by_name("nope"), None);
        assert_eq!(list.get(99), None);
    }

    #[test]
    fn m11c2_mp_head_and_neck_take_full_damage() {
        let list = dragon(10);
        assert_eq!(
            list.route_hit(10, 8.0),
            Some(PartHit {
                part: 0,
                damage: 8.0
            })
        );
        assert_eq!(
            list.route_hit(11, 8.0),
            Some(PartHit {
                part: 1,
                damage: 8.0
            })
        );
    }

    #[test]
    fn m11c2_mp_other_parts_take_a_quarter_plus_one() {
        let list = dragon(10);
        // body: 8 / 4 + min(8, 1) = 3
        assert_eq!(
            list.route_hit(12, 8.0),
            Some(PartHit {
                part: 2,
                damage: 3.0
            })
        );
        // wing: 1 / 4 + 1 = 1.25
        assert_eq!(
            list.route_hit(16, 1.0),
            Some(PartHit {
                part: 6,
                damage: 1.25
            })
        );
        // tail: 0.5 / 4 + 0.5 = 0.625
        assert_eq!(
            list.route_hit(13, 0.5),
            Some(PartHit {
                part: 3,
                damage: 0.625
            })
        );
    }

    #[test]
    fn m11c2_mp_unknown_part_routes_nothing() {
        let list = dragon(10);
        assert_eq!(list.route_hit(9, 4.0), None);
        assert_eq!(list.route_hit(18, 4.0), None);
    }

    #[test]
    fn m11c2_mp_still_flight_places_the_parts() {
        let mut list = dragon(10);
        list.update(at(0.0, 64.0, 0.0), 0.0, &Still::at(64.0), 0);
        // Yaw 0: forward is -Z, the body sits half a block forward, the wings to the sides.
        close(list.get(12).unwrap().pos, at(0.0, 64.0, -0.5));
        close(list.get(16).unwrap().pos, at(4.5, 66.0, 0.0));
        close(list.get(17).unwrap().pos, at(-4.5, 66.0, 0.0));
        close(list.get(10).unwrap().pos, at(0.0, 64.0, -6.5));
        close(list.get(11).unwrap().pos, at(0.0, 64.0, -5.5));
        // The tails trail behind (+Z), 1.5 blocks up, each two blocks further.
        close(list.get(13).unwrap().pos, at(0.0, 65.5, 3.5));
        close(list.get(14).unwrap().pos, at(0.0, 65.5, 5.5));
        close(list.get(15).unwrap().pos, at(0.0, 65.5, 7.5));
    }

    #[test]
    fn m11c2_mp_yaw_turns_the_layout() {
        let mut list = dragon(10);
        list.update(at(0.0, 64.0, 0.0), 90.0, &Still::at(64.0), 0);
        // A quarter turn: the forward axis is now +X, the wings along +-Z.
        close(list.get(12).unwrap().pos, at(0.5, 64.0, 0.0));
        close(list.get(16).unwrap().pos, at(0.0, 66.0, 4.5));
        close(list.get(17).unwrap().pos, at(0.0, 66.0, -4.5));
        close(list.get(10).unwrap().pos, at(6.5, 64.0, 0.0));
    }

    #[test]
    fn m11c2_mp_tilt_follows_the_history() {
        // The tilt is (Y at age 5) - (Y at age 10), times ten degrees.
        struct Slope;
        impl FlightHistory for Slope {
            fn sample(&self, age: usize) -> FlightSample {
                FlightSample {
                    y: 64.0 + f64::from(u32::try_from(age).unwrap()) * 0.1,
                    yaw: 0.0,
                }
            }
        }
        let mut list = dragon(10);
        list.update(at(0.0, 64.0, 0.0), 0.0, &Slope, 0);
        let tilt = ((64.5 - 65.0) * 10.0_f64).to_radians() as f32;
        let y_offset = (64.5 - 64.0) as f32;
        let expected = at(
            0.0,
            64.0 + f64::from(y_offset + tilt.sin() * 6.5),
            -f64::from(6.5 * tilt.cos()),
        );
        close(list.get(10).unwrap().pos, expected);
    }

    #[test]
    fn m11c2_mp_sitting_drops_the_head() {
        let mut list = dragon(10);
        let sitting = Still {
            y: 64.0,
            yaw: 0.0,
            sitting: true,
        };
        list.update(at(0.0, 64.0, 0.0), 0.0, &sitting, 0);
        close(list.get(10).unwrap().pos, at(0.0, 63.0, -6.5));
    }

    #[test]
    fn m11c2_mp_tail_lags_the_history() {
        // Age 5: Y 64, yaw 0. Age 12 (tail 0): Y 63, yaw 90.
        struct Bend;
        impl FlightHistory for Bend {
            fn sample(&self, age: usize) -> FlightSample {
                if age >= 12 {
                    FlightSample { y: 63.0, yaw: 90.0 }
                } else {
                    FlightSample { y: 64.0, yaw: 0.0 }
                }
            }
        }
        let mut list = dragon(10);
        list.update(at(0.0, 64.0, 0.0), 0.0, &Bend, 0);
        // rot = 0 + 90 degrees; dd = 2; tilt 0.
        close(list.get(13).unwrap().pos, at(-2.0, 64.5, 1.5));
    }

    #[test]
    fn m11c2_mp_bounds_and_old_pos_follow_the_part() {
        let mut list = dragon(10);
        list.update(at(0.0, 64.0, 0.0), 0.0, &Still::at(64.0), 0);
        let body = *list.get(12).unwrap();
        let bounds = Part::box_at(body.pos, body.size);
        assert_eq!(body.bounds, bounds);
        assert_eq!(bounds[0], body.pos.x - 2.5);
        assert_eq!(bounds[3], body.pos.x + 2.5);
        assert_eq!(bounds[1], body.pos.y);
        assert_eq!(bounds[4], body.pos.y + 3.0);
        // The next update keeps the previous position as the old one.
        let before = body.pos;
        list.update(at(10.0, 64.0, 0.0), 0.0, &Still::at(64.0), 0);
        assert_eq!(list.get(12).unwrap().old_pos, before);
        close(list.get(12).unwrap().pos, at(10.0, 64.0, -0.5));
    }

    #[test]
    fn m11c2_mp_hurt_flash_is_kept() {
        let mut list = dragon(10);
        assert_eq!(list.hurt_flash(), 0);
        list.update(at(0.0, 64.0, 0.0), 0.0, &Still::at(64.0), 7);
        assert_eq!(list.hurt_flash(), 7);
    }

    #[test]
    fn m11c2_mp_wrap_degrees_matches_vanilla() {
        assert_eq!(wrap_degrees(0.0), 0.0);
        assert_eq!(wrap_degrees(179.0), 179.0);
        assert_eq!(wrap_degrees(180.0), -180.0);
        assert_eq!(wrap_degrees(-180.0), -180.0);
        assert_eq!(wrap_degrees(540.0), -180.0);
        assert_eq!(wrap_degrees(725.0), 5.0);
        assert_eq!(wrap_degrees(-190.0), 170.0);
    }

    #[test]
    fn m11c2_mp_ender_dragon_species_is_the_parent_kind() {
        let type_id = crate::entity::types::type_id("minecraft:ender_dragon").unwrap();
        let species = crate::entity::mob::species::Species::for_type(type_id);
        assert!(matches!(
            &species,
            crate::entity::mob::species::Species::EnderDragon(_)
        ));
        // DE filled the dragon's codec and keys in.
        assert!(species.has_runtime_codec());
        let mut out = plank_nbt::Compound::new();
        species.save(&mut out);
        assert!(!out.is_empty());
        assert!(!crate::entity::mob::kinds::species_keys(&species).is_empty());
    }

    // ---- the store's part registry ----

    use crate::entity::index::IndexEntry;
    use crate::entity::projectile::hit;
    use crate::entity::{EntityKind, EntityRef};
    use crate::world::BlockWorld;
    use crate::world::memory::MemoryWorld;

    /// A world with one multipart parent (an ender dragon), its eight parts filed and placed
    /// at the origin.
    fn world_with_parts() -> (MemoryWorld, i32, PartList<MAX_PARTS>) {
        let mut world = MemoryWorld::new();
        let parent = world.add_mob("minecraft:ender_dragon", at(0.5, 64.0, 0.5));
        let first = world.context_ref().entity_ids.reserve_ids(8);
        let mut parts = dragon(first);
        parts.update(at(0.5, 64.0, 0.5), 0.0, &Still::at(64.0), 0);
        world.context().entities.sync_parts(parent, &parts);
        (world, parent, parts)
    }

    fn health(world: &MemoryWorld, id: i32) -> f32 {
        match &world.context_ref().entities.get(id).unwrap().kind {
            EntityKind::Mob(mob) => mob.living.health,
            _ => panic!("not a mob"),
        }
    }

    #[test]
    fn m11c2_mp_store_files_the_parts() {
        let (world, parent, parts) = world_with_parts();
        let head = *parts.by_name("head").unwrap();
        let store = &world.context_ref().entities;
        assert_eq!(store.part(head.id).unwrap().parent, parent);
        assert_eq!(store.part(head.id).unwrap().bounds, head.bounds);
        assert_eq!(store.resolve(head.id), Some(parent));
        assert_eq!(store.resolve(parent), Some(parent));
        assert!(store.is_part(head.id));
        assert_eq!(store.part_ids(parent).len(), 8);
        // The head is found by a query over its box, in the index.
        let found = store.query(&head.bounds, |_| true);
        assert!(found.contains(&IndexEntry::Entity(head.id)));
        // And nowhere else.
        let far = [100.0, 64.0, 100.0, 101.0, 65.0, 101.0];
        assert!(store.query(&far, |_| true).is_empty());
    }

    #[test]
    fn m11c2_mp_store_keeps_parts_out_of_the_saved_records() {
        let (world, parent, parts) = world_with_parts();
        let head = parts.by_name("head").unwrap().id;
        let chunk = plank_types::ChunkPos::new(0, 0);
        let saved = world.context_ref().entities.entities_in_chunk(chunk);
        assert!(saved.contains(&parent));
        assert!(!saved.contains(&head));
        // The chunk lists only real records too.
        assert_eq!(world.context_ref().entities.hidden_chunks(), Vec::new());
    }

    #[test]
    fn m11c2_mp_part_entries_follow_moves() {
        let (mut world, parent, mut parts) = world_with_parts();
        let head = parts.by_name("head").unwrap().id;
        let before = world.context_ref().entities.part(head).unwrap().pos;
        let old_box = parts.by_name("head").unwrap().bounds;
        parts.update(at(0.5, 64.0, 40.5), 0.0, &Still::at(64.0), 0);
        world.context().entities.sync_parts(parent, &parts);
        let after = world.context_ref().entities.part(head).unwrap().pos;
        assert_ne!(before, after);
        let found = world.context_ref().entities.query(&old_box, |_| true);
        // The part left its old box (the parent at the origin is not in it either).
        assert!(!found.contains(&IndexEntry::Entity(head)));
    }

    #[test]
    fn m11c2_mp_removing_the_parent_removes_the_parts() {
        let (mut world, parent, parts) = world_with_parts();
        let head = parts.by_name("head").unwrap().id;
        assert!(
            world
                .context()
                .entities
                .remove(parent, crate::entity::RemovalReason::Discarded)
                .is_some()
        );
        let store = &world.context_ref().entities;
        assert!(store.part(head).is_none());
        assert!(store.part_ids(parent).is_empty());
        let query = parts.by_name("head").unwrap().bounds;
        assert!(store.query(&query, |_| true).is_empty());
    }

    #[test]
    fn m11c2_mp_rays_hit_the_part() {
        let (world, _parent, parts) = world_with_parts();
        let head = *parts.by_name("head").unwrap();
        let from = at(head.pos.x, head.pos.y + 0.5, head.pos.z - 5.0);
        let to = at(head.pos.x, head.pos.y + 0.5, head.pos.z + 5.0);
        let search = hit::search_box(&head.bounds, Vec3::new(0.0, 0.0, 10.0));
        let predicate =
            |entity: EntityRef| matches!(entity, EntityRef::Stored(id) if id == head.id);
        let found = hit::single_entity_hit(&world, from, to, &search, 0.0, &predicate).unwrap();
        assert_eq!(found.entity, EntityRef::Stored(head.id));
        // A ray beside it hits nothing.
        let beside = at(head.pos.x + 3.0, head.pos.y + 0.5, head.pos.z - 5.0);
        let beside_to = at(head.pos.x + 3.0, head.pos.y + 0.5, head.pos.z + 5.0);
        assert!(
            hit::single_entity_hit(&world, beside, beside_to, &search, 0.0, &predicate).is_none()
        );
    }

    #[test]
    fn m11c2_mp_part_hits_hurt_the_parent_with_the_part_rule() {
        // The head takes full damage.
        let (mut world, parent, parts) = world_with_parts();
        let head = parts.by_name("head").unwrap().id;
        let before = health(&world, parent);
        let mut source = DamageSource::of("minecraft:magic");
        source.causing = Some(crate::entity::EntityRef::Player(0));
        let outcome = crate::entity::mob::living::hurt_stored(&mut world, head, &source, 4.0);
        assert!(outcome.hurt);
        assert_eq!(health(&world, parent), before - 4.0);
        // The body takes a quarter plus one.
        let (mut world, parent, parts) = world_with_parts();
        let body = parts.by_name("body").unwrap().id;
        let before = health(&world, parent);
        let outcome = crate::entity::mob::living::hurt_stored(&mut world, body, &source, 4.0);
        assert!(outcome.hurt);
        assert_eq!(health(&world, parent), before - 2.0);
    }

    /// A history that lifts the tails far above the parent: now and age 5 at 64 and 74 (a
    /// steep tilt), age 10 back at 64, the tails' samples at 100.
    struct Lifted;

    impl FlightHistory for Lifted {
        fn sample(&self, age: usize) -> FlightSample {
            let y = match age {
                0 | 10 => 64.0,
                5 => 74.0,
                _ => 100.0,
            };
            FlightSample { y, yaw: 0.0 }
        }
    }

    /// The level's box query returns the parts after the records (`Level.getEntities`), the
    /// parent as their entity, and an explosion beside one damages the parent through the
    /// part's rule.
    #[test]
    fn m11c2_mp_explosion_beside_a_part_hurts_the_parent_through_the_rule() {
        use crate::world::explosion::{
            BlockInteraction, ExplosionDamage, ExplosionParams, ExplosionVisuals, damage_amount,
            explode,
        };

        let mut world = MemoryWorld::new();
        let parent = world.add_mob("minecraft:ender_dragon", at(0.5, 64.0, 0.5));
        let first = world.context_ref().entity_ids.reserve_ids(8);
        let mut parts = dragon(first);
        parts.update(at(0.5, 64.0, 0.5), 0.0, &Lifted, 0);
        world.context().entities.sync_parts(parent, &parts);
        let tail = *parts.by_name("tail").unwrap();
        // The level's query returns the part; the parent's box is far below and not there.
        let found = world
            .context_ref()
            .entities
            .entities_in(&tail.bounds, |_| true);
        assert!(found.contains(&tail.id));
        assert!(!found.contains(&parent));
        // An explosion centred on the tail (the parent's box is more than sixteen blocks below)
        // hurts only the tail's box: exposure 1 in the air, distance 0, radius 0.5. The dragon
        // really hurts only from a player cause (DE), so the explosion's source names one.
        let before = health(&world, parent);
        let mut damage_source = DamageSource::of("minecraft:magic");
        damage_source.causing = Some(crate::entity::EntityRef::Player(0));
        let params = ExplosionParams {
            center: tail.pos,
            radius: 0.5,
            fire: false,
            interaction: BlockInteraction::Keep,
            source: None,
            damage_source: Some(damage_source),
            damage: ExplosionDamage::DEFAULT,
            particles: ExplosionVisuals::DEFAULT,
            sets_impulse: false,
            indirect_source: None,
        };
        explode(&mut world, params);
        let amount = damage_amount(0.5, 0.0, 1.0);
        let expected = part_damage(false, amount);
        assert_eq!(health(&world, parent), before - expected);
    }
}
