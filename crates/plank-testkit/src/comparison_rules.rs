//! What a comparison of two servers' packets may leave out, for the renderers to share: the
//! values that differ between two runs of the same server, and nothing else.
//!
//! * [`random_pitch`]: the sounds whose pitch the official server draws from a random source.
//! * [`spawn_rotation`]: the rotation of an `add_entity`.
//! * [`HeldData`]: what a client holds of each entity's synched data, to tell a resend that
//!   changes nothing from a change (a reset to the default included).

use std::collections::BTreeMap;

use plank_protocol::packets::play::unpack_degrees;
use plank_protocol::packets::play::{AddEntity, LevelParticles, ParticleOptions};

/// Sound names (without `minecraft:`) whose pitch is a fresh random draw wherever the server
/// sends them. A sound not listed (and not a mob voice, see [`is_voice`]) keeps its pitch.
const RANDOM_PITCH_SOUNDS: &[&str] = &[
    "block.amethyst_block.chime",
    "block.big_dripleaf.tilt_down",
    "block.big_dripleaf.tilt_up",
    "block.cave_vines.pick_berries",
    "block.enchantment_table.use",
    "block.ender_chest.close",
    "block.ender_chest.open",
    "block.fire.extinguish",
    "block.piston.contract",
    "block.piston.extend",
    "block.sculk_catalyst.bloom",
    "block.sculk_sensor.clicking",
    "block.sculk_sensor.clicking_stop",
    "block.shulker_box.close",
    "block.shulker_box.open",
    "block.sniffer_egg.crack",
    "block.sniffer_egg.hatch",
    "block.sniffer_egg.plop",
    "block.sweet_berry_bush.pick_berries",
    "block.trial_spawner.spawn_item_begin",
    "block.tripwire.detach",
    "block.wet_sponge.dries",
    "entity.allay.item_thrown",
    "entity.armadillo.eat",
    "entity.armadillo.roll",
    "entity.armadillo.scute_drop",
    "entity.armadillo.unroll_finish",
    "entity.arrow.hit",
    "entity.arrow.shoot",
    "entity.baby_horse.eat",
    "entity.baby_nautilus.eat",
    "entity.baby_pig.eat",
    "entity.boat.paddle_land",
    "entity.boat.paddle_water",
    "entity.camel.dash",
    "entity.camel.eat",
    "entity.camel.sit",
    "entity.camel.stand",
    "entity.camel_husk.dash",
    "entity.camel_husk.eat",
    "entity.camel_husk.sit",
    "entity.camel_husk.stand",
    "entity.cat.purreow",
    "entity.chicken.egg",
    "entity.creaking.activate",
    "entity.creaking.attack",
    "entity.creaking.deactivate",
    "entity.creaking.freeze",
    "entity.creaking.spawn",
    "entity.creaking.sway",
    "entity.creaking.twitch",
    "entity.creaking.unfreeze",
    "entity.donkey.chest",
    "entity.donkey.eat",
    "entity.drowned.shoot",
    "entity.egg.throw",
    "entity.ender_eye.launch",
    "entity.ender_pearl.throw",
    "entity.experience_bottle.throw",
    "entity.fishing_bobber.retrieve",
    "entity.fishing_bobber.splash",
    "entity.fishing_bobber.throw",
    "entity.fox.sleep",
    "entity.frostbite.throw",
    "entity.generic.burn",
    "entity.generic.drink",
    "entity.generic.eat",
    "entity.generic.extinguish_fire",
    "entity.goat.eat",
    "entity.goat.screaming.eat",
    "entity.hoglin.attack",
    "entity.hoglin.converted_to_zombified",
    "entity.horse.eat",
    "entity.ice_ball.break",
    "entity.ice_ball.throw",
    "entity.iron_golem.repair",
    "entity.item.pickup",
    "entity.lingering_potion.throw",
    "entity.llama.chest",
    "entity.llama.eat",
    "entity.llama.spit",
    "entity.magma_cube.jump",
    "entity.mule.chest",
    "entity.mule.eat",
    "entity.nautilus.dash",
    "entity.nautilus.dash_land",
    "entity.nautilus.dash_ready",
    "entity.nautilus.dash_ready_land",
    "entity.nautilus.eat",
    "entity.panda.eat",
    "entity.parrot.eat",
    "entity.phantom.swoop",
    "entity.pig.eat",
    "entity.pig_big.eat",
    "entity.pig_mini.eat",
    "entity.piglin.admiring_item",
    "entity.piglin.converted_to_zombified",
    "entity.piglin.jealous",
    "entity.piglin_brute.converted_to_zombified",
    "entity.polar_bear.warning",
    "entity.puffer_fish.blow_out",
    "entity.puffer_fish.blow_up",
    "entity.rabbit.attack",
    "entity.rabbit.jump",
    "entity.shulker.shoot",
    "entity.skeleton.shoot",
    "entity.slime.attack",
    "entity.slime.jump",
    "entity.slime.jump_small",
    "entity.small_sulfur_cube.eat",
    "entity.sniffer.eat",
    "entity.snow_golem.shoot",
    "entity.snowball.throw",
    "entity.splash_potion.throw",
    "entity.strider.eat",
    "entity.strider.happy",
    "entity.sulfur_cube.bounce",
    "entity.turtle.lay_egg",
    "entity.villager.work_armorer",
    "entity.villager.work_butcher",
    "entity.villager.work_cartographer",
    "entity.villager.work_cleric",
    "entity.villager.work_farmer",
    "entity.villager.work_fisherman",
    "entity.villager.work_fletcher",
    "entity.villager.work_leatherworker",
    "entity.villager.work_librarian",
    "entity.villager.work_mason",
    "entity.villager.work_shepherd",
    "entity.villager.work_toolsmith",
    "entity.villager.work_weaponsmith",
    "entity.wandering_trader.drink_milk",
    "entity.wandering_trader.drink_potion",
    "entity.warden.agitated",
    "entity.warden.attack_impact",
    "entity.warden.listening",
    "entity.warden.listening_angry",
    "entity.warden.tendril_clicks",
    "entity.wind_charge.throw",
    "entity.witch.drink",
    "entity.witch.throw",
    "entity.zoglin.attack",
    "entity.zombie.destroy_egg",
    "entity.zombie_horse.eat",
    "entity.zombie_nautilus.dash",
    "entity.zombie_nautilus.dash_land",
    "entity.zombie_nautilus.dash_ready",
    "entity.zombie_nautilus.dash_ready_land",
    "entity.zombie_nautilus.eat",
    "entity.zombified_piglin.angry",
    "item.bundle.drop_contents",
    "item.bundle.insert",
    "item.bundle.remove_one",
    // `CrossbowItem.onUseTick` draws it from the level random for the loading end, at
    // every quick-charge level; the start and the middle are played at 1.
    "item.crossbow.loading_end",
    "item.firecharge.use",
    "item.flintandsteel.use",
    "item.honey_bottle.drink",
    "item.shield.block",
    "item.shield.break",
    "item.trident.hit_ground",
];

/// The turtle egg sounds and the player's burp.
const RANDOM_PITCH_MORE: &[&str] = &[
    "entity.turtle.egg_break",
    "entity.turtle.egg_crack",
    "entity.turtle.egg_hatch",
    "entity.player.burp",
];

/// Voice-like names whose only caller on the official server plays them at pitch 1
/// (`EyeOfEnder`, `ShulkerBullet`): their pitch shows.
const FIXED_VOICES: &[&str] = &["entity.ender_eye.death", "entity.shulker_bullet.hurt"];

/// The last part of a mob's voice sounds, which play at the mob's voice pitch (two draws of
/// its random), and of the swim, splash, jump and squish sounds, pitched at random too.
const VOICE_ENDINGS: &[&str] = &[
    "ambient",
    "ambient_baby",
    "ambient_land",
    "ambient_water",
    "ambient_with_item",
    "ambient_without_item",
    "angry",
    "celebrate",
    "death",
    "death_baby",
    "death_land",
    "death_small",
    "death_water",
    "flop",
    "hiss",
    "hurt",
    "hurt_baby",
    "hurt_closed",
    "hurt_land",
    "hurt_reduced",
    "hurt_small",
    "hurt_water",
    "idle",
    "idle_air",
    "idle_ground",
    "idle_water",
    "purreow",
    "retreat",
    "scream",
    "screech",
    "shake",
    "splash",
    "splash.high_speed",
    "squirt",
    "squish",
    "squish_small",
    "swim",
    "trade",
    "yes",
    "no",
];

/// Step-like sounds that are pitched at random too.
const DRAWN_STEPS: &[&str] = &[
    "entity.skeleton_horse.gallop_water",
    "entity.skeleton_horse.step_water",
];

/// Whether `name` is a mob's voice (or swim, splash, squish, flop) sound, by its ending. Armor
/// stands play theirs at a fixed pitch, as the callers of [`FIXED_VOICES`] do.
fn is_voice(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("entity.") else {
        return false;
    };
    let Some((entity, ending)) = rest.split_once('.') else {
        return false;
    };
    // A screaming goat's voice has its own names.
    let ending = ending.strip_prefix("screaming.").unwrap_or(ending);
    entity != "armor_stand"
        && !FIXED_VOICES.contains(&name)
        && (VOICE_ENDINGS.contains(&ending)
            // The player's hurt sounds by damage kind, the imitations of a parrot.
            || (entity == "player" && ending.starts_with("hurt_"))
            || (entity == "parrot" && ending.starts_with("imitate."))
            || DRAWN_STEPS.contains(&name))
}

/// Whether `name` is the opening or closing sound of a door, trapdoor, fence gate, chest or
/// barrel (pitched at random).
fn is_lid(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("block.") else {
        return false;
    };
    let Some((block, ending)) = rest.split_once('.') else {
        return false;
    };
    matches!(ending, "open" | "close")
        && ["door", "fence_gate", "chest", "barrel"]
            .iter()
            .any(|kind| block.contains(kind))
}

/// Whether a sound of a listed name is one of its fixed callers, told apart from the drawn
/// ones by what a line shows: the volume, or the `blocks` source. Each plays at pitch 1.
///
/// Not told apart, so still hidden: `entity.silverfish.hurt` of the infested effect has the
/// name, source and volume of the silverfish's own voice, whose drawn pitch can round to 1.
fn fixed_caller(name: &str, from_block: bool, volume: f32, pitch: f32) -> bool {
    #[allow(clippy::float_cmp, reason = "the exact values the fixed callers send")]
    let fixed = pitch == 1.0
        && match name {
            // The allay's duplication; the block's chime and the step chime are quieter.
            "block.amethyst_block.chime" => volume == 2.0,
            // The fox; picking the bush by hand is a block sound.
            "block.sweet_berry_bush.pick_berries" => !from_block,
            // The campfire and the water bottle on dirt; an entity's are not block sounds.
            "entity.generic.extinguish_fire" | "entity.generic.splash" => from_block,
            // The warden's digging, its one call and the shrieker's reply (the voice and the
            // listening sounds have volume 4 and 10).
            "entity.warden.agitated" | "entity.warden.listening_angry" => volume == 5.0,
            _ => false,
        };
    fixed
}

/// The lowest and highest pitch the official server's draws give, from `0.6 - 0.4 = 0.2`
/// to `2.6 + 0.8 = 3.4`, with a margin for the rounding of the rendered value. One range for every sound: it does not
/// tell a baby's voice from an adult's.
const DRAWN_PITCHES: std::ops::RangeInclusive<f32> = 0.19..=3.41;

/// Whether the official server draws the pitch of the sound `name` at random, so that two
/// runs of one server send different values. `from_block`: its source is `blocks`. A pitch no
/// draw can give is not one, so it stays in the row.
pub fn random_pitch(name: &str, from_block: bool, volume: f32, pitch: f32) -> bool {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    // A crossbow's first shot is at 1, the further shots of a Multishot at a drawn pitch.
    if name == "item.crossbow.shoot" {
        #[allow(clippy::float_cmp, reason = "the exact value of the first shot")]
        let first = pitch == 1.0;
        return !first && DRAWN_PITCHES.contains(&pitch);
    }
    DRAWN_PITCHES.contains(&pitch)
        && !fixed_caller(name, from_block, volume, pitch)
        && (RANDOM_PITCH_SOUNDS.contains(&name)
            || RANDOM_PITCH_MORE.contains(&name)
            || is_voice(name)
            || is_lid(name))
}

/// Whether the words of a rendered sound line after its name say the `blocks` source, and its
/// volume: `<source> … volume <v>` or `… src <source> vol <v>`.
fn source_and_volume(line: &str) -> (bool, f32) {
    let words: Vec<&str> = line.split(' ').collect();
    let after = |key: &str| {
        words
            .iter()
            .position(|&word| word == key)
            .and_then(|at| words.get(at + 1).copied())
    };
    let source = after("src").or_else(|| words.get(2).copied());
    let volume = after("volume")
        .or_else(|| after("vol"))
        .and_then(|value| value.parse().ok())
        .unwrap_or(f32::NAN);
    (matches!(source, Some("block" | "4")), volume)
}

/// A line `sound <name> … pitch <p>` or `sound_entity <name> … pitch <p>` without its pitch
/// when [`random_pitch`]; every other line as it is.
pub fn without_random_pitch(line: &str) -> &str {
    let mut words = line.split(' ');
    if !matches!(words.next(), Some("sound" | "sound_entity")) {
        return line;
    }
    let Some(name) = words.next() else {
        return line;
    };
    let Some((head, pitch)) = line.rsplit_once(" pitch ") else {
        return line;
    };
    let (from_block, volume) = source_and_volume(line);
    if pitch
        .parse()
        .is_ok_and(|pitch| random_pitch(name, from_block, volume, pitch))
    {
        head
    } else {
        line
    }
}

/// The entity types launched with a random spread (`Projectile.shoot`, or the fishing hook's
/// own draw): the rotation differs between runs while following the velocity.
const SHOT_KINDS: &[&str] = &[
    "arrow",
    "spectral_arrow",
    "trident",
    "snowball",
    "egg",
    "ender_pearl",
    "experience_bottle",
    "splash_potion",
    "lingering_potion",
    "llama_spit",
    "firework_rocket",
    "small_fireball",
    "fireball",
    "wither_skull",
    "dragon_fireball",
    "wind_charge",
    "breeze_wind_charge",
    // The fishing hook draws a spread per axis itself and turns along the result.
    "fishing_bobber",
    // 26.4: the frostbite's and the player's thrown ice ball.
    "ice_ball",
];

/// Whether the packed `yaw` and `pitch` point along `velocity`, as `Projectile.shoot` sets
/// them (yaw `atan2(x, z)`, pitch `atan2(y, horizontal)`), within two steps of 1/256 turn.
fn follows(velocity: (f64, f64, f64), yaw: i8, pitch: i8) -> bool {
    let (x, y, z) = velocity;
    if x.hypot(y).hypot(z) < 0.1 {
        return false;
    }
    let near = |packed: i8, radians: f64| {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "an angle of at most half a turn, packed modulo a turn"
        )]
        let expected = (radians.to_degrees() * 256.0 / 360.0).floor() as i64;
        let apart = (i64::from(packed) - expected).rem_euclid(256);
        apart <= 2 || apart >= 254
    };
    near(yaw, x.atan2(z)) && near(pitch, y.atan2(x.hypot(z)))
}

/// The rotation of a spawned entity of type `kind`, as the end of its `add_entity` line:
/// ` rot <yaw> <pitch> head <head yaw>` in degrees, or nothing when all three are zero.
///
/// * Items and experience orbs draw their yaw at random: it shows `~`.
/// * A shot projectile whose rotation follows its velocity shows `rot aim` (the spread of a
///   shot is random; the velocity is compared where the suite shows motion). Any other
///   rotation is shown exactly.
pub fn spawn_rotation(kind: &str, add: &AddEntity) -> String {
    let random_yaw = matches!(kind, "item" | "experience_orb");
    let v = add.velocity.0;
    if SHOT_KINDS.contains(&kind) && follows((v.x, v.y, v.z), add.yaw, add.pitch) {
        return if add.head_yaw == 0 {
            " rot aim".to_owned()
        } else {
            format!(" rot aim head {}", unpack_degrees(add.head_yaw))
        };
    }
    if add.pitch == 0 && add.head_yaw == 0 && (random_yaw || add.yaw == 0) {
        return String::new();
    }
    let yaw = if random_yaw {
        "~".to_owned()
    } else {
        unpack_degrees(add.yaw).to_string()
    };
    format!(
        " rot {yaw} {} head {}",
        unpack_degrees(add.pitch),
        unpack_degrees(add.head_yaw)
    )
}

/// The particles the official server sends from a drawn position: water splashes and bubbles
/// (`Entity.sendBubbleColumnParticles`, the water bottle on dirt, the fishing hook), a
/// growing mob's (`AgeableMob`), and a creaking heart's trail.
const DRAWN_PLACE_PARTICLES: &[&str] = &[
    "splash",
    "bubble",
    "fishing",
    "happy_villager",
    "pause_mob_growth",
    "reset_mob_growth",
    "trail",
];

/// A `level_particles` of the particle `name` (without `minecraft:`) as a line: the particle
/// and its option, the position, spread, speed and count. Only what the emitter draws shows
/// `~`:
///
/// * the position of `DRAWN_PLACE_PARTICLES`;
/// * the trail's option too (its target and duration);
/// * the spread (a velocity direction) of the fishing hook's wake, and of the egg bits and the
///   smoke of a mob stamping on a turtle egg (`RemoveBlockGoal`, the only senders of `item`
///   and `poof` at speed 0.15);
/// * the speed of the powder snow's flakes;
/// * the count of the fishing hook's teasing splash (two or three).
pub fn particle_line(name: &str, packet: &LevelParticles) -> String {
    let option = match &packet.particle {
        ParticleOptions::Simple(_) => name.to_owned(),
        _ if name == "trail" => name.to_owned(),
        other => format!("{name} {other:?}"),
    };
    let three = |x: f32, y: f32, z: f32| format!("({x}, {y}, {z})");
    let place = if DRAWN_PLACE_PARTICLES.contains(&name) {
        "~".to_owned()
    } else {
        format!("({:.4}, {:.4}, {:.4})", packet.x, packet.y, packet.z)
    };
    #[allow(clippy::float_cmp, reason = "the exact value the goal sends")]
    let stamped = matches!(name, "item" | "poof") && packet.x_max_speed == 0.15;
    let spread = if name == "fishing" || stamped {
        "~".to_owned()
    } else {
        three(packet.x_dist, packet.y_dist, packet.z_dist)
    };
    let speed = if name == "snowflake" {
        "~".to_owned()
    } else {
        three(packet.x_max_speed, packet.y_max_speed, packet.z_max_speed)
    };
    let count = if name == "splash" && packet.count.0 > 1 {
        "~".to_owned()
    } else {
        packet.count.0.to_string()
    };
    format!("level_particles {option} at {place} dist {spread} speed {speed} count {count}")
}

/// What one client holds of each entity's synched data, by the entity's label, as far as the
/// rendered lines it was given show it.
#[derive(Debug, Clone, Default)]
pub struct HeldData {
    /// Per entity seen spawning: the values sent since, by index.
    entities: BTreeMap<String, BTreeMap<String, String>>,
}

impl HeldData {
    /// A spawn of `label`: the client starts from the type's default values.
    pub fn spawned(&mut self, label: &str) {
        self.entities.insert(label.to_owned(), BTreeMap::new());
    }

    /// Whether the client is known to hold `value` at `index` already.
    pub fn holds(&self, label: &str, index: &str, value: &str) -> bool {
        self.entities
            .get(label)
            .and_then(|values| values.get(index))
            .is_some_and(|held| held == value)
    }

    /// The client was sent `value`.
    pub fn set(&mut self, label: &str, index: &str, value: &str) {
        self.entities
            .entry(label.to_owned())
            .or_default()
            .insert(index.to_owned(), value.to_owned());
    }
}

/// The label and the `(index, value)` pairs of a rendered `entity_data <label> [i=v, …]`
/// line (`None` for another line or one that did not decode).
pub fn data_entries(line: &str) -> Option<(&str, Vec<(&str, &str)>)> {
    let (label, list) = line.strip_prefix("entity_data ")?.split_once(" [")?;
    let list = list.strip_suffix(']')?;
    let mut starts: Vec<usize> = vec![0];
    for (at, _) in list.match_indices(", ") {
        let next = &list[at + 2..];
        let digits = next.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && next[digits..].starts_with('=') {
            starts.push(at + 2);
        }
    }
    let mut entries = Vec::new();
    for (i, &start) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(list.len(), |next| next - 2);
        if let Some(entry) = list[start..end].split_once('=') {
            entries.push(entry);
        }
    }
    Some((label, entries))
}

/// `entity_data <label> [i=v, …]` of `entries`.
pub fn data_line(label: &str, entries: &[(&str, &str)]) -> String {
    let list: Vec<String> = entries.iter().map(|(i, v)| format!("{i}={v}")).collect();
    format!("entity_data {label} [{}]", list.join(", "))
}

/// A sound line reduced to its name, source, volume and fixed pitch, for the suites whose
/// sounds sit at drawn positions: the position, and a pitch [`random_pitch`] says is drawn,
/// differ between runs. `None` for another line.
pub fn sound_shape(line: &str) -> Option<String> {
    let rest = line.strip_prefix("sound ")?;
    let (head, tail) = rest.split_once(" at ").unwrap_or((rest, ""));
    let volume = tail
        .split_once(" volume ")
        .map_or("", |(_, value)| value.split(' ').next().unwrap_or(""));
    let name = head.split(' ').next().unwrap_or("");
    let (from_block, loudness) = source_and_volume(line);
    let pitch = tail
        .split_once(" pitch ")
        .and_then(|(_, value)| value.parse().ok())
        .filter(|&value| !random_pitch(name, from_block, loudness, value))
        .map_or_else(String::new, |value| format!(" pitch {value}"));
    Some(format!("sound {head} volume {volume}{pitch}"))
}

/// A rendered line without the mob flags (synched index 15) of an `entity_data` line, for the
/// suites whose mobs are spawned by the game: the official server draws the left-handed flag
/// at random at the spawn (`Mob.finalizeSpawn`, one in twenty). `None` when nothing else is
/// left.
pub fn without_mob_flags(line: &str) -> Option<String> {
    let Some((label, mut entries)) = data_entries(line) else {
        return Some(line.to_owned());
    };
    entries.retain(|&(index, _)| index != "15");
    (!entries.is_empty()).then(|| data_line(label, &entries))
}

#[cfg(test)]
mod tests {
    use plank_protocol::types::{LpVec3, VarInt};
    use plank_types::Vec3;

    use super::*;

    fn add(velocity: Vec3, yaw: i8, pitch: i8, head_yaw: i8) -> AddEntity {
        AddEntity {
            entity_id: VarInt(1),
            uuid: uuid::Uuid::nil(),
            entity_type: VarInt(0),
            x: 0.0,
            y: 0.0,
            z: 0.0,
            velocity: LpVec3(velocity),
            pitch,
            yaw,
            head_yaw,
            data: VarInt(0),
        }
    }

    #[test]
    fn only_drawn_pitches_are_random() {
        for name in [
            "block.piston.extend",
            "block.wooden_door.open",
            "block.iron_trapdoor.close",
            "block.copper_chest.open",
            "entity.cow.ambient",
            "entity.wolf_angry.hurt",
            "entity.player.hurt_on_fire",
            "minecraft:entity.arrow.shoot",
        ] {
            assert!(random_pitch(name, false, 1.0, 1.0), "{name}");
        }
        for name in [
            "block.lever.click",
            "block.note_block.harp",
            "block.stone.place",
            "block.grass.step",
            "block.vault.open_shutter",
            "entity.tnt.primed",
            "entity.fox.eat",
            "entity.armor_stand.hit",
            "entity.player.attack.strong",
            "entity.zombie.step",
        ] {
            assert!(!random_pitch(name, false, 1.0, 1.0), "{name}");
        }
        assert!(!random_pitch("item.crossbow.shoot", false, 1.0, 1.0));
        assert!(random_pitch("item.crossbow.shoot", false, 1.0, 1.2));
        assert!(random_pitch("item.crossbow.loading_end", false, 1.0, 1.021));
        assert!(!random_pitch(
            "item.crossbow.loading_start",
            false,
            0.5,
            1.0
        ));
        assert!(!random_pitch(
            "item.crossbow.loading_middle",
            false,
            0.5,
            1.0
        ));
        assert_eq!(
            without_random_pitch("sound block.lever.click block volume 0.3 pitch 0.600"),
            "sound block.lever.click block volume 0.3 pitch 0.600"
        );
        assert_eq!(
            without_random_pitch("sound_entity entity.cow.hurt E1 volume 1 pitch 0.913"),
            "sound_entity entity.cow.hurt E1 volume 1"
        );
    }

    /// The sound names of every supported version, without `minecraft:`.
    fn registered_sounds() -> Vec<&'static str> {
        [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ]
        .into_iter()
        .filter_map(|version| {
            plank_data::registry::static_registry_for(version, "minecraft:sound_event")
        })
        .flat_map(|registry| registry.entries)
        .map(|name| name.trim_start_matches("minecraft:"))
        .collect()
    }

    #[test]
    fn every_listed_sound_is_registered() {
        let sounds = registered_sounds();
        assert!(!sounds.is_empty());
        let listed = [
            RANDOM_PITCH_SOUNDS,
            RANDOM_PITCH_MORE,
            FIXED_VOICES,
            DRAWN_STEPS,
            &["item.crossbow.shoot"],
        ];
        let unknown: Vec<&str> = listed
            .into_iter()
            .flatten()
            .copied()
            .filter(|name| !sounds.contains(name))
            .collect();
        assert!(unknown.is_empty(), "not registered: {unknown:?}");
        let unused: Vec<&str> = VOICE_ENDINGS
            .iter()
            .copied()
            .filter(|ending| {
                !sounds.iter().any(|name| {
                    name.starts_with("entity.")
                        && name.ends_with(&format!(".{ending}"))
                        && is_voice(name)
                })
            })
            .collect();
        assert!(unused.is_empty(), "no sound ends in: {unused:?}");
    }

    #[test]
    fn a_fixed_caller_of_a_drawn_sound_shows_its_pitch() {
        for (name, from_block, volume) in [
            ("block.amethyst_block.chime", false, 2.0),
            ("block.sweet_berry_bush.pick_berries", false, 1.0),
            ("entity.generic.extinguish_fire", true, 1.0),
            ("entity.generic.splash", true, 1.0),
            ("entity.warden.agitated", false, 5.0),
            ("entity.warden.listening_angry", false, 5.0),
            ("entity.ender_eye.death", false, 1.0),
            ("entity.shulker_bullet.hurt", false, 1.0),
        ] {
            assert!(!random_pitch(name, from_block, volume, 1.0), "{name}");
        }
        for (name, from_block, volume) in [
            ("block.amethyst_block.chime", true, 1.0),
            ("block.sweet_berry_bush.pick_berries", true, 1.0),
            ("entity.generic.extinguish_fire", false, 0.7),
            ("entity.generic.splash", false, 1.0),
            ("entity.warden.agitated", false, 4.0),
            ("entity.warden.listening_angry", false, 10.0),
            ("entity.silverfish.hurt", false, 1.0),
            ("entity.goat.screaming.ambient", false, 1.0),
        ] {
            assert!(random_pitch(name, from_block, volume, 1.0), "{name}");
        }
        // The same names as lines of the renderers.
        let fox = "sound block.sweet_berry_bush.pick_berries neutral volume 1 pitch 1.000";
        assert_eq!(without_random_pitch(fox), fox);
        assert_eq!(
            without_random_pitch(
                "sound block.sweet_berry_bush.pick_berries block volume 1 pitch 1"
            ),
            "sound block.sweet_berry_bush.pick_berries block volume 1"
        );
        let campfire = "sound entity.generic.extinguish_fire src 4 at (0, 0, 0) vol 1 pitch 1.000";
        assert_eq!(without_random_pitch(campfire), campfire);
    }

    #[test]
    fn a_wrong_spawn_rotation_is_shown() {
        let still = Vec3::ZERO;
        assert_eq!(spawn_rotation("cow", &add(still, 0, 0, 0)), "");
        assert_eq!(
            spawn_rotation("cow", &add(still, 64, 0, 64)),
            " rot 90 0 head 90"
        );
        // An item's yaw is drawn; its pitch and head yaw are not.
        assert_eq!(spawn_rotation("item", &add(still, 77, 0, 0)), "");
        assert_eq!(
            spawn_rotation("item", &add(still, 77, 64, 0)),
            " rot ~ 90 head 0"
        );
        // A shot arrow flies along +x (yaw 90) whatever its spread; facing elsewhere shows.
        let east = Vec3::new(2.0, 0.0, 0.0);
        assert_eq!(spawn_rotation("arrow", &add(east, 63, 0, 0)), " rot aim");
        assert_eq!(spawn_rotation("arrow", &add(east, 0, 0, 0)), "");
        for kind in ["fishing_bobber", "ice_ball"] {
            assert_eq!(spawn_rotation(kind, &add(east, 63, 0, 0)), " rot aim");
        }
        assert_eq!(
            spawn_rotation("arrow", &add(east, -64, 0, 0)),
            " rot -90 0 head 0"
        );
    }

    #[test]
    fn particles_hide_only_what_is_drawn() {
        let mut packet = LevelParticles::single(ParticleOptions::DAMAGE_INDICATOR, 1.0, 2.0, 3.0);
        assert_eq!(
            particle_line("damage_indicator", &packet),
            "level_particles damage_indicator at (1.0000, 2.0000, 3.0000) dist (0, 0, 0) \
             speed (0, 0, 0) count 1"
        );
        assert_eq!(
            particle_line("happy_villager", &packet),
            "level_particles happy_villager at ~ dist (0, 0, 0) speed (0, 0, 0) count 1"
        );
        packet.count = VarInt(3);
        assert_eq!(
            particle_line("splash", &packet),
            "level_particles splash at ~ dist (0, 0, 0) speed (0, 0, 0) count ~"
        );
    }

    #[test]
    fn only_the_mob_flags_go() {
        assert_eq!(
            without_mob_flags("entity_data E1 [9=1f, 15=b2]").as_deref(),
            Some("entity_data E1 [9=1f]")
        );
        assert!(without_mob_flags("entity_data E1 [15=b2]").is_none());
        assert_eq!(
            without_mob_flags("remove [E1]").as_deref(),
            Some("remove [E1]")
        );
    }

    #[test]
    fn a_sound_shape_keeps_a_fixed_pitch() {
        assert_eq!(
            sound_shape("sound block.lever.click block at (1, 2, 3) volume 0.3 pitch 0.600")
                .as_deref(),
            Some("sound block.lever.click block volume 0.3 pitch 0.6")
        );
        assert_eq!(
            sound_shape("sound entity.warden.ambient hostile at (1, 2, 3) volume 4 pitch 1.100")
                .as_deref(),
            Some("sound entity.warden.ambient hostile volume 4")
        );
        assert!(sound_shape("remove [E1]").is_none());
    }

    #[test]
    fn data_lines_split_at_their_indices() {
        let line = "entity_data E1 [8=2 dirt[a=1, b=2], 16=true]";
        let (label, entries) = data_entries(line).unwrap_or_default();
        assert_eq!(label, "E1");
        assert_eq!(entries, [("8", "2 dirt[a=1, b=2]"), ("16", "true")]);
        assert_eq!(data_line(label, &entries), line);
        assert!(data_entries("remove [E1]").is_none());
    }

    #[test]
    fn a_pitch_no_draw_can_give_stays_in_the_row() {
        let line = "sound minecraft:entity.item.pickup 7 at (0, 0, 0) volume 0.2 pitch 1.7";
        assert!(!without_random_pitch(line).contains("pitch"));
        for pitch in ["0", "50"] {
            let line = format!("sound minecraft:entity.pig.ambient 7 volume 1 pitch {pitch}");
            assert!(without_random_pitch(&line).contains("pitch"), "{line}");
        }
    }
}
