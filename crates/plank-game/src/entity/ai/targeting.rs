//! `TargetingConditions` (M11a design §3.3 GS, A3).
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    reason = "SK stub: GS fills the bodies and drops this allow"
)]

use super::LivingFacts;
use super::sensing::Sensing;
use crate::entity::mob::MobCtx;

/// `TargetingConditions`.
#[derive(Debug, Clone, Copy)]
pub struct TargetingConditions {
    /// `isCombat`.
    pub combat: bool,
    /// The range, `None` for any.
    pub range: Option<f64>,
    /// `ignoreLineOfSight`.
    pub check_line_of_sight: bool,
    /// `ignoreInvisibilityTesting`.
    pub test_invisible: bool,
    /// The extra selector.
    pub selector: Option<fn(&LivingFacts) -> bool>,
}

impl TargetingConditions {
    /// `forCombat()`.
    pub const fn combat() -> Self {
        Self {
            combat: true,
            range: None,
            check_line_of_sight: true,
            test_invisible: true,
            selector: None,
        }
    }

    /// `forNonCombat()`.
    pub const fn non_combat() -> Self {
        Self {
            combat: false,
            ..Self::combat()
        }
    }

    /// `range(range)`.
    pub const fn range(self, range: f64) -> Self {
        Self {
            range: Some(range),
            ..self
        }
    }

    /// `ignoreLineOfSight()`.
    pub const fn ignore_line_of_sight(self) -> Self {
        Self {
            check_line_of_sight: false,
            ..self
        }
    }

    /// `ignoreInvisibilityTesting()`.
    pub const fn ignore_invisibility_testing(self) -> Self {
        Self {
            test_invisible: false,
            ..self
        }
    }

    /// `selector(predicate)`.
    pub const fn selector(self, selector: fn(&LivingFacts) -> bool) -> Self {
        Self {
            selector: Some(selector),
            ..self
        }
    }

    /// `test(level, targeter, target)`.
    pub fn test(
        &self,
        mob: &mut MobCtx<'_>,
        sensing: Option<&mut Sensing>,
        target: &LivingFacts,
    ) -> bool {
        false
    }
}
