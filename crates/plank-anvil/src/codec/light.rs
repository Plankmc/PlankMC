//! Light in chunk NBT: Paper's Starlight form (R30-R33) and Plank's computed light (R36).
//!
//! Paper writes, per light section, `BlockLight`/`SkyLight` arrays plus
//! `starlight.blocklight_state`/`starlight.skylight_state` ints, and marks the chunk with
//! `isLightOn:0b` and `starlight.light_version:10`. It trusts that light on load only under its
//! own rule (R30), and then sends it to clients unchanged; light recomputed from the blocks
//! would differ wherever neighbouring chunks were lit at save time (a0 E7). So Plank reads
//! trusted light exactly as stored and writes it back unchanged while nothing touched it.
//! Light Plank computed is written as trusted only when its origin says so: the server sets
//! [`LightOrigin::Trusted`] on light its engine computed only under `[light] write-trusted`
//! (M8 D36), and otherwise leaves it `Computed`, which is written so that Paper relights.

use plank_nbt::{Compound, Tag};
use plank_world::{ChunkLight, LAYER_BYTES, LightLayer, LightNibble, LightOrigin};

use super::WRITE_COMPUTED_LIGHT_ARRAYS;

/// Block light array of a section (vanilla `DataLayer` bytes).
pub(super) const BLOCK_LIGHT: &str = "BlockLight";
/// Sky light array of a section.
pub(super) const SKY_LIGHT: &str = "SkyLight";
/// Starlight state of a section's block light.
pub(super) const BLOCK_STATE: &str = "starlight.blocklight_state";
/// Starlight state of a section's sky light.
pub(super) const SKY_STATE: &str = "starlight.skylight_state";
/// Vanilla's light flag; Paper only checks that the key exists.
pub(super) const IS_LIGHT_ON: &str = "isLightOn";
/// Paper's light format version.
pub(super) const LIGHT_VERSION: &str = "starlight.light_version";
/// The only light format version Paper 26.3 trusts (`SaveUtil.STARLIGHT_LIGHT_VERSION`).
pub(super) const STARLIGHT_LIGHT_VERSION: i32 = 10;

/// Paper's trust rule for stored light (R30, M:38583), for a chunk already known to be FULL:
/// the root has an `isLightOn` key of any type and value (Paper writes `0b` on purpose, so that
/// vanilla relights), and `starlight.light_version` reads as 10 (any numeric tag; absent or not
/// numeric reads as -1).
pub(super) fn is_trusted(root: &Compound) -> bool {
    root.contains_key(IS_LIGHT_ON)
        && root.int(LIGHT_VERSION).unwrap_or(-1) == STARLIGHT_LIGHT_VERSION
}

/// Collects the light of a trusted chunk section by section (R31, M:38611-38660).
///
/// Sections are fed in list order, so a later duplicate of a section overrides the light kinds
/// it has a state for, as in Paper. The first invalid entry makes the whole chunk untrusted:
/// [`LightReader::finish`] then returns why, and the codec returns the chunk unlit for the
/// server to relight (M8 D34), as Paper relights when it fails to parse light data.
pub(super) struct LightReader {
    has_skylight: bool,
    sky: Vec<LightNibble>,
    block: Vec<LightNibble>,
    problem: Option<String>,
}

impl LightReader {
    /// A reader for `light_sections` sections (the world's sections plus one below and one
    /// above), all [`LightNibble::Null`] until a section says otherwise.
    pub(super) fn new(light_sections: usize, has_skylight: bool) -> Self {
        Self {
            has_skylight,
            sky: vec![LightNibble::Null; light_sections],
            block: vec![LightNibble::Null; light_sections],
            problem: None,
        }
    }

    /// Reads the light keys of the section with light index `index` (section `y`). Sky keys
    /// are ignored in dimensions without sky light, as Paper does.
    pub(super) fn read_section(&mut self, index: usize, y: i32, section: &Compound) {
        if self.problem.is_some() || index >= self.block.len() {
            return;
        }
        match read_kind(section, BLOCK_STATE, BLOCK_LIGHT, y) {
            Ok(Some(nibble)) => self.block[index] = nibble,
            Ok(None) => {}
            Err(problem) => {
                self.problem = Some(problem);
                return;
            }
        }
        if !self.has_skylight {
            return;
        }
        match read_kind(section, SKY_STATE, SKY_LIGHT, y) {
            Ok(Some(nibble)) => self.sky[index] = nibble,
            Ok(None) => {}
            Err(problem) => self.problem = Some(problem),
        }
    }

    /// Checks a section whose `y` lies outside the light sections. Paper keeps such a section
    /// in its section list and indexes its nibble arrays with it as soon as it states a light
    /// kind (a state >= 0, sky only with sky light), which throws and makes the whole chunk's
    /// light untrusted (M:38625-38656); a section without states is harmless.
    pub(super) fn read_out_of_range(&mut self, y: i32, section: &Compound) {
        if self.problem.is_some() {
            return;
        }
        let states = |key: &str| {
            section
                .get(key)
                .is_some_and(|tag| tag.to_int().unwrap_or(0) >= 0)
        };
        if states(BLOCK_STATE) || (self.has_skylight && states(SKY_STATE)) {
            self.problem = Some(format!(
                "section {y} states light outside the light sections"
            ));
        }
    }

    /// The trusted light, or why the stored light cannot be trusted.
    pub(super) fn finish(self) -> Result<ChunkLight, String> {
        match self.problem {
            Some(problem) => Err(problem),
            None => Ok(ChunkLight::new(LightOrigin::Trusted, self.sky, self.block)),
        }
    }
}

/// One kind of light of one section (R31).
///
/// The state is -1 when the key is absent and 0 when it is present but not numeric (Paper's
/// `contains` + `getIntOr(key, 0)`); -1 leaves the section as it was. A present array must
/// have exactly 2048 bytes (vanilla's `DataLayer` refuses anything else). States: 0 Null,
/// 1 Uninit (any array ignored), 2 Init and 3 Hidden, both of which need the array. Any other
/// state is invalid (a Plank rule: Paper would keep a nibble array in an undefined state).
fn read_kind(
    section: &Compound,
    state_key: &str,
    array_key: &str,
    y: i32,
) -> Result<Option<LightNibble>, String> {
    let state = section
        .get(state_key)
        .map_or(-1, |tag| tag.to_int().unwrap_or(0));
    let array = section.byte_array(array_key);
    if let Some(array) = array
        && array.len() != LAYER_BYTES
    {
        return Err(format!(
            "section {y} has a {array_key} array of {} bytes",
            array.len()
        ));
    }
    let layer = || {
        array
            .and_then(|bytes| {
                let bytes: Vec<u8> = bytes.iter().map(|b| b.cast_unsigned()).collect();
                LightLayer::from_bytes(&bytes)
            })
            .ok_or_else(|| format!("section {y} has {state_key} {state} but no {array_key}"))
    };
    Ok(Some(match state {
        -1 => return Ok(None),
        0 => LightNibble::Null,
        1 => LightNibble::Uninit,
        2 => LightNibble::Init(layer()?),
        3 => LightNibble::Hidden(layer()?),
        other => return Err(format!("section {y} has {state_key} {other}")),
    }))
}

/// Writes the light keys of light section `index` into `out`, in Paper's key order
/// (`BlockLight`, `SkyLight`, then the two states).
///
/// * Trusted light (R33, `getSaveState`, M:21453-21470): Null writes nothing; Uninit and an
///   all-zero Init write state 1 without an array; Init writes state 2 and the array; an
///   all-zero Hidden writes nothing; Hidden writes state 3 and the array.
/// * Computed light (R36): only Init sections, as plain arrays, when
///   [`WRITE_COMPUTED_LIGHT_ARRAYS`] is on; never a state key.
///
/// Sky light is never written in a dimension without sky light.
pub(super) fn write_section(
    out: &mut Compound,
    light: &ChunkLight,
    index: usize,
    has_skylight: bool,
) {
    let nibble = |nibbles: &[LightNibble]| nibbles.get(index).cloned().unwrap_or_default();
    let block = nibble(light.block());
    let sky = if has_skylight {
        nibble(light.sky())
    } else {
        LightNibble::Null
    };
    match light.origin() {
        LightOrigin::Trusted => {
            let (block_array, block_state) = save_state(&block);
            let (sky_array, sky_state) = save_state(&sky);
            if let Some(array) = block_array {
                out.insert(BLOCK_LIGHT, array);
            }
            if let Some(array) = sky_array {
                out.insert(SKY_LIGHT, array);
            }
            if let Some(state) = block_state {
                out.insert(BLOCK_STATE, state);
            }
            if let Some(state) = sky_state {
                out.insert(SKY_STATE, state);
            }
        }
        LightOrigin::Computed => {
            if !WRITE_COMPUTED_LIGHT_ARRAYS {
                return;
            }
            if let LightNibble::Init(layer) = &block {
                out.insert(BLOCK_LIGHT, array_tag(layer));
            }
            if let LightNibble::Init(layer) = &sky {
                out.insert(SKY_LIGHT, array_tag(layer));
            }
        }
    }
}

/// The array and state Starlight saves for a nibble (`SWMRNibbleArray.getSaveState`).
fn save_state(nibble: &LightNibble) -> (Option<Tag>, Option<i32>) {
    match nibble {
        LightNibble::Null => (None, None),
        LightNibble::Uninit => (None, Some(1)),
        LightNibble::Init(layer) if layer.is_zero() => (None, Some(1)),
        LightNibble::Init(layer) => (Some(array_tag(layer)), Some(2)),
        LightNibble::Hidden(layer) if layer.is_zero() => (None, None),
        LightNibble::Hidden(layer) => (Some(array_tag(layer)), Some(3)),
    }
}

/// A light layer as an NBT byte array (the 2048 raw bytes).
fn array_tag(layer: &LightLayer) -> Tag {
    Tag::ByteArray(layer.bytes().iter().map(|b| b.cast_signed()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(level: u8, first: u8) -> LightLayer {
        let mut bytes = vec![level | (level << 4); LAYER_BYTES];
        bytes[0] = first;
        LightLayer::from_bytes(&bytes).unwrap()
    }

    fn array(bytes: &[u8]) -> Tag {
        Tag::ByteArray(bytes.iter().map(|b| b.cast_signed()).collect())
    }

    fn section(entries: &[(&str, Tag)]) -> Compound {
        let mut c = Compound::new();
        for (key, value) in entries {
            c.insert(*key, value.clone());
        }
        c
    }

    #[test]
    fn trust_needs_the_flag_key_and_version_10() {
        let base = Compound::new()
            .with(IS_LIGHT_ON, false)
            .with(LIGHT_VERSION, 10i32);
        assert!(is_trusted(&base));
        // Any type of `isLightOn`, any numeric type of the version.
        let odd = Compound::new()
            .with(IS_LIGHT_ON, "yes")
            .with(LIGHT_VERSION, 10i64);
        assert!(is_trusted(&odd));
        assert!(!is_trusted(&Compound::new().with(LIGHT_VERSION, 10i32)));
        assert!(!is_trusted(&Compound::new().with(IS_LIGHT_ON, true)));
        let old = Compound::new()
            .with(IS_LIGHT_ON, true)
            .with(LIGHT_VERSION, 9i32);
        assert!(!is_trusted(&old));
        let text = Compound::new()
            .with(IS_LIGHT_ON, true)
            .with(LIGHT_VERSION, "10");
        assert!(!is_trusted(&text));
    }

    #[test]
    fn states_map_to_nibbles() {
        let bright = [0xFFu8; LAYER_BYTES];
        let mut reader = LightReader::new(6, true);
        reader.read_section(
            0,
            -5,
            &section(&[(BLOCK_STATE, Tag::Int(1)), (SKY_STATE, Tag::Int(1))]),
        );
        reader.read_section(
            1,
            -4,
            &section(&[
                (SKY_STATE, Tag::Int(2)),
                (SKY_LIGHT, array(&bright)),
                (BLOCK_STATE, Tag::Int(0)),
            ]),
        );
        // State 1 ignores an array; state 3 keeps it hidden; no state leaves the section Null
        // even with an array.
        reader.read_section(
            2,
            -3,
            &section(&[
                (BLOCK_STATE, Tag::Int(1)),
                (BLOCK_LIGHT, array(&bright)),
                (SKY_STATE, Tag::Short(3)),
                (SKY_LIGHT, array(&bright)),
            ]),
        );
        reader.read_section(3, -2, &section(&[(SKY_LIGHT, array(&bright))]));
        // A present state that is not numeric reads as 0 (Null).
        reader.read_section(4, -1, &section(&[(BLOCK_STATE, Tag::String("2".into()))]));
        let light = reader.finish().unwrap();
        assert_eq!(light.origin(), LightOrigin::Trusted);
        assert_eq!(
            light.block(),
            &[
                LightNibble::Uninit,
                LightNibble::Null,
                LightNibble::Uninit,
                LightNibble::Null,
                LightNibble::Null,
                LightNibble::Null
            ]
        );
        assert_eq!(light.sky()[0], LightNibble::Uninit);
        assert_eq!(light.sky()[1], LightNibble::Init(LightLayer::filled(15)));
        assert_eq!(light.sky()[2], LightNibble::Hidden(LightLayer::filled(15)));
        assert_eq!(light.sky()[3], LightNibble::Null);
    }

    #[test]
    fn later_duplicates_override_only_the_kinds_they_state() {
        let bright = [0xFFu8; LAYER_BYTES];
        let mut reader = LightReader::new(3, true);
        reader.read_section(
            1,
            0,
            &section(&[
                (SKY_STATE, Tag::Int(2)),
                (SKY_LIGHT, array(&bright)),
                (BLOCK_STATE, Tag::Int(1)),
            ]),
        );
        reader.read_section(1, 0, &section(&[(BLOCK_STATE, Tag::Int(0))]));
        let light = reader.finish().unwrap();
        assert_eq!(light.block()[1], LightNibble::Null);
        assert_eq!(light.sky()[1], LightNibble::Init(LightLayer::filled(15)));
    }

    #[test]
    fn invalid_entries_make_the_light_untrusted() {
        let cases = [
            section(&[(BLOCK_STATE, Tag::Int(2))]),
            section(&[(BLOCK_STATE, Tag::Int(3))]),
            section(&[(BLOCK_STATE, Tag::Int(7))]),
            section(&[(BLOCK_STATE, Tag::Int(-2))]),
            section(&[(BLOCK_STATE, Tag::Int(2)), (BLOCK_LIGHT, array(&[0; 2047]))]),
            section(&[(BLOCK_STATE, Tag::Int(1)), (BLOCK_LIGHT, array(&[0; 4096]))]),
            section(&[(SKY_LIGHT, array(&[0; 10]))]),
            // A state 2 whose array has the wrong type has no array at all.
            section(&[
                (SKY_STATE, Tag::Int(2)),
                (SKY_LIGHT, Tag::IntArray(vec![0; 512])),
            ]),
        ];
        for (i, case) in cases.iter().enumerate() {
            let mut reader = LightReader::new(3, true);
            reader.read_section(1, 0, case);
            assert!(reader.finish().is_err(), "case {i}");
        }
        // Without sky light, sky keys are not even looked at.
        let mut reader = LightReader::new(3, false);
        reader.read_section(
            1,
            0,
            &section(&[(SKY_STATE, Tag::Int(7)), (SKY_LIGHT, array(&[0; 3]))]),
        );
        let light = reader.finish().unwrap();
        assert!(light.sky().iter().all(|n| *n == LightNibble::Null));
        // An index outside the light range is ignored.
        let mut reader = LightReader::new(3, true);
        reader.read_section(3, 2, &section(&[(BLOCK_STATE, Tag::Int(7))]));
        assert!(reader.finish().is_ok());
    }

    fn written(nibble: LightNibble, origin: LightOrigin, has_skylight: bool) -> Compound {
        let light = ChunkLight::new(origin, vec![nibble.clone()], vec![nibble]);
        let mut out = Compound::new();
        write_section(&mut out, &light, 0, has_skylight);
        out
    }

    #[test]
    fn trusted_light_is_saved_like_starlight() {
        let keys = |c: &Compound| c.iter().map(|(k, _)| k.to_owned()).collect::<Vec<_>>();
        let t = LightOrigin::Trusted;
        assert!(written(LightNibble::Null, t, true).is_empty());
        let uninit = written(LightNibble::Uninit, t, true);
        assert_eq!(keys(&uninit), [BLOCK_STATE, SKY_STATE]);
        assert_eq!(uninit.int(BLOCK_STATE), Some(1));
        let zero = written(LightNibble::Init(LightLayer::filled(0)), t, true);
        assert_eq!(zero, uninit, "an all-zero Init is saved as state 1");
        let init = written(LightNibble::Init(layer(0, 0x21)), t, true);
        assert_eq!(
            keys(&init),
            [BLOCK_LIGHT, SKY_LIGHT, BLOCK_STATE, SKY_STATE]
        );
        assert_eq!(init.int(SKY_STATE), Some(2));
        assert_eq!(init.byte_array(BLOCK_LIGHT).unwrap()[0], 0x21);
        assert!(written(LightNibble::Hidden(LightLayer::filled(0)), t, true).is_empty());
        let hidden = written(LightNibble::Hidden(layer(15, 0)), t, true);
        assert_eq!(hidden.int(BLOCK_STATE), Some(3));
        assert_eq!(hidden.byte_array(SKY_LIGHT).unwrap()[1], -1);
        // No sky keys without sky light.
        let dark = written(LightNibble::Init(layer(0, 1)), t, false);
        assert_eq!(keys(&dark), [BLOCK_LIGHT, BLOCK_STATE]);
    }

    #[test]
    fn computed_light_writes_init_arrays_only() {
        let c = LightOrigin::Computed;
        assert!(written(LightNibble::Uninit, c, true).is_empty());
        assert!(written(LightNibble::Null, c, true).is_empty());
        assert!(written(LightNibble::Hidden(layer(15, 0)), c, true).is_empty());
        let init = written(LightNibble::Init(LightLayer::filled(0)), c, true);
        let keys: Vec<&str> = init.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, [BLOCK_LIGHT, SKY_LIGHT]);
        assert_eq!(init.byte_array(SKY_LIGHT).unwrap().len(), LAYER_BYTES);
        let dark = written(LightNibble::Init(LightLayer::filled(15)), c, false);
        assert!(dark.contains_key(BLOCK_LIGHT) && !dark.contains_key(SKY_LIGHT));
    }
}
