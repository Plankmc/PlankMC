//! `WallClimberNavigation` (M11a design §5 NV, P7): every `createPath` remembers its target
//! (`pathToPosition`); `moveTo(entity)` searches with reach 0 and, without a path, keeps the
//! target and still answers true; once the path is done the mob walks straight at the
//! remembered block until it is within its width of it.

use super::{NavKind, PathNavigation, closer_to_center_than, containing};
use crate::entity::ai::control::MoveControl;
use crate::entity::mob::MobCtx;
use plank_types::Vec3;

/// The tick of a wall climber whose path is done.
pub(super) fn tick_pending(nav: &mut PathNavigation, mob: &MobCtx<'_>, moves: &mut MoveControl) {
    let NavKind::WallClimber { pending } = &mut nav.kind else {
        return;
    };
    let Some((target, _)) = *pending else {
        return;
    };
    let base = mob.base();
    let width = f64::from(base.width);
    let pos = base.pos;
    let far = !closer_to_center_than(target, pos, width);
    let column = containing(Vec3::new(f64::from(target.x), pos.y, f64::from(target.z)));
    let far_above = !(pos.y > f64::from(target.y) && closer_to_center_than(column, pos, width));
    if far && far_above {
        moves.set_wanted_position(
            f64::from(target.x),
            f64::from(target.y),
            f64::from(target.z),
            nav.speed_modifier,
        );
    } else {
        *pending = None;
    }
}
