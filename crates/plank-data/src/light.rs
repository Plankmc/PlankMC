//! Light properties of every block state, from Plank's data probe (ADR 0013).
//!
//! What the light engine needs per state (LT §2.1):
//! * **emission** (0–15), the block light the state gives off;
//! * **dampening** (0–15), how much light it absorbs on the way through: 15 for states whose
//!   occlusion shape is the full cube, otherwise 0 when the state propagates skylight down and 1
//!   when it does not (water, leaves, ...), with a few vanilla overrides;
//! * **conditionally full opaque** (`canOcclude && useShapeForLightOcclusion`): slabs, stairs,
//!   snow layers, farmland, ... whose light crossing depends on their face shapes;
//! * for those states only, the six **face occlusion masks** ([`FaceMask`], in [`Face::ALL`]
//!   order). Every other state behaves as having empty faces in the face test.
//!
//! The tables are indexed by block state id. Unknown ids (past the last state) answer like air.
//! `propagates_skylight_down` and `solid_render` are kept as flags for heightmaps and physics.

pub use crate::shapes::{Face, FaceMask, face_occludes};

/// The state's material can occlude (`BlockBehaviour.Properties.canOcclude`).
pub const CAN_OCCLUDE: u8 = 1;
/// The block uses its shape for light occlusion (`useShapeForLightOcclusion`).
pub const USE_SHAPE_FOR_LIGHT_OCCLUSION: u8 = 2;
/// Skylight passes down through the state undiminished (`propagatesSkylightDown`).
pub const PROPAGATES_SKYLIGHT_DOWN: u8 = 4;
/// The occlusion shape is the full cube (`isSolidRender`).
pub const SOLID_RENDER: u8 = 8;

/// The light-relevant facts of one state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightProperties {
    /// Block light given off, 0–15.
    pub emission: u8,
    /// Light absorbed, 0–15.
    pub dampening: u8,
    /// [`CAN_OCCLUDE`], [`USE_SHAPE_FOR_LIGHT_OCCLUSION`], [`PROPAGATES_SKYLIGHT_DOWN`] and
    /// [`SOLID_RENDER`] bits.
    pub flags: u8,
    /// For conditionally full opaque states, the index of their face set (see
    /// [`crate::shapes::face_set`]); `None` for every other state.
    pub face_set: Option<u16>,
}

impl LightProperties {
    /// Whether the state is conditionally full opaque (its faces matter for light).
    pub fn is_conditionally_full_opaque(&self) -> bool {
        self.face_set.is_some()
    }
}

/// Number of states the tables cover.
pub fn state_count() -> usize {
    generated::LIGHT.len()
}

/// The light properties of `state`, or `None` for an unknown id.
pub fn properties(state: u16) -> Option<LightProperties> {
    let index = usize::from(state);
    let packed = *generated::LIGHT.get(index)?;
    let faces = generated::LIGHT_FACES[index];
    Some(LightProperties {
        emission: packed >> 4,
        dampening: packed & 15,
        flags: generated::LIGHT_FLAGS[index],
        face_set: faces.checked_sub(1),
    })
}

/// Block light emitted by `state` (0 for unknown ids).
pub fn emission(state: u16) -> u8 {
    generated::LIGHT
        .get(usize::from(state))
        .map_or(0, |packed| packed >> 4)
}

/// Light dampening of `state` (0 for unknown ids).
pub fn dampening(state: u16) -> u8 {
    generated::LIGHT
        .get(usize::from(state))
        .map_or(0, |packed| packed & 15)
}

/// Flag bits of `state` (0 for unknown ids).
pub fn flags(state: u16) -> u8 {
    generated::LIGHT_FLAGS
        .get(usize::from(state))
        .copied()
        .unwrap_or(0)
}

/// Whether `state` is conditionally full opaque (`canOcclude && useShapeForLightOcclusion`).
pub fn is_conditionally_full_opaque(state: u16) -> bool {
    face_set_index(state).is_some()
}

/// The face set index of a conditionally full opaque state.
pub fn face_set_index(state: u16) -> Option<u16> {
    generated::LIGHT_FACES
        .get(usize::from(state))
        .and_then(|faces| faces.checked_sub(1))
}

/// The six face occlusion masks of a conditionally full opaque state, in [`Face::ALL`] order.
pub fn faces(state: u16) -> Option<[FaceMask; 6]> {
    crate::shapes::face_set(face_set_index(state)?)
}

/// The occlusion mask of `face` of `state` for the light face test: the state's face when it is
/// conditionally full opaque, otherwise [`FaceMask::EMPTY`].
pub fn face(state: u16, face: Face) -> FaceMask {
    faces(state).map_or(FaceMask::EMPTY, |masks| masks[face.ordinal()])
}

#[rustfmt::skip]
#[allow(clippy::unreadable_literal, clippy::excessive_precision)]
#[path = "generated/light.rs"]
mod generated;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::{block, default_state};

    fn state(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(name).unwrap().state_with(properties).unwrap()
    }

    fn light(state: u16) -> (u8, u8) {
        (emission(state), dampening(state))
    }

    #[test]
    fn tables_cover_every_state() {
        assert_eq!(state_count(), crate::blocks::STATE_COUNT as usize);
        assert!(properties(u16::try_from(state_count()).unwrap()).is_none());
    }

    #[test]
    fn emission_and_dampening_spot_values() {
        for name in ["minecraft:air", "minecraft:cave_air", "minecraft:void_air"] {
            assert_eq!(light(default_state(name).unwrap()), (0, 0), "{name}");
        }
        assert_eq!(light(default_state("minecraft:stone").unwrap()), (0, 15));
        assert_eq!(
            light(default_state("minecraft:glowstone").unwrap()),
            (15, 15)
        );
        assert_eq!(light(default_state("minecraft:torch").unwrap()), (14, 0));
        assert_eq!(light(default_state("minecraft:glass").unwrap()), (0, 0));
        assert_eq!(dampening(default_state("minecraft:oak_leaves").unwrap()), 1);
        let water = default_state("minecraft:water").unwrap();
        assert_eq!(light(water), (0, 1));
        let lava = default_state("minecraft:lava").unwrap();
        assert_eq!(light(lava), (15, 1));
        // Light blocks emit their level.
        assert_eq!(emission(state("minecraft:light", &[("level", "7")])), 7);
    }

    #[test]
    fn plain_blocks_are_not_conditionally_opaque() {
        for name in [
            "minecraft:air",
            "minecraft:stone",
            "minecraft:glass",
            "minecraft:torch",
        ] {
            let state = default_state(name).unwrap();
            assert!(!is_conditionally_full_opaque(state), "{name}");
            assert!(face(state, Face::Up).is_empty(), "{name}");
        }
        let stone = properties(default_state("minecraft:stone").unwrap()).unwrap();
        assert_eq!(stone.flags & SOLID_RENDER, SOLID_RENDER);
        let glass = properties(default_state("minecraft:glass").unwrap()).unwrap();
        assert_eq!(
            glass.flags & PROPAGATES_SKYLIGHT_DOWN,
            PROPAGATES_SKYLIGHT_DOWN
        );
    }

    #[test]
    fn bottom_slab_has_an_empty_top_and_a_full_bottom() {
        let slab = state(
            "minecraft:oak_slab",
            &[("type", "bottom"), ("waterlogged", "false")],
        );
        assert!(is_conditionally_full_opaque(slab));
        assert_eq!(light(slab), (0, 0));
        let faces = faces(slab).unwrap();
        assert!(faces[Face::Up.ordinal()].is_empty());
        assert!(faces[Face::Down.ordinal()].is_full());
        // The sides are covered on their lower half: rows v = 0..8 (y below 0.5).
        let north = faces[Face::North.ordinal()];
        assert_eq!(north.count(), 128);
        assert!(north.contains(0, 0) && north.contains(15, 7) && !north.contains(0, 8));
    }

    #[test]
    fn double_slab_is_fully_opaque() {
        // Vanilla's slabs use their shape for light occlusion except when double, so a double
        // slab is a plain opaque cube: six full faces in effect, dampening 15.
        let slab = state(
            "minecraft:oak_slab",
            &[("type", "double"), ("waterlogged", "false")],
        );
        assert!(!is_conditionally_full_opaque(slab));
        assert_eq!(dampening(slab), 15);
        assert_eq!(flags(slab) & SOLID_RENDER, SOLID_RENDER);
    }

    #[test]
    fn straight_stair_has_half_faces() {
        let stair = state(
            "minecraft:oak_stairs",
            &[
                ("facing", "north"),
                ("half", "bottom"),
                ("shape", "straight"),
                ("waterlogged", "false"),
            ],
        );
        assert!(is_conditionally_full_opaque(stair));
        let faces = faces(stair).unwrap();
        assert!(faces[Face::Down.ordinal()].is_full());
        // The step's back faces north: that face is full; the front (south) is the lower half.
        assert!(faces[Face::North.ordinal()].is_full());
        assert_eq!(faces[Face::South.ordinal()].count(), 128);
        // From above, the back half (z < 0.5, rows v = 0..8) is covered.
        let up = faces[Face::Up.ordinal()];
        assert_eq!(up.count(), 128);
        assert!(up.contains(3, 0) && !up.contains(3, 15));
        // West and east are L-shaped: the lower half plus the back quarter on top.
        assert_eq!(faces[Face::West.ordinal()].count(), 192);
    }

    #[test]
    fn one_snow_layer_has_only_a_full_bottom() {
        let snow = state("minecraft:snow", &[("layers", "1")]);
        assert!(is_conditionally_full_opaque(snow));
        let faces = faces(snow).unwrap();
        assert!(faces[Face::Down.ordinal()].is_full());
        for face in [Face::Up, Face::North, Face::South, Face::West, Face::East] {
            // A 2/16 high side covers two rows; the top is open.
            if face == Face::Up {
                assert!(faces[face.ordinal()].is_empty());
            } else {
                assert_eq!(faces[face.ordinal()].count(), 32, "{face:?}");
            }
        }
    }

    #[test]
    fn conditional_opacity_matches_the_flags() {
        for state in 0..u16::try_from(state_count()).unwrap() {
            let p = properties(state).unwrap();
            let both = CAN_OCCLUDE | USE_SHAPE_FOR_LIGHT_OCCLUSION;
            assert_eq!(
                p.flags & both == both,
                p.is_conditionally_full_opaque(),
                "state {state}"
            );
            assert!(p.emission <= 15 && p.dampening <= 15);
        }
    }
}
