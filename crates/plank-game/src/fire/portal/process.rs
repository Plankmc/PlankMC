//! Portal timing (M12, package Q2): vanilla's `PortalProcessor` and the portal parts of
//! `Entity` (`setAsInsidePortal`, `handlePortal`, the portal cooldown).
//!
//! A portal block's `entityInside` records the entity as inside ([`set_as_inside_portal`]): an
//! entity on cooldown only has its cooldown restarted; otherwise a new process starts when it
//! has none or one of another portal type, and a process not yet marked this tick takes the new
//! entry position and the mark.
//!
//! [`handle_portal`] runs once per tick: the cooldown counts down by one (not for a player
//! changing level, vanilla's `ServerPlayer.processPortalCooldown`: from the cross-level
//! `respawn` until the client confirms the teleport), then a process marked
//! this tick clears the mark and fires when the entity may travel and its time, counted up
//! after the comparison while allowed (`allowed && portalTime++`), had reached the portal's
//! transition time; firing restarts the cooldown
//! at the entity's delay ([`dimension_changing_delay`]). An unmarked process loses 4 ticks of
//! time (never below 0) and is dropped once it is at 0. A fired process stays, so standing in
//! a nether portal after arriving keeps restarting the cooldown.
//!
//! The transition time ([`transition_time`]) is 0 for every portal and entity but a player in
//! a nether portal: the `players_nether_portal_creative_delay` game rule for an invulnerable
//! player, `players_nether_portal_default_delay` otherwise (never below 0).
//!
//! Paper runs `handlePortal` of players in their base tick and of every other entity after
//! its tick (`postTick`), so a non-player entity crosses in the tick it touched the portal.

use plank_types::BlockPos;

use crate::entity::{Entity, EntityKind};
use crate::world::BlockWorld;

/// Which portal block a process belongs to (vanilla compares the `Portal` instances).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PortalKind {
    /// `minecraft:nether_portal`.
    Nether,
    /// `minecraft:end_portal`.
    End,
    /// `minecraft:end_gateway`.
    Gateway,
}

/// `Entity.getDimensionChangingDelay` of entities without their own value.
pub const DEFAULT_DELAY: i32 = 300;
/// `Player.getDimensionChangingDelay`.
pub const PLAYER_DELAY: i32 = 10;
/// `Projectile.getDimensionChangingDelay`.
pub const PROJECTILE_DELAY: i32 = 2;
/// `VehicleEntity.getDimensionChangingDelay`.
pub const VEHICLE_DELAY: i32 = 10;

/// `PortalProcessor`: the portal an entity is in, where it entered and for how long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortalProcess {
    /// The portal type.
    pub kind: PortalKind,
    /// The portal block the entity last entered (`entryPosition`).
    pub entry: BlockPos,
    /// `portalTime`.
    pub time: i32,
    /// `insidePortalThisTick`.
    pub inside_this_tick: bool,
}

impl PortalProcess {
    /// A process for `kind` entered at `entry`, marked for this tick.
    pub const fn new(kind: PortalKind, entry: BlockPos) -> Self {
        Self {
            kind,
            entry,
            time: 0,
            inside_this_tick: true,
        }
    }

    /// `processPortalTeleportation`: whether the entity travels now (see the module
    /// documentation).
    pub fn process(&mut self, allowed: bool, transition_time: i32) -> bool {
        if !self.inside_this_tick {
            self.time = (self.time - 4).max(0);
            return false;
        }
        self.inside_this_tick = false;
        // `allowed && this.portalTime++ >= transitionTime`: the short-circuit leaves the
        // time alone while the entity may not travel.
        if !allowed {
            return false;
        }
        let reached = self.time >= transition_time;
        self.time = self.time.wrapping_add(1);
        reached
    }

    /// `hasExpired`.
    pub const fn has_expired(&self) -> bool {
        self.time <= 0
    }
}

/// `Entity.setAsInsidePortal(portal, pos)` on an entity's cooldown and process; `delay` is its
/// [`dimension_changing_delay`].
pub fn set_as_inside_portal(
    cooldown: &mut i32,
    process: &mut Option<PortalProcess>,
    kind: PortalKind,
    pos: BlockPos,
    delay: i32,
) {
    if *cooldown > 0 {
        *cooldown = delay;
        return;
    }
    match process {
        Some(current) if current.kind == kind => {
            if !current.inside_this_tick {
                current.entry = pos;
                current.inside_this_tick = true;
            }
        }
        _ => *process = Some(PortalProcess::new(kind, pos)),
    }
}

/// `Entity.handlePortal`'s timing (see the module documentation): the process that fires, if
/// any. The caller looks up the destination from the returned process.
pub fn handle_portal(
    cooldown: &mut i32,
    process: &mut Option<PortalProcess>,
    can_use: bool,
    transition_time: i32,
    delay: i32,
) -> Option<PortalProcess> {
    handle_portal_holding(cooldown, process, can_use, transition_time, delay, false)
}

/// [`handle_portal`] for a player: `changing_level` (`isChangingDimension`) holds the
/// cooldown instead of counting it down.
pub fn handle_portal_holding(
    cooldown: &mut i32,
    process: &mut Option<PortalProcess>,
    can_use: bool,
    transition_time: i32,
    delay: i32,
    changing_level: bool,
) -> Option<PortalProcess> {
    if *cooldown > 0 && !changing_level {
        *cooldown -= 1;
    }
    let current = process.as_mut()?;
    if current.process(can_use, transition_time) {
        *cooldown = delay;
        return Some(*current);
    }
    if current.has_expired() {
        *process = None;
    }
    None
}

/// `Portal.getPortalTransitionTime` (see the module documentation): `player` with whether it
/// is invulnerable, and the two game rules' values.
pub fn transition_time(
    kind: PortalKind,
    player: Option<bool>,
    creative_delay: i32,
    default_delay: i32,
) -> i32 {
    match (kind, player) {
        (PortalKind::Nether, Some(true)) => creative_delay.max(0),
        (PortalKind::Nether, Some(false)) => default_delay.max(0),
        _ => 0,
    }
}

/// `getDimensionChangingDelay` of a stored entity, read with its riders on: a projectile 2, a
/// vehicle (boats and minecarts) 10 whoever sits in it, any other entity 10 (a player's own
/// delay) while its first passenger is a player, else 300.
pub fn dimension_changing_delay(world: &dyn BlockWorld, entity: &Entity) -> i32 {
    let ridden_by_player = || {
        entity
            .base
            .passenger_ids
            .first()
            .is_some_and(|first| world.players().iter().any(|p| p.entity_id == *first))
    };
    match &entity.kind {
        EntityKind::Projectile(_) => PROJECTILE_DELAY,
        EntityKind::Vehicle(_) => VEHICLE_DELAY,
        _ if ridden_by_player() => PLAYER_DELAY,
        _ => DEFAULT_DELAY,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M12 Q3: a player changing level keeps its cooldown; it counts down again afterwards.
    #[test]
    fn a_level_change_holds_the_cooldown() {
        let (mut cooldown, mut process) = (10, None);
        for _ in 0..5 {
            assert!(
                handle_portal_holding(&mut cooldown, &mut process, true, 0, PLAYER_DELAY, true)
                    .is_none()
            );
        }
        assert_eq!(cooldown, 10);
        handle_portal_holding(&mut cooldown, &mut process, true, 0, PLAYER_DELAY, false);
        assert_eq!(cooldown, 9);
    }

    const POS: BlockPos = BlockPos::new(1, 64, 2);

    /// A player in a nether portal with the default delay of 80 ticks travels on the 81st
    /// processing (time 80 reached), then the 10-tick cooldown runs and standing inside keeps
    /// restarting it.
    #[test]
    fn nether_portal_timer_and_cooldown() {
        let (mut cooldown, mut process) = (0, None);
        let delay = transition_time(PortalKind::Nether, Some(false), 0, 80);
        assert_eq!(delay, 80);
        let mut fired = None;
        for tick in 0..100 {
            set_as_inside_portal(&mut cooldown, &mut process, PortalKind::Nether, POS, 10);
            if handle_portal(&mut cooldown, &mut process, true, delay, PLAYER_DELAY).is_some() {
                fired = Some(tick);
                break;
            }
        }
        assert_eq!(fired, Some(80));
        assert_eq!(cooldown, 10);
        // Still inside: the cooldown restarts instead of counting down.
        set_as_inside_portal(&mut cooldown, &mut process, PortalKind::Nether, POS, 10);
        assert_eq!(cooldown, 10);
        assert!(handle_portal(&mut cooldown, &mut process, true, delay, PLAYER_DELAY).is_none());
        assert_eq!(cooldown, 9);
    }

    /// Leaving the portal decays the time by 4 per tick and drops the process at 0; the
    /// creative delay of 0 fires at once; other entities never wait.
    #[test]
    fn decay_and_instant_portals() {
        let (mut cooldown, mut process) = (0, None);
        for _ in 0..10 {
            set_as_inside_portal(&mut cooldown, &mut process, PortalKind::Nether, POS, 10);
            handle_portal(&mut cooldown, &mut process, true, 80, PLAYER_DELAY);
        }
        assert_eq!(process.map(|p| p.time), Some(10));
        for _ in 0..2 {
            handle_portal(&mut cooldown, &mut process, true, 80, PLAYER_DELAY);
        }
        assert_eq!(process.map(|p| p.time), Some(2));
        handle_portal(&mut cooldown, &mut process, true, 80, PLAYER_DELAY);
        assert_eq!(process, None);

        let creative = transition_time(PortalKind::Nether, Some(true), 0, 80);
        set_as_inside_portal(&mut cooldown, &mut process, PortalKind::Nether, POS, 10);
        assert!(handle_portal(&mut cooldown, &mut process, true, creative, 10).is_some());
        assert_eq!(transition_time(PortalKind::Nether, None, 0, 80), 0);
        assert_eq!(transition_time(PortalKind::End, Some(false), 0, 80), 0);

        // An entity that may not travel neither counts nor fires (`allowed && time++`):
        // standing in the portal as a passenger leaves the time where the wait starts.
        let (mut cooldown, mut process) = (0, None);
        set_as_inside_portal(&mut cooldown, &mut process, PortalKind::Gateway, POS, 300);
        assert!(handle_portal(&mut cooldown, &mut process, false, 0, 300).is_none());
        // Still at zero, so the process expires and is dropped.
        assert_eq!(process, None);
        // A long disallowed stay builds nothing: once allowed, the full delay remains.
        for _ in 0..100 {
            set_as_inside_portal(&mut cooldown, &mut process, PortalKind::Nether, POS, 10);
            assert!(handle_portal(&mut cooldown, &mut process, false, 80, PLAYER_DELAY).is_none());
        }
        let mut fired_at = None;
        for tick in 0..100 {
            set_as_inside_portal(&mut cooldown, &mut process, PortalKind::Nether, POS, 10);
            if handle_portal(&mut cooldown, &mut process, true, 80, PLAYER_DELAY).is_some() {
                fired_at = Some(tick);
                break;
            }
        }
        assert_eq!(fired_at, Some(80));
    }

    /// Another portal type replaces the process; a second block of the same portal in the
    /// same tick keeps the first entry.
    #[test]
    fn entry_positions() {
        let (mut cooldown, mut process) = (0, None);
        let other = BlockPos::new(2, 64, 2);
        set_as_inside_portal(&mut cooldown, &mut process, PortalKind::Nether, POS, 10);
        set_as_inside_portal(&mut cooldown, &mut process, PortalKind::Nether, other, 10);
        assert_eq!(process.map(|p| p.entry), Some(POS));
        handle_portal(&mut cooldown, &mut process, true, 80, 10);
        set_as_inside_portal(&mut cooldown, &mut process, PortalKind::Nether, other, 10);
        assert_eq!(process.map(|p| p.entry), Some(other));
        set_as_inside_portal(&mut cooldown, &mut process, PortalKind::End, POS, 10);
        assert_eq!(
            process.map(|p| (p.kind, p.time)),
            Some((PortalKind::End, 0))
        );
    }
}
