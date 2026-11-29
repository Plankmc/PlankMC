//! The behavior library (M11a design §5 BH): the generic behaviors of the reference brain
//! mobs, general enough for M11c and M11d. The dispatch is in `brain::behavior` (SK).

pub mod cooldown;
pub mod idle;
pub mod look;
pub mod love;
pub mod panic;
pub mod stroll;
pub mod swim;
pub mod temptation;
pub mod walk;
