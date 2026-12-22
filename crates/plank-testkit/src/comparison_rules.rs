//! What a comparison of two servers' packets may leave out, for the renderers to share: the
//! values that differ between two runs of the same server, and nothing else.
//!
//! * [`random_pitch`]: the sounds whose pitch the official server draws from a random source.
//! * [`spawn_rotation`]: the rotation of an `add_entity`.
//! * [`HeldData`]: what a client holds of each entity's synched data, to tell a resend that
//!   changes nothing from a change (a reset to the default included).

use std::collections::BTreeMap;

use plank_protocol::packets::play::AddEntity;
use plank_protocol::packets::play::unpack_degrees;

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
    "entity.boat.paddle_land",
    "entity.boat.paddle_water",
    "entity.camel.eat",
    "entity.camel_husk.eat",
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
    "entity.generic.burn",
    "entity.generic.drink",
    "entity.generic.eat",
    "entity.generic.extinguish_fire",
    "entity.goat.eat",
    "entity.goat.screaming_eat",
    "entity.hoglin.attack",
    "entity.hoglin.converted_to_zombified",
    "entity.horse.eat",
    "entity.horse.eat_baby",
    "entity.iron_golem.repair",
    "entity.item.pickup",
    "entity.lingering_potion.throw",
    "entity.llama.chest",
    "entity.llama.eat",
    "entity.llama.spit",
    "entity.magma_cube.jump",
    "entity.mule.chest",
    "entity.mule.eat",
    "entity.panda.eat",
    "entity.parrot.eat",
    "entity.phantom.swoop",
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
    "entity.sniffer.eat",
    "entity.sniffer.egg_plop",
    "entity.snow_golem.shoot",
    "entity.snowball.throw",
    "entity.splash_potion.throw",
    "entity.strider.eat",
    "entity.strider.happy",
    "entity.sulfur_cube.bounce",
    "entity.turtle.lay_egg",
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
    "entity.zombie_nautilus.eat",
    "entity.zombified_piglin.angry",
    "item.bundle.drop_contents",
    "item.bundle.insert",
    "item.bundle.remove_one",
    "item.firecharge.use",
    "item.flintandsteel.use",
    "item.honey_bottle.drink",
    "item.shield.block",
    "item.shield.break",
    "item.trident.hit_ground",
];

/// The turtle egg sounds and the player's burp (their own list: no `entity.` voice).
const RANDOM_PITCH_MORE: &[&str] = &[
    "block.turtle_egg.break",
    "block.turtle_egg.crack",
    "block.turtle_egg.hatch",
    "entity.player.burp",
];

/// The last part of a mob's voice sounds, which play at the mob's voice pitch (two draws of
/// its random), and of the swim, splash, jump and squish sounds, pitched at random too.
const VOICE_ENDINGS: &[&str] = &[
    "ambient",
    "ambient_baby",
    "ambient_land",
    "ambient_on_land",
    "ambient_water",
    "ambient_with_item",
    "ambient_without_item",
    "angry",
    "celebrate",
    "death",
    "death_baby",
    "death_land",
    "death_on_land",
    "death_small",
    "death_water",
    "hurt",
    "hurt_baby",
    "hurt_closed",
    "hurt_land",
    "hurt_on_land",
    "hurt_reduced",
    "hurt_small",
    "hurt_water",
    "idle",
    "idle_air",
    "idle_ground",
    "idle_water",
    "retreat",
    "scream",
    "screech",
    "shake",
    "splash",
    "squish",
    "squish_small",
    "swim",
    "trade",
    "yes",
    "no",
];

/// Whether `name` is a mob's voice (or swim, splash, squish) sound, by its ending. Armor
/// stands play theirs at a fixed pitch.
fn is_voice(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("entity.") else {
        return false;
    };
    let Some((entity, ending)) = rest.split_once('.') else {
        return false;
    };
    entity != "armor_stand"
        && (VOICE_ENDINGS.contains(&ending)
            // The player's hurt sounds by damage kind, the splash of a fast fall into water,
            // the imitations of a parrot.
            || (entity == "player" && ending.starts_with("hurt_"))
            || ending == "splash.high_speed"
            || (entity == "parrot" && ending.starts_with("imitate."))
            || matches!(rest, "skeleton_horse.gallop_water" | "skeleton_horse.step_water"))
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

/// Whether the official server draws the pitch of the sound `name` at random, so that two
/// runs of one server send different values.
pub fn random_pitch(name: &str, pitch: f32) -> bool {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    // A crossbow's first shot is at 1, the further shots of a Multishot at a drawn pitch.
    if name == "item.crossbow.shoot" {
        #[allow(clippy::float_cmp, reason = "the exact value of the first shot")]
        let first = pitch == 1.0;
        return !first;
    }
    RANDOM_PITCH_SOUNDS.contains(&name)
        || RANDOM_PITCH_MORE.contains(&name)
        || is_voice(name)
        || is_lid(name)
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
    if pitch.parse().is_ok_and(|pitch| random_pitch(name, pitch)) {
        head
    } else {
        line
    }
}

/// The entity types launched by `Projectile.shoot`: a shot's direction has a random spread,
/// so its rotation differs between runs while following its velocity.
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

    /// Whether the client saw `label` spawn and was sent nothing at `index` since, so it holds
    /// the default there.
    pub fn untouched(&self, label: &str, index: &str) -> bool {
        self.entities
            .get(label)
            .is_some_and(|values| !values.contains_key(index))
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
    let pitch = tail
        .split_once(" pitch ")
        .and_then(|(_, value)| value.parse().ok())
        .filter(|&value| !random_pitch(name, value))
        .map_or_else(String::new, |value| format!(" pitch {value}"));
    Some(format!("sound {head} volume {volume}{pitch}"))
}

/// The synched values Plank's tracker resends at their default and Paper does not send, by
/// index: the wither's false flag and its zero head targets, an adult's baby flag.
const DEFAULT_VALUES: &[(&str, &str)] = &[
    ("5", "false"),
    ("16", "false"),
    ("16", "0"),
    ("17", "0"),
    ("18", "0"),
];

/// `line` without the resends of a default ([`DEFAULT_VALUES`]) that change nothing: the
/// client saw the entity spawn and holds the default, or holds that value already. A value
/// going back to its default stays. Give it every line of one client in order, the
/// `add_entity` lines with their labels included (`None`: an `entity_data` line with nothing
/// left).
pub fn without_default_resends(held: &mut HeldData, line: &str) -> Option<String> {
    if let Some(rest) = line.strip_prefix("add_entity ") {
        held.spawned(rest.split(' ').next().unwrap_or(""));
    }
    let Some((label, entries)) = data_entries(line) else {
        return Some(line.to_owned());
    };
    let mut kept = Vec::new();
    for &(index, value) in &entries {
        let resend = DEFAULT_VALUES.contains(&(index, value))
            && (held.untouched(label, index) || held.holds(label, index, value));
        if !resend {
            kept.push((index, value));
        }
        held.set(label, index, value);
    }
    (!kept.is_empty()).then(|| data_line(label, &kept))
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
            assert!(random_pitch(name, 1.0), "{name}");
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
            assert!(!random_pitch(name, 1.0), "{name}");
        }
        assert!(!random_pitch("item.crossbow.shoot", 1.0));
        assert!(random_pitch("item.crossbow.shoot", 1.2));
        assert_eq!(
            without_random_pitch("sound block.lever.click block volume 0.3 pitch 0.600"),
            "sound block.lever.click block volume 0.3 pitch 0.600"
        );
        assert_eq!(
            without_random_pitch("sound_entity entity.cow.hurt E1 volume 1 pitch 0.913"),
            "sound_entity entity.cow.hurt E1 volume 1"
        );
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
        assert_eq!(
            spawn_rotation("arrow", &add(east, -64, 0, 0)),
            " rot -90 0 head 0"
        );
    }

    #[test]
    fn only_default_resends_that_change_nothing_go() {
        let mut held = HeldData::default();
        let mut pass = |line: &str| without_default_resends(&mut held, line);
        // Unknown entity: nothing is assumed about what the client holds.
        assert!(pass("entity_data E9 [16=0]").is_some());
        pass("add_entity E1 wither at (0, 0, 0) data 0");
        assert_eq!(
            pass("entity_data E1 [16=0, 19=5]").as_deref(),
            Some("entity_data E1 [19=5]")
        );
        assert!(pass("entity_data E1 [16=7]").is_some());
        // Back to the default: a change, kept once.
        assert!(pass("entity_data E1 [16=0]").is_some());
        assert!(pass("entity_data E1 [16=0]").is_none());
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
}
