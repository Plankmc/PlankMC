//! Registry references used by component values: reference holders ([`Ref`]), holders that may
//! be inline ([`Holder`]) and holder sets ([`HolderSet`]), typed by a registry marker.
//!
//! A reference is stored as the entry's network id in its registry (the order of
//! `data/<version>/registries.json` for built-in registries, and the order Plank sends for the
//! synchronized data-driven ones). Persistent codecs write the entry's identifier and refuse
//! unknown entries, like vanilla's registry codecs; stream codecs write the id.

use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;
use std::marker::PhantomData;
use std::sync::OnceLock;

use plank_data::Registry;
use plank_data::game_version::GameVersion;
use plank_types::Identifier;

use crate::codec::{Codec, Error, Result};
use crate::ops::Ops;
use crate::wire::{Reader, Wire, Writer};

/// A registry known at compile time.
pub trait RegistryKind: 'static {
    /// The registry identifier, e.g. `minecraft:sound_event`.
    const NAME: &'static str;
}

/// One direction of a session's id translation: a registry id in `from`'s space becomes the id
/// of the same entry in `to`'s space, matched by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdTranslation {
    from: GameVersion,
    to: GameVersion,
}

impl IdTranslation {
    /// A translation from `from` to `to`.
    pub const fn new(from: GameVersion, to: GameVersion) -> Self {
        Self { from, to }
    }

    /// The version ids are read in.
    pub const fn from(self) -> GameVersion {
        self.from
    }

    /// The version ids are written in.
    pub const fn to(self) -> GameVersion {
        self.to
    }

    /// The `to` id of `id` in `registry`.
    pub fn map(self, registry: &str, id: u32) -> Result<u32> {
        if self.from == self.to {
            return Ok(id);
        }
        let id = i32::try_from(id)
            .map_err(|_| Error::invalid(format!("{registry} id {id} is out of range")))?;
        plank_data::translation::map_id(registry, id, self.from, self.to)
            .and_then(|id| u32::try_from(id).ok())
            .ok_or_else(|| {
                Error::invalid(format!("{registry} id {id} has no {} translation", self.to))
            })
    }
}

/// Reads a registry id, translating it when the reader carries a translation.
fn read_registry_id<R: RegistryKind>(r: &mut Reader<'_>) -> Result<u32> {
    let id = u32::try_from(r.var_int()?)
        .map_err(|_| Error::invalid(format!("negative id of {}", R::NAME)))?;
    match r.translation() {
        Some(translation) => translation.map(R::NAME, id),
        None => Ok(id),
    }
}

/// Writes a registry id, translating it when the writer carries a translation.
fn write_registry_id<R: RegistryKind>(w: &mut Writer<'_>, id: u32) -> Result<()> {
    let id = match w.translation() {
        Some(translation) => translation.map(R::NAME, id)?,
        None => id,
    };
    w.var_int(id.cast_signed());
    Ok(())
}

/// The registry table of `name` (built-in or synchronized).
pub fn registry(name: &str) -> Option<&'static Registry> {
    plank_data::registry::static_registry(name)
        .or_else(|| plank_data::registry::synced_registry(name))
}

fn entries_by_name(
    registries: &[plank_data::Registry],
) -> HashMap<&'static str, HashMap<&'static str, u32>> {
    registries
        .iter()
        .map(|registry| {
            let entries = registry
                .entries
                .iter()
                .zip(0u32..)
                .map(|(name, id)| (*name, id))
                .collect();
            (registry.name, entries)
        })
        .collect()
}

/// `name -> network id` for every entry of every built-in registry, built on first use.
/// The built-in tables are compiled in, so this index needs no install.
fn static_index() -> &'static HashMap<&'static str, HashMap<&'static str, u32>> {
    static INDEX: OnceLock<HashMap<&'static str, HashMap<&'static str, u32>>> = OnceLock::new();
    INDEX.get_or_init(|| entries_by_name(plank_data::registry::STATIC_REGISTRIES))
}

/// `name -> network id` for every entry of every synchronized registry, built on first
/// use. The synchronized tables are read from the official server jar, so building this
/// index before the install panics.
fn synced_index() -> &'static HashMap<&'static str, HashMap<&'static str, u32>> {
    static INDEX: OnceLock<HashMap<&'static str, HashMap<&'static str, u32>>> = OnceLock::new();
    INDEX.get_or_init(|| {
        #[cfg(test)]
        plank_mojang::testing::install_registries().expect("official server jar");
        entries_by_name(&plank_data::registry::SYNCED_REGISTRIES)
    })
}

/// The network id of `entry` (a full identifier) in registry `registry`.
pub fn id_of(registry: &str, entry: &str) -> Option<u32> {
    if plank_data::registry::static_registry(registry).is_some() {
        return static_index().get(registry)?.get(entry).copied();
    }
    if plank_data::registry::synced_registry_names(plank_data::translation::canonical_version())
        .any(|name| name == registry)
    {
        return synced_index().get(registry)?.get(entry).copied();
    }
    None
}

/// The identifier of entry `id` of registry `name`.
pub fn entry_of(name: &str, id: u32) -> Option<&'static str> {
    registry(name)?.entry(id)
}

macro_rules! registries {
    ($($(#[$meta:meta])* $marker:ident = $name:literal;)*) => {$(
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub struct $marker;

        impl RegistryKind for $marker {
            const NAME: &'static str = $name;
        }
    )*};
}

registries! {
    /// `minecraft:item`.
    Items = "minecraft:item";
    /// `minecraft:block`.
    Blocks = "minecraft:block";
    /// `minecraft:entity_type`.
    EntityTypes = "minecraft:entity_type";
    /// `minecraft:block_entity_type`.
    BlockEntityTypes = "minecraft:block_entity_type";
    /// `minecraft:sound_event`.
    SoundEvents = "minecraft:sound_event";
    /// `minecraft:mob_effect`.
    MobEffects = "minecraft:mob_effect";
    /// `minecraft:attribute`.
    Attributes = "minecraft:attribute";
    /// `minecraft:potion`.
    Potions = "minecraft:potion";
    /// `minecraft:villager_type`.
    VillagerTypes = "minecraft:villager_type";
    /// `minecraft:map_decoration_type`.
    MapDecorationTypes = "minecraft:map_decoration_type";
    /// `minecraft:enchantment`.
    Enchantments = "minecraft:enchantment";
    /// `minecraft:damage_type`.
    DamageTypes = "minecraft:damage_type";
    /// `minecraft:trim_material`.
    TrimMaterials = "minecraft:trim_material";
    /// `minecraft:trim_pattern`.
    TrimPatterns = "minecraft:trim_pattern";
    /// `minecraft:jukebox_song`.
    JukeboxSongs = "minecraft:jukebox_song";
    /// `minecraft:instrument`.
    Instruments = "minecraft:instrument";
    /// `minecraft:banner_pattern`.
    BannerPatterns = "minecraft:banner_pattern";
    /// `minecraft:decorated_pot_pattern`.
    DecoratedPotPatterns = "minecraft:decorated_pot_pattern";
    /// `minecraft:painting_variant`.
    PaintingVariants = "minecraft:painting_variant";
    /// `minecraft:block_transformer`.
    BlockTransformers = "minecraft:block_transformer";
    /// `minecraft:dispense_behavior`.
    DispenseBehaviors = "minecraft:dispense_behavior";
    /// `minecraft:wolf_variant`.
    WolfVariants = "minecraft:wolf_variant";
    /// `minecraft:wolf_sound_variant`.
    WolfSoundVariants = "minecraft:wolf_sound_variant";
    /// `minecraft:pig_variant`.
    PigVariants = "minecraft:pig_variant";
    /// `minecraft:pig_sound_variant`.
    PigSoundVariants = "minecraft:pig_sound_variant";
    /// `minecraft:cow_variant`.
    CowVariants = "minecraft:cow_variant";
    /// `minecraft:cow_sound_variant`.
    CowSoundVariants = "minecraft:cow_sound_variant";
    /// `minecraft:chicken_variant`.
    ChickenVariants = "minecraft:chicken_variant";
    /// `minecraft:chicken_sound_variant`.
    ChickenSoundVariants = "minecraft:chicken_sound_variant";
    /// `minecraft:zombie_nautilus_variant`.
    ZombieNautilusVariants = "minecraft:zombie_nautilus_variant";
    /// `minecraft:frog_variant`.
    FrogVariants = "minecraft:frog_variant";
    /// `minecraft:cat_variant`.
    CatVariants = "minecraft:cat_variant";
    /// `minecraft:cat_sound_variant`.
    CatSoundVariants = "minecraft:cat_sound_variant";
}

// =============================================================================================
// Reference holders
// =============================================================================================

/// A reference to an entry of registry `R` (vanilla `RegistryFixedCodec` /
/// `holderByNameCodec` persistent form, `holderRegistry` stream form).
pub struct Ref<R> {
    id: u32,
    marker: PhantomData<R>,
}

impl<R> Clone for Ref<R> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<R> Copy for Ref<R> {}

impl<R> PartialEq for Ref<R> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl<R> Eq for Ref<R> {}

impl<R> Hash for Ref<R> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl<R> PartialOrd for Ref<R> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<R> Ord for Ref<R> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.id.cmp(&other.id)
    }
}

impl<R: RegistryKind> fmt::Debug for Ref<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl<R: RegistryKind> Ref<R> {
    /// The entry with network id `id`, if it exists.
    pub fn from_id(id: u32) -> Option<Self> {
        entry_of(R::NAME, id).map(|_| Self {
            id,
            marker: PhantomData,
        })
    }

    /// The entry named `name` (`namespace:path`, or a bare path for `minecraft:`).
    pub fn from_name(name: &str) -> Option<Self> {
        let id = Identifier::parse(name).ok()?;
        id_of(R::NAME, id.as_str()).map(|id| Self {
            id,
            marker: PhantomData,
        })
    }

    /// The entry named `name` when the running version knows it
    /// ([`plank_data::registry::id_in_version`]): a name only the other version has is
    /// unknown, and a name only the other version has that a canonical entry stands for
    /// resolves to that entry.
    pub fn from_name_in_version(name: &str) -> Option<Self> {
        // Like `synced_index`: in this crate's tests the synchronized tables (which
        // `id_in_version` may consult) are read from the official jar on first use.
        #[cfg(test)]
        plank_mojang::testing::install_registries().expect("official server jar");
        let id = Identifier::parse(name).ok()?;
        let id = plank_data::registry::id_in_version(R::NAME, id.as_str())?;
        Self::from_id(id)
    }

    /// The network id.
    pub const fn id(self) -> u32 {
        self.id
    }

    /// The entry's identifier.
    pub fn name(self) -> &'static str {
        entry_of(R::NAME, self.id).unwrap_or("minecraft:unknown")
    }

    fn parse(name: &str) -> Result<Self> {
        Self::from_name_in_version(name)
            .ok_or_else(|| Error::invalid(format!("unknown element {name} of {}", R::NAME)))
    }
}

impl<R: RegistryKind> Codec for Ref<R> {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        Ok(ops.create_string(self.name()))
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let name = ops
            .get_string(value)
            .ok_or_else(|| Error::invalid(format!("expected an element of {}", R::NAME)))?;
        Self::parse(name)
    }
}

impl<R: RegistryKind> Wire for Ref<R> {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        write_registry_id::<R>(w, self.id)
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let id = read_registry_id::<R>(r)?;
        Self::from_id(id).ok_or_else(|| Error::invalid(format!("unknown id {id} of {}", R::NAME)))
    }
}

// =============================================================================================
// Holders that may be inline
// =============================================================================================

/// A holder that may be inline, whose direct form can stand for an entry only the other
/// version has (see [`Holder`]'s stream codec).
///
/// The only such entry today is 26.3's `minecraft:intentionally_empty` sound event, which 26.4
/// dropped: a 26.3 session writes it as a registry id, while the canonical engine represents
/// it as the direct sound event [`SoundEventDirect`](crate::components::records::SoundEventDirect).
/// Every other direct form keeps the default (no legacy entry).
pub trait LegacyDirect: Sized {
    /// The direct value standing for `entry` of the holder's registry, if this direct form is
    /// how the other version represents it.
    fn from_legacy(_entry: &str) -> Option<Self> {
        None
    }

    /// The registry entry this direct value stands for, if any.
    fn legacy_entry(&self) -> Option<&'static str> {
        None
    }
}

impl LegacyDirect for NoDirect {}

/// A holder that is either a registry reference or an inline value (vanilla
/// `RegistryFileCodec` persistent form: an identifier string or the direct value; `holder`
/// stream form: `VarInt id + 1`, or `0` followed by the direct value).
#[derive(Debug, Clone, PartialEq)]
pub enum Holder<R: RegistryKind, D> {
    /// A registry entry.
    Reference(Ref<R>),
    /// An inline value.
    Direct(Box<D>),
}

impl<R: RegistryKind, D: Codec + LegacyDirect> Codec for Holder<R, D> {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        match self {
            Self::Reference(r) => r.encode(ops),
            // In a version that still has the legacy entry, the direct form is written as
            // that entry's name, the persistent form the client knows (and hashes).
            Self::Direct(d) => match d.legacy_entry() {
                Some(entry) if plank_data::registry::own_name_in_version(R::NAME, entry) => {
                    Ok(ops.create_string(entry))
                }
                _ => d.encode(ops),
            },
        }
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let Some(name) = ops.get_string(value) else {
            return D::decode(ops, value).map(|d| Self::Direct(Box::new(d)));
        };
        match Ref::<R>::parse(name) {
            Ok(r) => Ok(Self::Reference(r)),
            Err(error) => {
                if plank_data::registry::own_name_in_version(R::NAME, name)
                    && let Some(direct) = D::from_legacy(name)
                {
                    return Ok(Self::Direct(Box::new(direct)));
                }
                Err(error)
            }
        }
    }
}

impl<R: RegistryKind, D: Wire + LegacyDirect> Wire for Holder<R, D> {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        match self {
            Self::Reference(r) => {
                let id = match w.translation() {
                    Some(translation) => translation.map(R::NAME, r.id())?,
                    None => r.id(),
                };
                w.var_int(id.cast_signed() + 1);
            }
            Self::Direct(d) => {
                // A direct form standing for an entry only the target version has is written
                // as that entry's id, so the client gets the bytes it knows. To 26.4 the
                // silence stays direct: 26.4 has no entry for it.
                if let Some(translation) = w.translation()
                    && let Some(entry) = d.legacy_entry()
                    && let Some(id) =
                        plank_data::translation::entry_id(R::NAME, translation.to(), entry)
                    && let Ok(id) = u32::try_from(id)
                {
                    w.var_int(id.cast_signed() + 1);
                    return Ok(());
                }
                w.var_int(0);
                d.write(w)?;
            }
        }
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let id = r.var_int()?;
        if id == 0 {
            return Ok(Self::Direct(Box::new(D::read(r)?)));
        }
        let id = u32::try_from(id - 1)
            .map_err(|_| Error::invalid(format!("negative id of {}", R::NAME)))?;
        let id = match r.translation() {
            Some(translation) => match translation.map(R::NAME, id) {
                Ok(mapped) => mapped,
                Err(error) => {
                    // An entry only the source version has: a direct form may stand for it.
                    return legacy_direct::<R, D>(translation, id)
                        .map(|direct| Self::Direct(Box::new(direct)))
                        .ok_or(error);
                }
            },
            None => id,
        };
        Ref::from_id(id)
            .map(Self::Reference)
            .ok_or_else(|| Error::invalid(format!("unknown id {id} of {}", R::NAME)))
    }
}

/// The direct form of the source version's entry `id`, if it has one.
fn legacy_direct<R: RegistryKind, D: LegacyDirect>(
    translation: IdTranslation,
    id: u32,
) -> Option<D> {
    let id = i32::try_from(id).ok()?;
    let entry = plank_data::translation::entry_name(R::NAME, translation.from(), id)?;
    D::from_legacy(entry)
}

/// A registry whose stream codec allows inline values but whose persistent codec does not
/// (`painting/variant`, `jukebox_playable`): no direct form is modelled, so an inline value on
/// the wire is unsupported (it could not be saved either).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoDirect;

impl Codec for NoDirect {
    fn encode<O: Ops>(&self, _ops: &O) -> Result<O::Value> {
        Err(Error::invalid("inline registry values cannot be saved"))
    }

    fn decode<O: Ops>(_ops: &O, _value: &O::Value) -> Result<Self> {
        Err(Error::invalid("expected a registry element identifier"))
    }
}

impl Wire for NoDirect {
    fn write(&self, _w: &mut Writer<'_>) -> Result<()> {
        Err(Error::invalid("inline registry values cannot be sent"))
    }

    fn read(_r: &mut Reader<'_>) -> Result<Self> {
        Err(Error::unsupported(
            "inline registry values are not supported",
        ))
    }
}

// =============================================================================================
// Holder sets
// =============================================================================================

/// A set of entries of registry `R`: a tag or a direct list (vanilla `HolderSetCodec`:
/// `"#tag"`, a list of identifiers, or one identifier for a single entry; stream form
/// `VarInt 0` + tag identifier, or `VarInt n + 1` and `n` ids).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HolderSet<R: RegistryKind> {
    /// A tag, e.g. `#minecraft:planks` (stored without `#`).
    Tag(Identifier),
    /// Explicit entries, in order.
    Direct(Vec<Ref<R>>),
}

impl<R: RegistryKind> HolderSet<R> {
    /// Whether `id` is in a direct set. Tags are resolved by the caller (`plank-data` tags).
    pub fn contains_direct(&self, id: u32) -> bool {
        matches!(self, Self::Direct(entries) if entries.iter().any(|e| e.id() == id))
    }
}

impl<R: RegistryKind> Codec for HolderSet<R> {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        match self {
            Self::Tag(tag) => Ok(ops.create_string(&format!("#{tag}"))),
            // `compactListCodec`: a single element is written bare.
            Self::Direct(entries) if entries.len() == 1 => entries[0].encode(ops),
            Self::Direct(entries) => entries.encode(ops),
        }
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        if let Some(text) = ops.get_string(value) {
            if let Some(tag) = text.strip_prefix('#') {
                // Vanilla also refuses tags missing from the registry; a stored unknown tag is
                // kept (it matches nothing), one in a client's stack is refused.
                return Identifier::parse(tag)
                    .map_err(|e| Error::invalid(e.to_string()))
                    .and_then(existing_tag::<R>)
                    .map(Self::Tag);
            }
            return Ref::parse(text).map(|r| Self::Direct(vec![r]));
        }
        Vec::<Ref<R>>::decode(ops, value).map(Self::Direct)
    }
}

/// `tag`, unless it is part of a client's stack ([`crate::strict`]) and registry `R` has no such
/// tag in the running version.
fn existing_tag<R: RegistryKind>(tag: Identifier) -> Result<Identifier> {
    if crate::strict::checks().is_some()
        && plank_data::tags::registry_tag(R::NAME, tag.as_str()).is_none()
    {
        return Err(Error::invalid(format!("unknown tag #{tag} of {}", R::NAME)));
    }
    Ok(tag)
}

impl<R: RegistryKind> Wire for HolderSet<R> {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        match self {
            Self::Tag(tag) => {
                w.var_int(0);
                w.identifier(tag)
            }
            Self::Direct(entries) => {
                w.length(entries.len() + 1)?;
                for entry in entries {
                    entry.write(w)?;
                }
                Ok(())
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let n = r.length()?;
        if n == 0 {
            return r.identifier().and_then(existing_tag::<R>).map(Self::Tag);
        }
        crate::caps::elements(n - 1)?;
        let mut entries = Vec::with_capacity((n - 1).min(65_536));
        for _ in 1..n {
            entries.push(Ref::read(r)?);
        }
        Ok(Self::Direct(entries))
    }
}

/// A resource key of a registry Plank does not validate against (`ResourceKey.codec`: loot
/// tables, recipes, dimensions, context providers): an identifier on disk and on the wire.
pub type Key = Identifier;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::JsonOps;
    use serde_json::json;

    #[test]
    fn references_round_trip_by_name_and_id() {
        let sound = Ref::<SoundEvents>::from_name("entity.item.break");
        assert!(sound.is_some());
        let sound = sound.unwrap_or_else(|| unreachable!());
        assert_eq!(sound.name(), "minecraft:entity.item.break");
        assert_eq!(
            sound.encode(&JsonOps).ok(),
            Some(json!("minecraft:entity.item.break"))
        );
        let mut out = Vec::new();
        assert!(sound.write(&mut Writer::new(&mut out)).is_ok());
        assert_eq!(
            Ref::<SoundEvents>::read(&mut Reader::new(&out)).ok(),
            Some(sound)
        );
        assert!(Ref::<SoundEvents>::decode(&JsonOps, &json!("minecraft:nope")).is_err());
    }

    #[test]
    fn the_26_3_only_silence_name_is_a_direct_holder_in_26_3() {
        use crate::components::records::SoundEventDirect;
        use plank_data::GameVersion;
        use plank_data::translation::SILENT_SOUND;

        let name = json!(SILENT_SOUND);
        let direct = Holder::<SoundEvents, SoundEventDirect>::Direct(Box::new(SoundEventDirect {
            sound_id: Identifier::parse(SILENT_SOUND).unwrap(),
            range: None,
        }));

        // 26.3 still has the entry: its persistent form is the name, read and written.
        plank_data::game_data::with_version(GameVersion::V26_3, || {
            assert_eq!(
                Holder::<SoundEvents, SoundEventDirect>::decode(&JsonOps, &name).ok(),
                Some(direct.clone())
            );
            assert_eq!(direct.encode(&JsonOps).ok(), Some(name.clone()));
        });

        // 26.4 dropped it: the name is unknown, and the direct form is written inline.
        plank_data::game_data::with_version(GameVersion::V26_4, || {
            assert!(Holder::<SoundEvents, SoundEventDirect>::decode(&JsonOps, &name).is_err());
            assert_eq!(
                direct.encode(&JsonOps).ok(),
                Some(json!({"sound_id": SILENT_SOUND}))
            );
        });
    }

    #[test]
    fn a_registry_name_only_the_other_version_has_is_unknown() {
        use crate::components::records::SoundEventDirect;
        use plank_data::GameVersion;

        // 26.4 added this sound; 26.3's own registry does not have it.
        let added = "minecraft:entity.chicken_picky.step";
        let shared = "minecraft:entity.item.break";
        plank_data::game_data::with_version(GameVersion::V26_3, || {
            assert!(Ref::<SoundEvents>::from_name_in_version(added).is_none());
            assert!(Ref::<SoundEvents>::from_name_in_version(shared).is_some());
            assert!(
                Holder::<SoundEvents, SoundEventDirect>::decode(&JsonOps, &json!(added)).is_err()
            );
        });
        plank_data::game_data::with_version(GameVersion::V26_4, || {
            assert!(Ref::<SoundEvents>::from_name_in_version(added).is_some());
            assert!(
                Holder::<SoundEvents, SoundEventDirect>::decode(&JsonOps, &json!(added)).is_ok()
            );
        });
    }

    #[test]
    fn holder_sets_use_the_compact_forms() {
        let tag = HolderSet::<Items>::decode(&JsonOps, &json!("#minecraft:planks"));
        assert_eq!(
            tag.ok().and_then(|t| t.encode(&JsonOps).ok()),
            Some(json!("#minecraft:planks"))
        );
        let single = HolderSet::<Items>::decode(&JsonOps, &json!("minecraft:stone"));
        assert_eq!(
            single.ok().and_then(|t| t.encode(&JsonOps).ok()),
            Some(json!("minecraft:stone"))
        );
        let list = HolderSet::<Items>::decode(&JsonOps, &json!(["stone", "dirt"]));
        assert_eq!(
            list.ok().and_then(|t| t.encode(&JsonOps).ok()),
            Some(json!(["minecraft:stone", "minecraft:dirt"]))
        );
    }
}
