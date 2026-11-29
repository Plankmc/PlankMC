//! The placement context (`UseOnContext` and `BlockPlaceContext`, BI §3.1) and vanilla's
//! look-direction ordering (`Direction.orderedByNearest`, BI §3.4).
//!
//! A [`PlaceContext`] is built once per use of an item on a block. When it is built the
//! clicked block is asked whether it can be replaced (with the context saying "replacing the
//! clicked block", vanilla's initial `replaceClicked = true`); if so the target is the clicked
//! block, else the block next to the clicked face. [`PlaceContext::clicked_pos`] is that
//! target (`BlockPlaceContext.getClickedPos`), [`Hit::pos`] the block the player clicked
//! (`UseOnContext.getClickedPos`).
//!
//! The look directions use vanilla's `Mth.sin`/`Mth.cos` table, so ties at exact 45° angles
//! fall the way they do in vanilla.

use std::sync::OnceLock;

use plank_items::ItemStack;
use plank_types::{BlockPos, GameMode, Vec3};

use crate::blocks::families;
use crate::blocks::families::state::{self, from_y_rot};
use crate::world::{BlockWorld, Direction, relative};

/// The hand an item is used with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Hand {
    /// The selected hotbar slot.
    #[default]
    Main,
    /// The off-hand slot.
    Off,
}

/// The player using an item, as the rules see them.
#[derive(Debug, Clone, PartialEq)]
pub struct Placer {
    /// Entity id (excluded from the place sound).
    pub entity_id: i32,
    /// UUID (the sign editor right).
    pub uuid: u128,
    /// Game mode.
    pub mode: GameMode,
    /// Yaw in degrees (`getYRot`).
    pub yaw: f32,
    /// Pitch in degrees (`getXRot`).
    pub pitch: f32,
    /// Eye position.
    pub eyes: Vec3,
    /// Feet position.
    pub feet: Vec3,
    /// `isSecondaryUseActive`: the shift key is held.
    pub secondary_use: bool,
    /// Op level (game-master blocks need 2 in creative).
    pub op_level: u8,
}

impl Placer {
    /// The player as the hooks name it (ADR 0022).
    pub const fn player(&self) -> crate::hooks::PlayerRef {
        crate::hooks::PlayerRef {
            entity_id: self.entity_id,
            uuid: self.uuid,
        }
    }

    /// `Abilities.mayBuild`.
    pub const fn may_build(&self) -> bool {
        crate::interaction::rules::may_build(self.mode)
    }

    /// `hasInfiniteMaterials`: creative players keep their items.
    pub const fn infinite_materials(&self) -> bool {
        matches!(self.mode, GameMode::Creative)
    }

    /// `getDirection()`: the horizontal direction the player faces.
    pub fn direction(&self) -> Direction {
        from_y_rot(f64::from(self.yaw))
    }
}

/// What the player clicked (`BlockHitResult`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    /// The clicked block (C).
    pub pos: BlockPos,
    /// The clicked face.
    pub face: Direction,
    /// The absolute hit location.
    pub location: Vec3,
    /// The eyes are inside the clicked block.
    pub inside: bool,
}

/// `UseOnContext` + `BlockPlaceContext`; see the module documentation.
#[derive(Debug, Clone)]
pub struct PlaceContext<'a> {
    /// The player.
    pub placer: &'a Placer,
    /// The hand.
    pub hand: Hand,
    /// The stack in that hand.
    pub item: &'a ItemStack,
    /// The hit.
    pub hit: Hit,
    relative_pos: BlockPos,
    replace_clicked: bool,
}

impl<'a> PlaceContext<'a> {
    /// `new BlockPlaceContext(useOnContext)`: decides whether the clicked block is replaced.
    pub fn new(
        world: &dyn BlockWorld,
        placer: &'a Placer,
        hand: Hand,
        item: &'a ItemStack,
        hit: Hit,
    ) -> Self {
        let mut context = Self {
            placer,
            hand,
            item,
            hit,
            relative_pos: relative(hit.pos, hit.face),
            replace_clicked: true,
        };
        context.replace_clicked = families::can_be_replaced(world, world.state(hit.pos), &context);
        context
    }

    /// `BlockPlaceContext.getClickedPos`: the target of the placement.
    pub const fn clicked_pos(&self) -> BlockPos {
        if self.replace_clicked {
            self.hit.pos
        } else {
            self.relative_pos
        }
    }

    /// `getClickedFace`.
    pub const fn clicked_face(&self) -> Direction {
        self.hit.face
    }

    /// `getClickLocation`.
    pub const fn click_location(&self) -> Vec3 {
        self.hit.location
    }

    /// `replacingClickedOnBlock`.
    pub const fn replacing_clicked_on_block(&self) -> bool {
        self.replace_clicked
    }

    /// `canPlace`: the clicked block is replaced, or the target can be replaced.
    pub fn can_place(&self, world: &dyn BlockWorld) -> bool {
        self.replace_clicked
            || families::can_be_replaced(world, world.state(self.clicked_pos()), self)
    }

    /// `isSecondaryUseActive`.
    pub const fn is_secondary_use_active(&self) -> bool {
        self.placer.secondary_use
    }

    /// `getRotation`: the player's yaw.
    pub const fn rotation(&self) -> f32 {
        self.placer.yaw
    }

    /// `getHorizontalDirection`.
    pub fn horizontal_direction(&self) -> Direction {
        self.placer.direction()
    }

    /// `getNearestLookingDirection`.
    pub fn nearest_looking_direction(&self) -> Direction {
        ordered_by_nearest(self.placer.yaw, self.placer.pitch)[0]
    }

    /// `getNearestLookingVerticalDirection`.
    pub fn nearest_looking_vertical_direction(&self) -> Direction {
        if self.placer.pitch < 0.0 {
            Direction::Up
        } else {
            Direction::Down
        }
    }

    /// `getNearestLookingDirections`: [`ordered_by_nearest`], with the opposite of the clicked
    /// face moved first when the clicked block is not replaced.
    pub fn nearest_looking_directions(&self) -> [Direction; 6] {
        let mut directions = ordered_by_nearest(self.placer.yaw, self.placer.pitch);
        if !self.replace_clicked {
            let opposite = self.hit.face.opposite();
            if let Some(i) = directions.iter().position(|d| *d == opposite)
                && i > 0
            {
                directions.copy_within(0..i, 1);
                directions[0] = opposite;
            }
        }
        directions
    }

    /// `getItemInHand().is(block.asItem())`: the held item is the item of the block of
    /// `state`.
    pub fn holds_item_of(&self, state: u16) -> bool {
        let Some(index) = plank_data::blocks::block_index(state) else {
            return false;
        };
        let item = plank_data::items::block_item(index).unwrap_or(0);
        item != 0 && !self.item.is_empty() && self.item.item().raw() == item
    }

    /// The height of the click above the target block (`getClickLocation().y -
    /// getClickedPos().getY()`).
    pub fn click_height(&self) -> f64 {
        self.hit.location.y - f64::from(self.clicked_pos().y)
    }
}

/// `Mth.SIN`: 65536 samples of one sine period.
fn sin_table() -> &'static [f32] {
    static TABLE: OnceLock<Vec<f32>> = OnceLock::new();
    TABLE.get_or_init(|| {
        (0..65_536u32)
            .map(|i| {
                #[allow(clippy::cast_possible_truncation)]
                let v = (f64::from(i) * std::f64::consts::PI * 2.0 / 65_536.0).sin() as f32;
                v
            })
            .collect()
    })
}

/// `Mth.sin` (table lookup: `(long) (value * 10430.378350470453) & 65535`).
pub fn mth_sin(value: f64) -> f32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let index = ((value * 10_430.378_350_470_453) as i64 & 65_535) as usize;
    sin_table()[index]
}

/// `Mth.cos` (table lookup, a quarter period ahead).
pub fn mth_cos(value: f64) -> f32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let index = ((value * 10_430.378_350_470_453 + 16_384.0) as i64 & 65_535) as usize;
    sin_table()[index]
}

/// `Direction.orderedByNearest(entity)`: the six directions sorted by how closely the look
/// vector of `yaw`/`pitch` points along them, the opposites of the first three last.
pub fn ordered_by_nearest(yaw: f32, pitch: f32) -> [Direction; 6] {
    const DEG: f32 = std::f32::consts::PI / 180.0;
    let pitch_rad = pitch * DEG;
    let yaw_rad = -yaw * DEG;
    let pitch_sin = mth_sin(f64::from(pitch_rad));
    let pitch_cos = mth_cos(f64::from(pitch_rad));
    let yaw_sin = mth_sin(f64::from(yaw_rad));
    let yaw_cos = mth_cos(f64::from(yaw_rad));
    let x_pos = yaw_sin > 0.0;
    let y_pos = pitch_sin < 0.0;
    let z_pos = yaw_cos > 0.0;
    let x_yaw = if x_pos { yaw_sin } else { -yaw_sin };
    let y_mag = if y_pos { -pitch_sin } else { pitch_sin };
    let z_yaw = if z_pos { yaw_cos } else { -yaw_cos };
    let x_mag = x_yaw * pitch_cos;
    let z_mag = z_yaw * pitch_cos;
    let axis_x = if x_pos {
        Direction::East
    } else {
        Direction::West
    };
    let axis_y = if y_pos {
        Direction::Up
    } else {
        Direction::Down
    };
    let axis_z = if z_pos {
        Direction::South
    } else {
        Direction::North
    };
    let make = |a: Direction, b: Direction, c: Direction| {
        [a, b, c, c.opposite(), b.opposite(), a.opposite()]
    };
    if x_yaw > z_yaw {
        if y_mag > x_mag {
            make(axis_y, axis_x, axis_z)
        } else if z_mag > y_mag {
            make(axis_x, axis_z, axis_y)
        } else {
            make(axis_x, axis_y, axis_z)
        }
    } else if y_mag > z_mag {
        make(axis_y, axis_z, axis_x)
    } else if x_mag > y_mag {
        make(axis_z, axis_x, axis_y)
    } else {
        make(axis_z, axis_y, axis_x)
    }
}

/// The horizontal directions among `directions`, in order (wall attachments iterate these).
pub fn horizontal_of(directions: &[Direction; 6]) -> impl Iterator<Item = Direction> + '_ {
    directions
        .iter()
        .copied()
        .filter(|d| state::is_horizontal(*d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looking_straight_ahead_and_down() {
        // Facing south, level: south first, north last.
        let d = ordered_by_nearest(0.0, 0.0);
        assert_eq!(d[0], Direction::South);
        assert_eq!(d[5], Direction::North);
        assert_eq!(ordered_by_nearest(0.0, 90.0)[0], Direction::Down);
        assert_eq!(ordered_by_nearest(0.0, -90.0)[0], Direction::Up);
        // Facing east is yaw -90.
        assert_eq!(ordered_by_nearest(-90.0, 10.0)[0], Direction::East);
        assert_eq!(ordered_by_nearest(90.0, 10.0)[0], Direction::West);
    }

    #[test]
    fn exactly_45_degrees_down_prefers_the_horizontal() {
        // sin(45°) and cos(45°) are the same float in vanilla's table, so the horizontal
        // direction is not beaten by the vertical one.
        let quarter = f64::from(45.0f32 * (std::f32::consts::PI / 180.0));
        assert_eq!(mth_sin(quarter), mth_cos(quarter));
        let d = ordered_by_nearest(180.0, 45.0);
        assert_eq!(d[..2], [Direction::North, Direction::Down]);
        assert_eq!(ordered_by_nearest(180.0, 46.0)[0], Direction::Down);
    }

    #[test]
    fn sine_table_samples() {
        assert_eq!(mth_sin(0.0), 0.0);
        assert_eq!(mth_cos(0.0), 1.0);
        assert!((mth_sin(std::f64::consts::FRAC_PI_2) - 1.0).abs() < 1e-7);
    }
}
