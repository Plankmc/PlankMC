//! The lockstep extension (ADR 0029): Plank's half of the deterministic differential against the
//! Paper test plugin, written as a game hook so it can later be re-exposed as a plugin.
//!
//! It maps one to one onto the Paper plugin (`docker/paper/seed-plugin`, `Lockstep.java`):
//! `/lockstep begin <seed>` is [`Lockstep::begin`] (reseed every random the game draws from the
//! scenario seed, switch the activation ranges off), `ServerTickEndEvent` is the
//! [`GameHooks::tick_end`] hook (one dump record per tick) and the dump format is the same text,
//! number formatting included.

#![allow(
    clippy::fn_params_excessive_bools,
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::missing_panics_doc,
    reason = "a test-support extension: it formats numbers like Java and panics on a broken scenario"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Mutex;

use crate::hooks::{GameHooks, Scope, TickEnd};
use crate::world::BlockWorld;

/// `Double.toString`.
pub fn java_double(value: f64) -> String {
    let mut sci = format!("{:e}", value.abs());
    // Java renders at least two digits, the closest pair (`Double.MIN_VALUE` is 4.9E-324).
    if value.is_finite() && !sci.split('e').next().is_some_and(|m| m.contains('.')) {
        sci = format!("{:.1e}", value.abs());
    }
    java_shortest(
        value.is_nan(),
        value.is_infinite(),
        value < 0.0 || (value == 0.0 && value.is_sign_negative()),
        value == 0.0,
        &sci,
        value,
    )
}

/// `Float.toString`.
pub fn java_float(value: f32) -> String {
    let mut sci = format!("{:e}", value.abs());
    // An exact tie between two shortest digit strings (471.140625 is 471.14062 and 471.14063):
    // Java takes the even last digit, Rust's formatter the odd one.
    if value.is_finite()
        && let Some((mantissa, exp)) = sci.split_once('e')
    {
        let last = mantissa.chars().last().and_then(|c| c.to_digit(10));
        if let Some(d) = last.filter(|d| d % 2 == 1 && mantissa.len() > 2) {
            let lower = format!("{}{}e{exp}", &mantissa[..mantissa.len() - 1], d - 1);
            let exact = f64::from(value.abs());
            if let (Ok(down), Ok(up), Ok(back)) = (
                lower.parse::<f64>(),
                sci.parse::<f64>(),
                lower.parse::<f32>(),
            ) && back.to_bits() == value.abs().to_bits()
                && ((up - exact).abs() - (exact - down).abs()).abs() < exact * 1e-12
            {
                sci = lower;
            }
        }
    }
    if value.is_finite() && !sci.split('e').next().is_some_and(|m| m.contains('.')) {
        sci = format!("{:.1e}", value.abs());
    }
    java_shortest(
        value.is_nan(),
        value.is_infinite(),
        value < 0.0 || (value == 0.0 && value.is_sign_negative()),
        value == 0.0,
        &sci,
        f64::from(value),
    )
}

/// Java's text of a number from Rust's shortest scientific form (`d.ddde-5`): plain decimal
/// between 1e-3 and 1e7, else `d.dddE-5` with at least one digit after the point.
fn java_shortest(
    nan: bool,
    inf: bool,
    negative: bool,
    zero: bool,
    sci: &str,
    value: f64,
) -> String {
    if nan {
        return "NaN".to_owned();
    }
    let sign = if negative { "-" } else { "" };
    if inf {
        return format!("{sign}Infinity");
    }
    if zero {
        return format!("{sign}0.0");
    }
    let (mantissa, exp) = sci.split_once('e').expect("scientific form");
    let exp: i32 = exp.parse().expect("exponent");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() {
        "0".to_owned()
    } else {
        digits.to_owned()
    };
    let abs = value.abs();
    if (1e-3..1e7).contains(&abs) {
        if exp >= 0 {
            let int_len = exp as usize + 1;
            let padded = if digits.len() < int_len {
                format!("{digits}{}", "0".repeat(int_len - digits.len()))
            } else {
                digits.clone()
            };
            let (int, frac) = padded.split_at(int_len);
            format!("{sign}{int}.{}", if frac.is_empty() { "0" } else { frac })
        } else {
            format!("{sign}0.{}{digits}", "0".repeat((-exp - 1) as usize))
        }
    } else {
        let (first, rest) = digits.split_at(1);
        format!(
            "{sign}{first}.{}E{exp}",
            if rest.is_empty() { "0" } else { rest }
        )
    }
}

/// `UUID.toString`.
pub fn java_uuid(uuid: u128) -> String {
    let hex = format!("{uuid:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// The plugin-shaped extension: install it as the level's hooks and call [`Lockstep::begin`].
#[derive(Debug, Default)]
pub struct Lockstep {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    labels: BTreeMap<i32, String>,
    out: String,
    record: usize,
}

impl Lockstep {
    /// A fresh extension; `header` is the first comment line of the dump.
    pub fn new(header: &str) -> Self {
        let state = State {
            out: format!("# {header}\n"),
            ..State::default()
        };
        Self {
            state: Mutex::new(state),
        }
    }

    /// `/lockstep begin`: reseeds the level's randoms from `seed` and turns the activation
    /// ranges off (see [`crate::world::memory::MemoryWorld::seed_lockstep`]).
    pub fn begin(world: &mut crate::world::memory::MemoryWorld, seed: i64, spawning_chunks: u32) {
        world.seed_lockstep(seed, spawning_chunks);
    }

    /// Appends the record of the current state (record 0 is the setup, taken by the caller).
    pub fn snapshot(&self, world: &dyn BlockWorld) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let State {
            labels,
            out,
            record,
        } = &mut *state;
        dump_world(world, *record, labels, out);
        *record += 1;
    }

    /// The dump so far.
    pub fn text(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .out
            .clone()
    }

    /// The label (`E1`, ...) given to the entity `id`, once it has been dumped.
    pub fn label_of(&self, id: i32) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .labels
            .get(&id)
            .cloned()
    }
}

impl GameHooks for Lockstep {
    fn tick_end(&self, scope: Scope, event: &TickEnd<'_>) {
        let _ = scope;
        self.snapshot(event.world);
    }
}

/// Spawns a `name` mob at `at` as the Paper plugin does: yaw 0, then `finalizeSpawn` with the
/// command reason, then added. Returns its id.
pub fn spawn_like_plugin(
    world: &mut crate::world::memory::MemoryWorld,
    name: &str,
    at: plank_types::Vec3,
) -> i32 {
    use crate::entity::EntityKind;
    use crate::entity::mob::spawn;
    use crate::hooks::SpawnReason;
    let type_id = crate::entity::types::type_id(name).unwrap();
    let mut entity = spawn::create(world, type_id, at);
    // `snapTo(.., yaw 0, pitch 0)` of the plugin's location, before `finalizeSpawn`.
    entity.base.yaw = 0.0;
    entity.base.old_yaw = 0.0;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = 0.0;
        mob.mob.body.old_head_yaw = 0.0;
        mob.mob.body.body_yaw = 0.0;
        mob.mob.body.old_body_yaw = 0.0;
    }
    spawn::finalize_spawn(
        world,
        &mut entity,
        SpawnReason::Command,
        &mut spawn::SpawnGroupData::default(),
    );
    spawn::add_mob(world, entity, SpawnReason::Command).expect("the spawn was cancelled")
}

fn dump_world(
    world: &dyn BlockWorld,
    record: usize,
    labels: &mut BTreeMap<i32, String>,
    out: &mut String,
) {
    use crate::entity::EntityKind;
    use crate::entity::mob::species::Species;
    let context = world.context_ref();
    let mut all: Vec<_> = context.entities.iter().collect();
    all.sort_by_key(|e| e.base.id);
    let _ = writeln!(
        out,
        "t{record} #streams E={:x} L={:x} n={}",
        context.entity_random.state() as u64,
        context.random.state(),
        all.len()
    );
    for entity in all {
        let next = labels.len() + 1;
        let label = labels
            .entry(entity.base.id)
            .or_insert_with(|| format!("E{next}"))
            .clone();
        let base = &entity.base;
        let name = crate::entity::types::type_name(base.type_id).unwrap_or("?");
        let _ = write!(
            out,
            "t{record} {label} {} uuid={} pos={},{},{} mot={},{},{} yaw={} pitch={} ground={}",
            name.strip_prefix("minecraft:").unwrap_or(name),
            java_uuid(base.uuid),
            java_double(base.pos.x),
            java_double(base.pos.y),
            java_double(base.pos.z),
            java_double(base.motion.x),
            java_double(base.motion.y),
            java_double(base.motion.z),
            java_float(base.yaw),
            java_float(base.pitch),
            base.on_ground
        );
        if let EntityKind::Mob(mob) = &entity.kind {
            let _ = write!(
                out,
                " head={} body={} hp={}",
                java_float(mob.mob.body.head_yaw),
                java_float(mob.mob.body.body_yaw),
                java_float(mob.living.health)
            );
            let target = mob
                .ai
                .as_ref()
                .and_then(|ai| crate::entity::ai::Navigator::target_pos(&ai.navigation));
            match target {
                Some(t) => {
                    let _ = write!(out, " tgt={},{},{}", t.x, t.y, t.z);
                }
                None => out.push_str(" tgt=-"),
            }
            if let Some(ageable) = &mob.mob.ageable {
                let _ = write!(out, " age={} love={}", ageable.age, ageable.in_love);
            }
            if let Species::Chicken(data) = &mob.species {
                let _ = write!(out, " egg={}", data.egg_time);
            }
        }
        out.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_float_breaks_exact_ties_to_the_even_digit() {
        assert_eq!(java_float(f32::from_bits(0x43eb_9200)), "471.14062");
        assert_eq!(java_double(f64::from_bits(1)), "4.9E-324");
        assert_eq!(java_double(100.0), "100.0");
        assert_eq!(java_double(1e-5), "1.0E-5");
        assert_eq!(java_float(1.5), "1.5");
        assert_eq!(java_float(0.1), "0.1");
        assert_eq!(java_float(-5.189_553_3), "-5.1895533");
    }
}
