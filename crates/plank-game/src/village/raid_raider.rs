//! Raid membership (M11e SK-W): the raiders of a raid by UUID and its leader.
//!
//! A raid owns ids and UUID sets, never entity references (design §1), so a membership
//! survives an unload and reload of its raiders: the entity that loads with one of these
//! UUIDs joins the raid again. RV owns the join/leave rules, the leader election and the
//! boss-health updates; this module only holds the set and the neutral hooks.

use std::collections::BTreeSet;

/// The raiders of one raid: their UUIDs and the current leader.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RaidMembership {
    raiders: BTreeSet<u128>,
    leader: Option<u128>,
}

impl RaidMembership {
    /// An empty membership.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether no raider is a member.
    pub fn is_empty(&self) -> bool {
        self.raiders.is_empty()
    }

    /// The number of members.
    pub fn len(&self) -> usize {
        self.raiders.len()
    }

    /// Whether `uuid` is a member.
    pub fn contains(&self, uuid: u128) -> bool {
        self.raiders.contains(&uuid)
    }

    /// The members, in UUID order.
    pub fn raiders(&self) -> impl Iterator<Item = u128> + '_ {
        self.raiders.iter().copied()
    }

    /// The leader, if one was elected.
    pub fn leader(&self) -> Option<u128> {
        self.leader
    }

    /// Joins `uuid` (the leader stays unless `as_leader`), `false` when it already was one.
    pub fn join(&mut self, uuid: u128, as_leader: bool) -> bool {
        if as_leader {
            self.leader = Some(uuid);
        }
        self.raiders.insert(uuid)
    }

    /// Removes `uuid` (a leader leaves the raid without a leader), `false` when it was none.
    pub fn leave(&mut self, uuid: u128) -> bool {
        if self.leader == Some(uuid) {
            self.leader = None;
        }
        self.raiders.remove(&uuid)
    }
}

/// What the raid code reports about a raider (M11e SK-W). The neutral implementation does
/// nothing; RV implements the rules behind it.
pub trait RaiderHooks {
    /// Whether raider `raider` may join raid `raid`.
    fn can_join(&mut self, raid: i32, raider: i32) -> bool {
        let _ = (raid, raider);
        true
    }

    /// `raider` joined `raid`.
    fn joined(&mut self, raid: i32, raider: i32) {
        let _ = (raid, raider);
    }

    /// `raider` left `raid` (death, conversion, despawn or unload).
    fn left(&mut self, raid: i32, raider: i32) {
        let _ = (raid, raider);
    }
}

/// The neutral raider hooks: every join is allowed and nothing is reported.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoRaiderHooks;

impl RaiderHooks for NoRaiderHooks {}
