//! Step and swim sounds of moving entities (`playStepSound`, `nextStep`, `waterSwimSound`,
//! the amethyst chime and their class overrides), as one table by entity type.
//!
//! Every sound plays at the entity's position in its sound source, and not at all for a
//! silent entity. The random draws (the chime's pitch, the swim pitch) come from the entity
//! random and happen for silent entities too.

use std::sync::OnceLock;

use plank_types::{BlockPos, Vec3};

use super::Mob;
use super::kinds::{chicken, copper_golem, horse, strider, sulfur_cube, wolf};
use super::sounds::sound_id;
use super::species::Species;
use crate::blocks::families::state::in_static_tag;
use crate::entity::events::EntityEvent;
use crate::entity::{Entity, EntityKind};
use crate::world::BlockWorld;
use crate::world::events::SoundSource;

/// How a type steps (`playStepSound`).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    /// The step sound of the block.
    Block,
    /// An empty override: the walked distance still counts.
    Silent,
    /// One event at this volume and pitch 1.
    Fixed(&'static str, f32),
    /// The sound variant's step.
    Cow,
    Pig,
    Chicken,
    Wolf,
    Turtle,
    /// The step of the oxidation stage.
    CopperGolem,
    /// The lava step in lava.
    Strider,
    /// The block step, silent while the body slot holds an item.
    SulfurCube,
    /// `(step, step on sand, volume)`.
    Camel(&'static str, &'static str, f32),
    /// The horses' and llamas' own rule.
    Horse,
}

/// What a type plays when it paddles (`getSwimSound` and `playSwimSound`).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Swim {
    Named(&'static str),
    /// Half as loud again.
    Turtle,
    /// Adult or baby.
    Nautilus,
    SkeletonHorse,
}

/// The sound rules of one entity type.
#[derive(Debug, Clone, Copy)]
struct Rule {
    step: Step,
    swim: Swim,
    /// Whether the movement emission plays sounds at all.
    sounds: bool,
    /// The walked distance to the next step, where it is not the next whole block.
    stride: Option<f32>,
}

const DEFAULT: Rule = Rule {
    step: Step::Block,
    swim: Swim::Named("minecraft:entity.generic.swim"),
    sounds: true,
    stride: None,
};

/// The rule of the type `name` (without its namespace).
#[allow(clippy::too_many_lines, reason = "one row per entity type")]
fn rule_of(name: &str) -> Rule {
    use Step::{Camel, Fixed, Silent};

    let step = match name {
        "allay" | "bee" | "happy_ghast" | "nautilus" | "zombie_nautilus" | "cod" | "salmon"
        | "tropical_fish" | "pufferfish" | "tadpole" => Silent,
        "cow" => Step::Cow,
        "mooshroom" => Fixed("minecraft:entity.cow.step", 0.15),
        "pig" => Step::Pig,
        "chicken" => Step::Chicken,
        "wolf" => Step::Wolf,
        "turtle" => Step::Turtle,
        "copper_golem" => Step::CopperGolem,
        "strider" => Step::Strider,
        "sulfur_cube" => Step::SulfurCube,
        "camel" => Camel(
            "minecraft:entity.camel.step",
            "minecraft:entity.camel.step_sand",
            1.0,
        ),
        "camel_husk" => Camel(
            "minecraft:entity.camel_husk.step",
            "minecraft:entity.camel_husk.step_sand",
            0.4,
        ),
        "horse" | "donkey" | "mule" | "skeleton_horse" | "zombie_horse" | "llama"
        | "trader_llama" => Step::Horse,
        "sheep" => Fixed("minecraft:entity.sheep.step", 0.15),
        "goat" => Fixed("minecraft:entity.goat.step", 0.15),
        "polar_bear" => Fixed("minecraft:entity.polar_bear.step", 0.15),
        "panda" => Fixed("minecraft:entity.panda.step", 0.15),
        "parrot" => Fixed("minecraft:entity.parrot.step", 0.15),
        "armadillo" => Fixed("minecraft:entity.armadillo.step", 0.15),
        "sniffer" => Fixed("minecraft:entity.sniffer.step", 0.15),
        "frog" => Fixed("minecraft:entity.frog.step", 0.15),
        "ravager" => Fixed("minecraft:entity.ravager.step", 0.15),
        "creaking" => Fixed("minecraft:entity.creaking.step", 0.15),
        "hoglin" => Fixed("minecraft:entity.hoglin.step", 0.15),
        "zoglin" => Fixed("minecraft:entity.zoglin.step", 0.15),
        "piglin" => Fixed("minecraft:entity.piglin.step", 0.15),
        "piglin_brute" => Fixed("minecraft:entity.piglin_brute.step", 0.15),
        "spider" | "cave_spider" => Fixed("minecraft:entity.spider.step", 0.15),
        "zombie" | "zombified_piglin" => Fixed("minecraft:entity.zombie.step", 0.15),
        "husk" => Fixed("minecraft:entity.husk.step", 0.15),
        "drowned" => Fixed("minecraft:entity.drowned.step", 0.15),
        "zombie_villager" => Fixed("minecraft:entity.zombie_villager.step", 0.15),
        "frostbite" => Fixed("minecraft:entity.frostbite.step", 0.15),
        "skeleton" => Fixed("minecraft:entity.skeleton.step", 0.15),
        "stray" => Fixed("minecraft:entity.stray.step", 0.15),
        "bogged" => Fixed("minecraft:entity.bogged.step", 0.15),
        "parched" => Fixed("minecraft:entity.parched.step", 0.15),
        "wither_skeleton" => Fixed("minecraft:entity.wither_skeleton.step", 0.15),
        "iron_golem" => Fixed("minecraft:entity.iron_golem.step", 1.0),
        "warden" => Fixed("minecraft:entity.warden.step", 10.0),
        _ => Step::Block,
    };
    let swim = match name {
        // Every `Monster` but the drowned, and the hoglin.
        "blaze" | "bogged" | "cave_spider" | "creaking" | "creeper" | "enderman" | "evoker"
        | "frostbite" | "giant" | "hoglin" | "husk" | "illusioner" | "parched" | "piglin"
        | "piglin_brute" | "pillager" | "ravager" | "skeleton" | "spider" | "stray" | "vex"
        | "vindicator" | "warden" | "witch" | "wither" | "wither_skeleton" | "zoglin"
        | "zombie" | "zombie_villager" | "zombified_piglin" => {
            Swim::Named("minecraft:entity.hostile.swim")
        }
        "drowned" => Swim::Named("minecraft:entity.drowned.swim"),
        "cod" | "salmon" | "tropical_fish" | "pufferfish" | "tadpole" => {
            Swim::Named("minecraft:entity.fish.swim")
        }
        "dolphin" => Swim::Named("minecraft:entity.dolphin.swim"),
        "axolotl" => Swim::Named("minecraft:entity.axolotl.swim"),
        "turtle" => Swim::Turtle,
        "nautilus" => Swim::Nautilus,
        "zombie_nautilus" => Swim::Named("minecraft:entity.zombie_nautilus.swim"),
        "skeleton_horse" => Swim::SkeletonHorse,
        _ => DEFAULT.swim,
    };
    Rule {
        step,
        swim,
        // `MovementEmission.EVENTS`: game events but no sound.
        sounds: !matches!(
            name,
            "bat"
                | "squid"
                | "glow_squid"
                | "silverfish"
                | "endermite"
                | "guardian"
                | "elder_guardian"
                | "breeze"
        ),
        stride: match name {
            "turtle" => Some(0.15),
            "strider" => Some(0.6),
            "warden" => Some(0.55),
            _ => None,
        },
    }
}

/// The rules of the entity type `type_id`, from a table built once.
fn rule(type_id: i32) -> Rule {
    static TABLE: OnceLock<Vec<Rule>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        plank_data::entities::ENTITY_TYPES
            .iter()
            .map(|entity| rule_of(entity.name.trim_start_matches("minecraft:")))
            .collect()
    });
    usize::try_from(type_id)
        .ok()
        .and_then(|index| table.get(index))
        .copied()
        .unwrap_or(DEFAULT)
}

/// Whether moves of the type play step and swim sounds (the events-only types do not).
pub(crate) fn emits_sounds(type_id: i32) -> bool {
    rule(type_id).sounds
}

/// The type's own distance to the next step (`nextStep` overrides), `None` for the next
/// whole block.
pub(crate) fn stride(type_id: i32) -> Option<f32> {
    rule(type_id).stride
}

/// The stored mob `id` with its record.
fn mob_of(world: &dyn BlockWorld, id: i32) -> Option<(&Entity, &Mob)> {
    let entity = world.context_ref().entities.get(id)?;
    match &entity.kind {
        EntityKind::Mob(mob) => Some((entity, mob)),
        _ => None,
    }
}

fn push(
    world: &mut dyn BlockWorld,
    sound: Option<u32>,
    source: SoundSource,
    pos: Vec3,
    volume: f32,
    pitch: f32,
) {
    if let Some(sound) = sound {
        world.context().events.entities.push(EntityEvent::Sound {
            sound,
            source,
            pos,
            volume,
            pitch,
            except: None,
        });
    }
}

/// `playStepSound(pos, state)` of the stored mob `id` stepping on `block_state`.
pub fn play_step_sound(world: &mut dyn BlockWorld, id: i32, block_pos: BlockPos, block_state: u16) {
    let Some((entity, mob)) = mob_of(world.as_dyn(), id) else {
        return;
    };
    let step = rule(entity.base.type_id).step;
    if step == Step::Horse {
        horse::play_step_sound(world, id, block_pos, block_state);
        return;
    }
    if entity.base.silent {
        return;
    }
    let (pos, source) = (entity.base.pos, mob.sound_source());
    let block = || {
        plank_data::physics::state(block_state).map(|physics| {
            let sound_type = physics.sound_type();
            (
                sound_type.step_event(),
                sound_type.volume * 0.15,
                sound_type.pitch,
            )
        })
    };
    let at = |name: &str, volume: f32| Some((sound_id(name), volume, 1.0));
    let sound = match step {
        Step::Block => block(),
        Step::SulfurCube if !sulfur_cube::has_body(mob) => block(),
        Step::Silent | Step::SulfurCube | Step::Horse => None,
        Step::Fixed(name, volume) => at(name, volume),
        Step::Cow => at(
            match &mob.species {
                Species::Cow(cow) if cow.sound_variant == "minecraft:moody" => {
                    "minecraft:entity.cow_moody.step"
                }
                _ => "minecraft:entity.cow.step",
            },
            0.15,
        ),
        Step::Pig => at(
            if mob.is_baby() {
                "minecraft:entity.baby_pig.step"
            } else {
                "minecraft:entity.pig.step"
            },
            0.15,
        ),
        Step::Chicken => Some((chicken::sounds(mob, entity.base.type_id).step, 0.15, 1.0)),
        Step::Wolf => Some((wolf::sounds(mob).step, 0.15, 1.0)),
        Step::Turtle => at(
            if mob.is_baby() {
                "minecraft:entity.turtle.shamble_baby"
            } else {
                "minecraft:entity.turtle.shamble"
            },
            0.15,
        ),
        Step::CopperGolem => Some((copper_golem::sounds(mob).step, 1.0, 1.0)),
        Step::Strider => at(
            if strider::in_lava(world.as_dyn(), id) {
                "minecraft:entity.strider.step_lava"
            } else {
                "minecraft:entity.strider.step"
            },
            1.0,
        ),
        Step::Camel(plain, sand, volume) => at(
            if in_static_tag(block_state, "minecraft:camel_sand_step_sound_blocks") {
                sand
            } else {
                plain
            },
            volume,
        ),
    };
    if let Some((sound, volume, pitch)) = sound {
        push(world, sound, source, pos, volume, pitch);
    }
}

/// `crystalSoundIntensity` and `lastCrystalSoundPlayTick`, neither saved.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Chime {
    intensity: f32,
    last_tick: i32,
}

/// The amethyst chime after a step on a crystal sound block, at most once per 20 ticks.
pub(crate) fn play_chime(world: &mut dyn BlockWorld, id: i32, block_state: u16, chime: &mut Chime) {
    if !in_static_tag(block_state, "minecraft:crystal_sound_blocks") {
        return;
    }
    let Some((entity, mob)) = mob_of(world.as_dyn(), id) else {
        return;
    };
    let tick = entity.base.tick_count;
    if tick < chime.last_tick.wrapping_add(20) {
        return;
    }
    let (pos, source, silent) = (entity.base.pos, mob.sound_source(), entity.base.silent);
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
    let decay = 0.997_f64.powf(f64::from(tick.wrapping_sub(chime.last_tick))) as f32;
    chime.intensity = (chime.intensity * decay + 0.07).min(1.0);
    chime.last_tick = tick;
    let pitch = 0.5 + chime.intensity * world.context().entity_random.next_float() * 1.2;
    if !silent {
        let sound = sound_id("minecraft:block.amethyst_block.chime");
        let volume = 0.1 + chime.intensity * 1.2;
        push(world, sound, source, pos, volume, pitch);
    }
}

/// `waterSwimSound` of the stored mob `id`: as loud as its controlling passenger's motion,
/// or its own.
pub(crate) fn play_swim_sound(world: &mut dyn BlockWorld, id: i32) {
    let Some((entity, mob)) = mob_of(world.as_dyn(), id) else {
        return;
    };
    let swim = rule(entity.base.type_id).swim;
    let (pos, source, silent) = (entity.base.pos, mob.sound_source(), entity.base.silent);
    let (on_ground, ridden) = (entity.base.on_ground, !entity.base.passenger_ids.is_empty());
    let baby = mob.is_baby();
    let own = entity.base.motion;
    let (motion, factor) = if crate::entity::riding::controlling_player_of_level(world.as_dyn(), id)
        .is_some()
    {
        // A rider's motion is not simulated on the server.
        (Vec3::ZERO, 0.4_f32)
    } else if let Some(rider) = crate::entity::mount::controlling_passenger(world.as_dyn(), id) {
        let motion = world
            .context_ref()
            .entities
            .get(rider)
            .map_or(Vec3::ZERO, |e| e.base.motion);
        (motion, 0.4)
    } else {
        (own, 0.35)
    };
    let fifth = f64::from(0.2_f32);
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
    let length = (motion.x * motion.x * fifth + motion.y * motion.y + motion.z * motion.z * fifth)
        .sqrt() as f32;
    let mut volume = (length * factor).min(1.0);
    let name = match swim {
        Swim::Named(name) => name,
        Swim::Turtle => {
            volume *= 1.5;
            "minecraft:entity.turtle.swim"
        }
        Swim::Nautilus if baby => "minecraft:entity.baby_nautilus.swim",
        Swim::Nautilus => "minecraft:entity.nautilus.swim",
        Swim::SkeletonHorse if on_ground => {
            volume = 0.3;
            skeleton_horse_water_step(world, id, ridden)
        }
        Swim::SkeletonHorse => {
            volume = (volume * 25.0).min(0.1);
            "minecraft:entity.skeleton_horse.swim"
        }
    };
    let random = &mut world.context().entity_random;
    let pitch = 1.0 + (random.next_float() - random.next_float()) * 0.4;
    if !silent {
        push(world, sound_id(name), source, pos, volume, pitch);
    }
}

/// `SkeletonHorse.getSwimSound` on the ground: the wading step, or for a ridden one the
/// gallop on the counter it shares with the land gallop.
fn skeleton_horse_water_step(world: &mut dyn BlockWorld, id: i32, ridden: bool) -> &'static str {
    const STEP: &str = "minecraft:entity.skeleton_horse.step_water";
    if !ridden {
        return STEP;
    }
    let count = match world.context().entities.get_mut(id).map(|e| &mut e.kind) {
        Some(EntityKind::Mob(mob)) => super::kinds::abstract_horse::with_horse_mut(mob, |h| {
            h.gallop_sound_counter += 1;
            h.gallop_sound_counter
        }),
        _ => None,
    };
    match count {
        Some(count) if count > 5 && count % 3 == 0 => {
            "minecraft:entity.skeleton_horse.gallop_water"
        }
        Some(count) if count <= 5 => STEP,
        _ => "minecraft:entity.skeleton_horse.swim",
    }
}

#[cfg(test)]
mod tests;
