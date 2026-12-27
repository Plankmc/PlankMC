//! Block entity update tags (R43): the NBT a chunk packet carries for each block entity.
//!
//! Paper builds the chunk packet from live block entities: each one was loaded from its saved
//! compound (`loadAdditional`), its type's `getUpdateTag` writes a subset of its fields
//! (`saveCustomOnly` for most types), and `sanitizeSentNbt` removes `PublicBukkitValues`. An
//! empty tag goes on the wire as an empty optional, a single `0x00`. Plank simulates no block
//! entity, so it derives the same tag straight from the saved compound and the block state:
//!
//! * a field the type always writes gets the value Paper's loaded block entity holds: the saved
//!   value read like vanilla's lenient `getXxxOr` getters (any numeric tag, converted with Java
//!   semantics), or the type's default when it is absent;
//! * a field written only when set is copied when present. Values Paper decodes through a codec
//!   (text, items, spawn data) are copied verbatim, because Paper wrote them in that codec's
//!   form (and Plank writes them back unchanged, D5). Where the codec would reject the value's
//!   tag type outright, the field counts as absent, as it does in Paper.
//!
//! `id`, `x`, `y`, `z`, `keepPacked` and `PublicBukkitValues` are never sent; `components` only
//! for banners. GP3 checks every rule that real data exercises against 31 wire captures from
//! Paper 26.3-251 (`tests/fixtures/26.3/block_entities/`).

use plank_data::blocks::property_of;
use plank_data::registry::static_registry;
use plank_items::ItemStack;
use plank_items::ops::NbtOps;
use plank_nbt::{Compound, Tag};

/// Keys of a saved block entity that `saveCustomOnly` never writes: the metadata vanilla adds
/// around the custom data, Paper's persistent data container (stripped before sending) and
/// the chunk codec's `keepPacked` flag.
const NOT_CUSTOM_DATA: [&str; 7] = [
    "id",
    "x",
    "y",
    "z",
    "components",
    "keepPacked",
    "PublicBukkitValues",
];

/// The update tag of a block entity of type `kind` (a `minecraft:block_entity_type` id) whose
/// saved compound is `saved` and whose block is in state `state`; `None` when the tag is empty
/// (or the type is unknown), which the chunk packet sends as `0x00`.
pub(crate) fn update_tag(kind: u32, state: u16, saved: &Compound) -> Option<Compound> {
    let name = static_registry("minecraft:block_entity_type")?.entry(kind)?;
    let mut tag = Compound::new();
    match name {
        "minecraft:sign" | "minecraft:hanging_sign" => sign(saved, &mut tag),
        "minecraft:mob_spawner" => spawner(saved, &mut tag),
        "minecraft:creaking_heart" => copy_uuid(saved, &mut tag, "creaking"),
        "minecraft:beacon" => beacon(saved, &mut tag),
        "minecraft:skull" => skull(saved, &mut tag),
        "minecraft:banner" => banner(saved, &mut tag),
        // Structure blocks (`getUpdateTag` is `saveCustomOnly`): every field, with the
        // load defaults for what the saved compound lacks, so the client screen reads a
        // complete block entity when the structure screen opens.
        "minecraft:structure_block" => {
            plank_game::blocks::structure_block::Fields::decode_live(saved).encode(&mut tag);
        }
        // Jigsaws (`getUpdateTag` is `saveCustomOnly`): every field, with the load
        // defaults for what the saved compound lacks (the joint from the block state's
        // orientation), so the client screen reads a complete block entity when the
        // jigsaw screen opens.
        "minecraft:jigsaw" => {
            plank_game::blocks::jigsaw_block::Fields::decode(saved, state).encode(&mut tag);
        }
        "minecraft:test_block" | "minecraft:test_instance_block" => {
            custom_data(saved, &mut tag);
        }
        "minecraft:end_gateway" => end_gateway(saved, &mut tag),
        "minecraft:conduit" => copy_uuid(saved, &mut tag, "Target"),
        "minecraft:campfire" => {
            tag.insert("Items", items(saved));
        }
        "minecraft:shelf" => {
            tag.insert("Items", viewed_items(saved));
            tag.insert(
                "align_items_to_bottom",
                saved.boolean("align_items_to_bottom").unwrap_or(false),
            );
        }
        "minecraft:brushable_block" => brushable(saved, &mut tag),
        "minecraft:decorated_pot" => decorated_pot(saved, &mut tag),
        "minecraft:trial_spawner" => trial_spawner(state, saved, &mut tag),
        "minecraft:vault" => {
            // Every `VaultSharedData` field is optional with a default, so an absent (or
            // default) `shared_data` encodes as `{}` (V `VaultSharedData.java:16-24`).
            let shared = saved.compound("shared_data").cloned().unwrap_or_default();
            tag.insert("shared_data", shared);
        }
        // Containers, furnaces, hoppers and the other types keep vanilla's empty default.
        _ => {}
    }
    (!tag.is_empty()).then_some(tag)
}

/// Signs and hanging signs (V `SignBlockEntity.java:91-109`): both texts and `is_waxed`
/// always, `allow_op_features` only when true.
fn sign(saved: &Compound, tag: &mut Compound) {
    if saved.boolean("allow_op_features") == Some(true) {
        tag.insert("allow_op_features", true);
    }
    for key in ["front_text", "back_text"] {
        tag.insert(key, sign_text(saved, key));
    }
    tag.insert("is_waxed", saved.boolean("is_waxed").unwrap_or(false));
}

/// The dye colours `DyeColor.CODEC` accepts (their serialized names).
const DYE_COLORS: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

/// A saved sign text after Paper's round trip through `SignText.CODEC` (V `SignText.java:29-37`),
/// or `SignText.EMPTY` when it is absent or the codec rejects it:
///
/// * `messages` is required: a list of exactly four text components;
/// * `filtered_messages` is lenient: kept only when it is four components that differ from
///   `messages` (`filteredMessagesForSerialization`), dropped otherwise;
/// * `color` and `has_glowing_text` are non-lenient optional fields that are always written
///   (`optionalAlwaysPresentFieldOf`): absent means `black` / `false`, a value the codec cannot
///   read fails the whole text, and the boolean is written back as a byte (`Codec.BOOL` reads
///   any number as `value != 0`).
fn sign_text(saved: &Compound, key: &str) -> Compound {
    saved
        .compound(key)
        .and_then(decode_sign_text)
        .unwrap_or_else(|| {
            Compound::new()
                .with("messages", Tag::List(vec![Tag::from(""); 4]))
                .with("color", "black")
                .with("has_glowing_text", false)
        })
}

/// Decodes and re-encodes one sign text; `None` when `SignText.CODEC` rejects it.
fn decode_sign_text(text: &Compound) -> Option<Compound> {
    let messages = text
        .list("messages")
        .filter(|lines| four_components(lines))?;
    let color = match text.get("color") {
        None => "black",
        Some(Tag::String(name)) => DYE_COLORS.into_iter().find(|c| c == name)?,
        Some(_) => return None,
    };
    let glowing = match text.get("has_glowing_text") {
        None => false,
        Some(value) => value.to_double()? != 0.0,
    };
    let mut out = Compound::new().with("messages", Tag::List(messages.to_vec()));
    if let Some(filtered) = text.list("filtered_messages")
        && four_components(filtered)
        && filtered != messages
    {
        out.insert("filtered_messages", Tag::List(filtered.to_vec()));
    }
    Some(out.with("color", color).with("has_glowing_text", glowing))
}

/// Whether `lines` is what `ComponentSerialization.CODEC.listOf(4, 4)` reads: four strings,
/// compounds or lists.
fn four_components(lines: &[Tag]) -> bool {
    lines.len() == 4
        && lines
            .iter()
            .all(|line| matches!(line, Tag::String(_) | Tag::Compound(_) | Tag::List(_)))
}

/// Mob spawners: `BaseSpawner.load` then `save` with Paper's int overrides for delays above
/// `Short.MAX_VALUE` (PS `BaseSpawner.java.patch` @@ -211, -225), minus `SpawnPotentials`
/// (V `SpawnerBlockEntity.java:67-71`).
fn spawner(saved: &Compound, tag: &mut Compound) {
    const SHORT_MAX: i32 = i16::MAX as i32;
    // Java's `(short)` cast keeps the low 16 bits.
    #[allow(clippy::cast_possible_truncation)]
    let short = |value: i32| value as i16;

    let delay = saved
        .int("Paper.Delay")
        .unwrap_or_else(|| i32::from(saved.short("Delay").unwrap_or(20)));
    let min_delay = saved
        .int("Paper.MinSpawnDelay")
        .or_else(|| saved.int("MinSpawnDelay"))
        .unwrap_or(200);
    let max_delay = saved
        .int("Paper.MaxSpawnDelay")
        .or_else(|| saved.int("MaxSpawnDelay"))
        .unwrap_or(800);

    if delay > SHORT_MAX {
        tag.insert("Paper.Delay", delay);
    }
    tag.insert("Delay", short(delay.min(SHORT_MAX)));
    if min_delay > SHORT_MAX || max_delay > SHORT_MAX {
        tag.insert("Paper.MinSpawnDelay", min_delay);
        tag.insert("Paper.MaxSpawnDelay", max_delay);
    }
    tag.insert("MinSpawnDelay", short(min_delay.min(SHORT_MAX)));
    tag.insert("MaxSpawnDelay", short(max_delay.min(SHORT_MAX)));
    for (key, default) in [
        ("SpawnCount", 4),
        ("MaxNearbyEntities", 6),
        ("RequiredPlayerRange", 16),
        ("SpawnRange", 4),
    ] {
        tag.insert(key, short(saved.int(key).unwrap_or(default)));
    }
    copy_compound(saved, tag, "SpawnData");
}

/// The effects a beacon accepts (V `BeaconBlockEntity.java:55-61`); any other saved effect is
/// dropped on load.
const BEACON_EFFECTS: [&str; 6] = [
    "minecraft:speed",
    "minecraft:haste",
    "minecraft:resistance",
    "minecraft:jump_boost",
    "minecraft:strength",
    "minecraft:regeneration",
];

/// Beacons (V `BeaconBlockEntity.java:321-337`, PS `BeaconBlockEntity.java.patch`): effects if
/// valid, `Levels` always (Paper loads it, so the saved value is sent until the next beacon
/// tick recomputes it), the name and lock if set, and Paper's `Paper.Range` (`-1.0` when
/// unset), which `sanitizeSentNbt` does not remove.
fn beacon(saved: &Compound, tag: &mut Compound) {
    for key in ["primary_effect", "secondary_effect"] {
        if let Some(effect) = saved.string(key).and_then(beacon_effect) {
            tag.insert(key, effect);
        }
    }
    tag.insert("Levels", saved.int("Levels").unwrap_or(0));
    copy_text(saved, tag, "CustomName");
    copy_compound(saved, tag, "lock");
    tag.insert("Paper.Range", saved.double("Paper.Range").unwrap_or(-1.0));
}

/// A saved beacon effect as Paper writes it back: an identifier (the namespace defaults to
/// `minecraft`) naming one of [`BEACON_EFFECTS`].
fn beacon_effect(saved: &str) -> Option<&'static str> {
    let path = saved.strip_prefix("minecraft:").unwrap_or(saved);
    BEACON_EFFECTS
        .into_iter()
        .find(|effect| effect.strip_prefix("minecraft:") == Some(path))
}

/// Skulls (V `SkullBlockEntity.java:36-48`): the profile, note block sound and name if set.
fn skull(saved: &Compound, tag: &mut Compound) {
    // `ResolvableProfile.CODEC` accepts a bare name or a full profile compound.
    if let Some(profile @ (Tag::String(_) | Tag::Compound(_))) = saved.get("profile") {
        tag.insert("profile", profile.clone());
    }
    if let Some(sound) = saved.string("note_block_sound") {
        tag.insert("note_block_sound", sound);
    }
    copy_text(saved, tag, "custom_name");
}

/// Banners: `saveWithoutMetadata`, so `components` is always written (`{}` when empty), and
/// Paper always writes `patterns` for the network, even empty (PS
/// `BannerBlockEntity.java.patch` @@ -48). Paper keeps at most 20 pattern layers when it loads
/// a banner (its `setPatterns` limit).
fn banner(saved: &Compound, tag: &mut Compound) {
    const MAX_LAYERS: usize = 20;
    let patterns = saved.list("patterns").map_or_else(Vec::new, |layers| {
        layers.iter().take(MAX_LAYERS).cloned().collect()
    });
    tag.insert("patterns", Tag::List(patterns));
    copy_text(saved, tag, "CustomName");
    let components = saved.compound("components").cloned().unwrap_or_default();
    tag.insert("components", components);
}

/// Structure blocks, jigsaws and test blocks send `saveCustomOnly`: every field they save.
fn custom_data(saved: &Compound, tag: &mut Compound) {
    for (key, value) in saved.iter() {
        if !NOT_CUSTOM_DATA.contains(&key) {
            tag.insert(key, value.clone());
        }
    }
}

/// End gateways (V `TheEndGatewayBlockEntity.java:47-62`): `Age` always, the exit portal if it
/// is a valid position inside the spawnable bounds, `ExactTeleport` only when true.
fn end_gateway(saved: &Compound, tag: &mut Compound) {
    tag.insert("Age", saved.long("Age").unwrap_or(0));
    if let Some(&[x, y, z]) = saved.int_array("exit_portal") {
        // `Level.isInSpawnableBounds` (V `Level.java:179-195`).
        let horizontal = |v: i32| (-30_000_000..30_000_000).contains(&v);
        if horizontal(x) && horizontal(z) && (-20_000_000..20_000_000).contains(&y) {
            tag.insert("exit_portal", vec![x, y, z]);
        }
    }
    if saved.boolean("ExactTeleport") == Some(true) {
        tag.insert("ExactTeleport", true);
    }
}

/// Brushable blocks (V `BrushableBlockEntity.java:190-216`): the hit direction if set and the
/// item if not empty. A block with a loot table loads no item, so it sends none.
fn brushable(saved: &Compound, tag: &mut Compound) {
    if let Some(direction) = saved.byte("hit_direction") {
        // `Direction.LEGACY_ID_CODEC`: `from3DDataValue(|b % 6|)`, written back as a byte.
        #[allow(clippy::cast_possible_truncation)] // the value is in 0..=5
        let id = (i32::from(direction) % 6).abs() as i8;
        tag.insert("hit_direction", id);
    }
    if saved.string("LootTable").is_none() {
        copy_compound(saved, tag, "item");
    }
}

/// Decorated pots: Paper sends only `sherds`, and only when not empty (PS
/// `DecoratedPotBlockEntity.java.patch` @@ -70).
///
/// `PotDecorations.CODEC` (V `PotDecorations.java:22-34`) reads four optional sides, each an
/// item: a bare item id or an `{id, ..}` compound, written back as a compound. Unknown keys are
/// ignored; a side of any other type fails the whole decoration, which then loads empty.
fn decorated_pot(saved: &Compound, tag: &mut Compound) {
    let Some(stored) = saved.compound("sherds") else {
        return;
    };
    let mut sherds = Compound::new();
    for side in ["back", "left", "right", "front"] {
        match stored.get(side) {
            None => {}
            Some(Tag::String(id)) => {
                sherds.insert(side, Compound::new().with("id", id.as_str()));
            }
            Some(Tag::Compound(item)) if item.string("id").is_some() => {
                sherds.insert(side, item.clone());
            }
            Some(_) => return,
        }
    }
    if !sherds.is_empty() {
        tag.insert("sherds", sherds);
    }
}

/// Trial spawners (V `TrialSpawnerStateData.java:256-264`): `next_mob_spawns_at` only while the
/// block's `trial_spawner_state` is `active`, then the next spawn data if set.
fn trial_spawner(state: u16, saved: &Compound, tag: &mut Compound) {
    if property_of(state, "trial_spawner_state") == Some("active") {
        // `Codec.LONG.lenientOptionalFieldOf("next_mob_spawns_at", 0L)`.
        tag.insert(
            "next_mob_spawns_at",
            saved.long("next_mob_spawns_at").unwrap_or(0),
        );
    }
    copy_compound(saved, tag, "spawn_data");
}

/// A container's `Items` as written by `ContainerHelper.saveAllItems(.., alsoWhenEmpty =
/// true)`: always present, an empty list when there are none.
fn items(saved: &Compound) -> Tag {
    Tag::List(saved.list("Items").map_or_default(<[Tag]>::to_vec))
}

/// [`items`] as others see the stacks ([`plank_items::viewed`]): the shelf's update tag, the
/// one block's whose stacks are reduced.
fn viewed_items(saved: &Compound) -> Tag {
    let mut items = items(saved);
    if let Tag::List(entries) = &mut items {
        for entry in entries {
            if let Tag::Compound(entry) = entry
                && let Some(patch) = viewed_patch_of(entry)
            {
                entry.insert("components", patch);
            }
        }
    }
    items
}

/// The `components` others get of a stored stack, when they differ from the stored ones.
fn viewed_patch_of(entry: &Compound) -> Option<Tag> {
    entry.compound("components")?;
    let mut stored = entry.clone();
    stored.remove("Slot");
    let stack = ItemStack::from_nbt(&stored).ok()?;
    plank_items::viewed::viewed_patch(stack.patch())?
        .encode(&NbtOps)
        .ok()
}

/// Copies `key` when it is a compound (the form every codec involved here reads).
fn copy_compound(saved: &Compound, tag: &mut Compound, key: &str) {
    if let Some(value) = saved.compound(key) {
        tag.insert(key, value.clone());
    }
}

/// Copies a text component (`ComponentSerialization.CODEC`: a string, a compound or a list).
fn copy_text(saved: &Compound, tag: &mut Compound, key: &str) {
    if let Some(text @ (Tag::String(_) | Tag::Compound(_) | Tag::List(_))) = saved.get(key) {
        tag.insert(key, text.clone());
    }
}

/// Copies a UUID (`UUIDUtil.CODEC`: an int array of exactly four ints).
fn copy_uuid(saved: &Compound, tag: &mut Compound, key: &str) {
    if let Some(uuid @ &[_, _, _, _]) = saved.int_array(key) {
        tag.insert(key, uuid.to_vec());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_data::blocks::{block, default_state};

    fn kind(name: &str) -> u32 {
        static_registry("minecraft:block_entity_type")
            .and_then(|r| r.id_of(name))
            .unwrap_or_else(|| panic!("unknown block entity type {name}"))
    }

    fn state(name: &str) -> u16 {
        default_state(name).unwrap_or_else(|| panic!("unknown block {name}"))
    }

    /// The tag for `custom` saved data plus the metadata every saved block entity carries
    /// (none of which may reach the tag, except a banner's `components`).
    fn tag_of(kind_name: &str, block_name: &str, custom: Compound) -> Option<Compound> {
        let metadata = Compound::new()
            .with("id", kind_name)
            .with("x", 1)
            .with("y", -60)
            .with("z", 2)
            .with("keepPacked", false)
            .with("components", Compound::new())
            .with(
                "PublicBukkitValues",
                Compound::new().with("plank:probe", true),
            );
        let mut saved = custom;
        for (key, value) in metadata.iter() {
            if !saved.contains_key(key) {
                saved.insert(key, value.clone());
            }
        }
        update_tag(kind(kind_name), state(block_name), &saved)
    }

    #[test]
    fn types_without_an_update_tag_send_nothing() {
        for (kind_name, block_name) in [
            ("minecraft:chest", "minecraft:chest"),
            ("minecraft:furnace", "minecraft:furnace"),
            ("minecraft:hopper", "minecraft:hopper"),
            (
                "minecraft:copper_golem_statue",
                "minecraft:copper_golem_statue",
            ),
            ("minecraft:potent_sulfur", "minecraft:potent_sulfur"),
        ] {
            let items = Compound::new().with(
                "Items",
                Tag::List(vec![Tag::Compound(
                    Compound::new()
                        .with("Slot", 0i8)
                        .with("id", "minecraft:stone"),
                )]),
            );
            assert_eq!(tag_of(kind_name, block_name, items), None, "{kind_name}");
        }
        // Types with only optional fields send nothing when none is set.
        for (kind_name, block_name) in [
            ("minecraft:creaking_heart", "minecraft:creaking_heart"),
            ("minecraft:skull", "minecraft:skeleton_skull"),
            ("minecraft:conduit", "minecraft:conduit"),
            ("minecraft:brushable_block", "minecraft:suspicious_sand"),
            ("minecraft:decorated_pot", "minecraft:decorated_pot"),
            ("minecraft:trial_spawner", "minecraft:trial_spawner"),
        ] {
            assert_eq!(
                tag_of(kind_name, block_name, Compound::new()),
                None,
                "{kind_name}"
            );
        }
        // An id outside the registry has no type and no tag.
        assert_eq!(update_tag(10_000, 0, &Compound::new()), None);
    }

    #[test]
    fn signs_get_empty_texts_by_default() {
        let empty_text = Compound::new()
            .with("messages", Tag::List(vec![Tag::from(""); 4]))
            .with("color", "black")
            .with("has_glowing_text", false);
        let tag = tag_of("minecraft:sign", "minecraft:oak_sign", Compound::new()).unwrap();
        assert_eq!(
            tag,
            Compound::new()
                .with("front_text", empty_text.clone())
                .with("back_text", empty_text.clone())
                .with("is_waxed", false)
        );
        // `allow_op_features` only when true; a text that is not four lines loads as empty.
        let custom = Compound::new()
            .with("allow_op_features", 1i32)
            .with("is_waxed", 1i16)
            .with(
                "front_text",
                Compound::new().with("messages", Tag::List(vec![Tag::from("x")])),
            );
        let tag = tag_of(
            "minecraft:hanging_sign",
            "minecraft:oak_hanging_sign",
            custom,
        )
        .unwrap();
        assert_eq!(tag.get("allow_op_features"), Some(&Tag::Byte(1)));
        assert_eq!(tag.get("is_waxed"), Some(&Tag::Byte(1)));
        assert_eq!(tag.compound("front_text"), Some(&empty_text));
        let tag = tag_of(
            "minecraft:sign",
            "minecraft:oak_sign",
            Compound::new().with("allow_op_features", false),
        )
        .unwrap();
        assert!(!tag.contains_key("allow_op_features"));
    }

    #[test]
    fn sign_texts_are_normalised_like_the_codec() {
        let lines =
            |first: &str| Tag::List(vec![Tag::from(first), "".into(), "".into(), "".into()]);
        let sign_with = |text: Compound| {
            let custom = Compound::new().with("front_text", text);
            tag_of("minecraft:sign", "minecraft:oak_sign", custom)
                .and_then(|tag| tag.compound("front_text").cloned())
                .unwrap()
        };
        // Missing `color` and `has_glowing_text` are written with their defaults.
        assert_eq!(
            sign_with(Compound::new().with("messages", lines("a"))),
            Compound::new()
                .with("messages", lines("a"))
                .with("color", "black")
                .with("has_glowing_text", false)
        );
        // A numeric boolean of another type comes back as a byte; filtered lines equal to the
        // raw ones are not written, different ones are; unknown keys are dropped.
        assert_eq!(
            sign_with(
                Compound::new()
                    .with("messages", lines("a"))
                    .with("filtered_messages", lines("a"))
                    .with("color", "red")
                    .with("has_glowing_text", 256)
                    .with("extra", 1)
            ),
            Compound::new()
                .with("messages", lines("a"))
                .with("color", "red")
                .with("has_glowing_text", true)
        );
        assert_eq!(
            sign_with(
                Compound::new()
                    .with("messages", lines("a"))
                    .with("filtered_messages", lines("*"))
            )
            .get("filtered_messages"),
            Some(&lines("*"))
        );
        // Invalid filtered lines are ignored (lenient field).
        assert!(
            !sign_with(
                Compound::new()
                    .with("messages", lines("a"))
                    .with("filtered_messages", Tag::List(vec![Tag::from("x")]))
            )
            .contains_key("filtered_messages")
        );
        // A colour or boolean the codec cannot read fails the whole text: `SignText.EMPTY`.
        let empty = sign_with(Compound::new());
        for bad in [
            Compound::new()
                .with("messages", lines("a"))
                .with("color", "chartreuse"),
            Compound::new()
                .with("messages", lines("a"))
                .with("color", 3),
            Compound::new()
                .with("messages", lines("a"))
                .with("has_glowing_text", "yes"),
            Compound::new().with("messages", Tag::List(vec![Tag::Int(1); 4])),
        ] {
            assert_eq!(sign_with(bad), empty);
        }
    }

    #[test]
    fn spawner_defaults_and_paper_int_delays() {
        let tag = tag_of(
            "minecraft:mob_spawner",
            "minecraft:spawner",
            Compound::new(),
        )
        .unwrap();
        assert_eq!(
            tag,
            Compound::new()
                .with("Delay", 20i16)
                .with("MinSpawnDelay", 200i16)
                .with("MaxSpawnDelay", 800i16)
                .with("SpawnCount", 4i16)
                .with("MaxNearbyEntities", 6i16)
                .with("RequiredPlayerRange", 16i16)
                .with("SpawnRange", 4i16)
        );
        // Values stored with another numeric type are normalised to shorts; delays above the
        // short range go through Paper's int keys; `SpawnPotentials` is never sent.
        let custom = Compound::new()
            .with("Delay", 7i16)
            .with("Paper.Delay", 40_000)
            .with("MinSpawnDelay", 100_000)
            .with("MaxSpawnDelay", 5i8)
            .with("SpawnCount", 2.9f64)
            .with("SpawnData", Compound::new().with("entity", Compound::new()))
            .with("SpawnPotentials", Tag::List(vec![]));
        let tag = tag_of("minecraft:mob_spawner", "minecraft:spawner", custom).unwrap();
        assert_eq!(tag.get("Paper.Delay"), Some(&Tag::Int(40_000)));
        assert_eq!(tag.get("Delay"), Some(&Tag::Short(i16::MAX)));
        assert_eq!(tag.get("Paper.MinSpawnDelay"), Some(&Tag::Int(100_000)));
        assert_eq!(tag.get("Paper.MaxSpawnDelay"), Some(&Tag::Int(5)));
        assert_eq!(tag.get("MinSpawnDelay"), Some(&Tag::Short(i16::MAX)));
        assert_eq!(tag.get("MaxSpawnDelay"), Some(&Tag::Short(5)));
        assert_eq!(tag.get("SpawnCount"), Some(&Tag::Short(2))); // floored like `getIntOr`
        assert!(tag.contains_key("SpawnData"));
        assert!(!tag.contains_key("SpawnPotentials"));
    }

    #[test]
    fn beacon_effects_levels_and_range() {
        let tag = tag_of("minecraft:beacon", "minecraft:beacon", Compound::new()).unwrap();
        assert_eq!(
            tag,
            Compound::new()
                .with("Levels", 0)
                .with("Paper.Range", -1.0f64)
        );
        let custom = Compound::new()
            .with("primary_effect", "haste")
            .with("secondary_effect", "minecraft:poison")
            .with("Levels", 3i8)
            .with("Paper.Range", 12.5f32)
            .with("lock", Compound::new().with("items", "minecraft:stick"));
        let tag = tag_of("minecraft:beacon", "minecraft:beacon", custom).unwrap();
        assert_eq!(tag.string("primary_effect"), Some("minecraft:haste"));
        assert!(!tag.contains_key("secondary_effect")); // not a beacon effect
        assert_eq!(tag.get("Levels"), Some(&Tag::Int(3)));
        assert_eq!(tag.get("Paper.Range"), Some(&Tag::Double(12.5)));
        assert!(tag.contains_key("lock"));
    }

    #[test]
    fn banner_always_sends_patterns_and_components() {
        let tag = tag_of(
            "minecraft:banner",
            "minecraft:white_banner",
            Compound::new(),
        )
        .unwrap();
        assert_eq!(
            tag,
            Compound::new()
                .with("patterns", Tag::List(vec![]))
                .with("components", Compound::new())
        );
        let layer = Tag::Compound(
            Compound::new()
                .with("pattern", "minecraft:stripe_top")
                .with("color", "blue"),
        );
        let custom = Compound::new().with("patterns", Tag::List(vec![layer; 25]));
        let tag = tag_of("minecraft:banner", "minecraft:white_banner", custom).unwrap();
        assert_eq!(tag.list("patterns").map(<[Tag]>::len), Some(20));
    }

    #[test]
    fn custom_data_types_send_everything_but_metadata() {
        let custom = Compound::new()
            .with("name", "minecraft:test")
            .with("mode", "SAVE")
            .with("posY", 1);
        for (kind_name, block_name) in [
            ("minecraft:test_block", "minecraft:test_block"),
            (
                "minecraft:test_instance_block",
                "minecraft:test_instance_block",
            ),
        ] {
            let tag = tag_of(kind_name, block_name, custom.clone());
            assert_eq!(tag.as_ref(), Some(&custom), "{kind_name}");
        }
    }

    #[test]
    fn structure_block_tag_is_the_full_field_set() {
        // `getUpdateTag` is `saveCustomOnly` over the loaded entity: every field is sent,
        // with the load defaults for the keys the saved compound lacks.
        let custom = Compound::new()
            .with("name", "minecraft:test")
            .with("mode", "SAVE")
            .with("posY", 1);
        let tag = tag_of(
            "minecraft:structure_block",
            "minecraft:structure_block",
            custom.clone(),
        )
        .unwrap();
        let mut want = Compound::new();
        plank_game::blocks::structure_block::Fields::decode(&custom).encode(&mut want);
        assert_eq!(tag, want);
        assert_eq!(tag.string("author"), Some(""));
        assert_eq!(tag.int("posX"), Some(0));
        assert_eq!(tag.get("showboundingbox"), Some(&Tag::Byte(1)));
        assert_eq!(tag.float("integrity"), Some(1.0));
    }

    #[test]
    fn jigsaw_tag_is_the_full_field_set() {
        // `getUpdateTag` is `saveCustomOnly` over the loaded entity: every field is
        // sent, with the load defaults for the keys the saved compound lacks (the
        // joint follows the block state's orientation: the default state faces north,
        // so it is aligned).
        let custom = Compound::new()
            .with("name", "minecraft:bottom")
            .with("pool", "minecraft:village/plains/houses")
            .with("placement_priority", 3);
        let tag = tag_of("minecraft:jigsaw", "minecraft:jigsaw", custom.clone()).unwrap();
        let state = plank_data::blocks::default_state("minecraft:jigsaw").unwrap();
        let mut want = Compound::new();
        plank_game::blocks::jigsaw_block::Fields::decode(&custom, state).encode(&mut want);
        assert_eq!(tag, want);
        assert_eq!(tag.string("target"), Some("minecraft:empty"));
        assert_eq!(tag.string("final_state"), Some("minecraft:air"));
        assert_eq!(tag.string("joint"), Some("aligned"));
        assert_eq!(tag.int("selection_priority"), Some(0));
    }

    #[test]
    fn end_gateway_age_portal_and_exact_teleport() {
        let tag = tag_of(
            "minecraft:end_gateway",
            "minecraft:end_gateway",
            Compound::new(),
        );
        assert_eq!(tag, Some(Compound::new().with("Age", 0i64)));
        let custom = Compound::new()
            .with("Age", 25)
            .with("exit_portal", vec![100, 70, -100])
            .with("ExactTeleport", true);
        let tag = tag_of("minecraft:end_gateway", "minecraft:end_gateway", custom).unwrap();
        assert_eq!(tag.get("Age"), Some(&Tag::Long(25)));
        assert_eq!(tag.int_array("exit_portal"), Some(&[100, 70, -100][..]));
        assert_eq!(tag.get("ExactTeleport"), Some(&Tag::Byte(1)));
        // A portal outside the spawnable bounds is dropped on load.
        let custom = Compound::new().with("exit_portal", vec![30_000_000, 70, 0]);
        let tag = tag_of("minecraft:end_gateway", "minecraft:end_gateway", custom).unwrap();
        assert!(!tag.contains_key("exit_portal"));
    }

    #[test]
    fn campfire_and_shelf_always_send_items() {
        let empty = Tag::List(vec![]);
        let tag = tag_of("minecraft:campfire", "minecraft:campfire", Compound::new()).unwrap();
        assert_eq!(tag, Compound::new().with("Items", empty.clone()));
        // Cooking state and Paper's flags stay on disk.
        let custom = Compound::new()
            .with("CookingTimes", vec![0, 0, 0, 0])
            .with("Paper.StopCooking", Tag::ByteArray(vec![0; 4]));
        let tag = tag_of("minecraft:campfire", "minecraft:campfire", custom).unwrap();
        assert_eq!(tag, Compound::new().with("Items", empty.clone()));
        let tag = tag_of("minecraft:shelf", "minecraft:oak_shelf", Compound::new()).unwrap();
        assert_eq!(
            tag,
            Compound::new()
                .with("Items", empty)
                .with("align_items_to_bottom", false)
        );
    }

    #[test]
    fn uuids_names_and_items_are_copied_when_valid() {
        let uuid = vec![1, 2, 3, 4];
        let tag = tag_of(
            "minecraft:creaking_heart",
            "minecraft:creaking_heart",
            Compound::new().with("creaking", uuid.clone()),
        );
        assert_eq!(tag, Some(Compound::new().with("creaking", uuid.clone())));
        let tag = tag_of(
            "minecraft:conduit",
            "minecraft:conduit",
            Compound::new().with("Target", vec![1, 2, 3]),
        );
        assert_eq!(tag, None); // three ints are not a UUID

        let custom = Compound::new()
            .with("profile", "Notch")
            .with("note_block_sound", "minecraft:block.note_block.harp")
            .with("custom_name", "Head");
        let tag = tag_of("minecraft:skull", "minecraft:player_head", custom.clone());
        assert_eq!(tag, Some(custom));

        let item = Compound::new()
            .with("id", "minecraft:emerald")
            .with("count", 1);
        let custom = Compound::new()
            .with("item", item.clone())
            .with("hit_direction", -9i8);
        let tag = tag_of(
            "minecraft:brushable_block",
            "minecraft:suspicious_sand",
            custom,
        )
        .unwrap();
        assert_eq!(tag.get("hit_direction"), Some(&Tag::Byte(3)));
        assert_eq!(tag.compound("item"), Some(&item));
        // With a loot table the block loads no item.
        let custom = Compound::new()
            .with("item", item)
            .with("LootTable", "minecraft:archaeology/desert_pyramid");
        let tag = tag_of(
            "minecraft:brushable_block",
            "minecraft:suspicious_sand",
            custom,
        );
        assert_eq!(tag, None);
    }

    #[test]
    fn decorated_pot_sends_only_sherds() {
        let custom = Compound::new()
            .with(
                "sherds",
                Compound::new()
                    .with("back", "minecraft:brick")
                    .with(
                        "front",
                        Compound::new().with("id", "minecraft:arms_up_pottery_sherd"),
                    )
                    .with("unknown", 1),
            )
            .with("item", Compound::new().with("id", "minecraft:diamond"));
        let tag = tag_of("minecraft:decorated_pot", "minecraft:decorated_pot", custom).unwrap();
        assert_eq!(
            tag,
            Compound::new().with(
                "sherds",
                Compound::new()
                    .with("back", Compound::new().with("id", "minecraft:brick"))
                    .with(
                        "front",
                        Compound::new().with("id", "minecraft:arms_up_pottery_sherd")
                    )
            )
        );
        // An empty decoration, or one with a side the codec rejects, sends nothing.
        for sherds in [
            Compound::new(),
            Compound::new()
                .with("back", "minecraft:brick")
                .with("left", 3),
        ] {
            let custom = Compound::new().with("sherds", sherds);
            assert_eq!(
                tag_of("minecraft:decorated_pot", "minecraft:decorated_pot", custom),
                None
            );
        }
    }

    #[test]
    fn trial_spawner_sends_next_spawn_only_while_active() {
        let trial_spawner = block("minecraft:trial_spawner").unwrap();
        let spawn_data =
            Compound::new().with("entity", Compound::new().with("id", "minecraft:zombie"));
        let saved = Compound::new()
            .with("id", "minecraft:trial_spawner")
            .with("next_mob_spawns_at", 1234i64)
            .with("spawn_data", spawn_data.clone())
            .with("registered_players", Tag::List(vec![]));
        let kind = kind("minecraft:trial_spawner");

        let active = trial_spawner
            .state_with(&[("trial_spawner_state", "active")])
            .unwrap();
        assert_eq!(
            update_tag(kind, active, &saved),
            Some(
                Compound::new()
                    .with("next_mob_spawns_at", 1234i64)
                    .with("spawn_data", spawn_data.clone())
            )
        );
        for other in [
            "inactive",
            "waiting_for_players",
            "cooldown",
            "ejecting_reward",
        ] {
            let state = trial_spawner
                .state_with(&[("trial_spawner_state", other)])
                .unwrap();
            assert_eq!(
                update_tag(kind, state, &saved),
                Some(Compound::new().with("spawn_data", spawn_data.clone())),
                "{other}"
            );
        }
        // Active without a stored time sends the default 0; without spawn data, inactive
        // sends nothing at all.
        let bare = Compound::new().with("id", "minecraft:trial_spawner");
        assert_eq!(
            update_tag(kind, active, &bare),
            Some(Compound::new().with("next_mob_spawns_at", 0i64))
        );
        assert_eq!(update_tag(kind, trial_spawner.default_state, &bare), None);
    }

    #[test]
    fn vault_without_shared_data_sends_an_empty_compound() {
        let tag = tag_of("minecraft:vault", "minecraft:vault", Compound::new());
        assert_eq!(
            tag,
            Some(Compound::new().with("shared_data", Compound::new()))
        );
        let shared = Compound::new().with("connected_particles_range", 6.0f64);
        let custom = Compound::new()
            .with("shared_data", shared.clone())
            .with(
                "server_data",
                Compound::new().with("total_ejections_needed", 2),
            )
            .with("config", Compound::new());
        let tag = tag_of("minecraft:vault", "minecraft:vault", custom);
        assert_eq!(tag, Some(Compound::new().with("shared_data", shared)));
    }

    /// GP3: Paper's wire update tags for the 31 block entities of the probe (chunks (0,0) and
    /// (1,0)), plus the `block_entity_data` packet of the pot placed after the last join,
    /// derived from the compounds Paper saved for them.
    #[test]
    fn gp3_update_tags_match_paper_captures() {
        // None of the probe's types depends on the block state, so any block of the type does.
        fn block_of(kind_name: &str) -> &str {
            match kind_name {
                "minecraft:sign" => "minecraft:oak_sign",
                "minecraft:hanging_sign" => "minecraft:oak_hanging_sign",
                "minecraft:banner" => "minecraft:white_banner",
                "minecraft:mob_spawner" => "minecraft:spawner",
                other => other,
            }
        }

        let saved_file =
            include_bytes!("../../../../tests/fixtures/26.3/block_entities/probe_be.saved.nbt");
        let captures: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/26.3/block_entities/probe_be.update_tags.json"
        ))
        .unwrap();

        // Saved compounds by absolute position.
        let (_, saved_root, _) = plank_nbt::from_file_prefix(saved_file).unwrap();
        let mut saved = Vec::new();
        for chunk in saved_root.list("chunks").unwrap() {
            for entity in chunk.as_compound().unwrap().list("block_entities").unwrap() {
                let entity = entity.as_compound().unwrap();
                let pos = (
                    entity.int("x").unwrap(),
                    entity.int("y").unwrap(),
                    entity.int("z").unwrap(),
                );
                saved.push((pos, entity.clone()));
            }
        }
        assert_eq!(saved.len(), 32);
        let saved_at = |x: i64, y: i64, z: i64| {
            let pos = (
                i32::try_from(x).unwrap(),
                i32::try_from(y).unwrap(),
                i32::try_from(z).unwrap(),
            );
            let Some((_, compound)) = saved.iter().find(|(p, _)| *p == pos) else {
                panic!("no saved block entity at {pos:?}");
            };
            compound
        };
        let check = |capture: &serde_json::Value, empty_as_compound: bool| {
            let x = capture["x"].as_i64().unwrap();
            let y = capture["y"].as_i64().unwrap();
            let z = capture["z"].as_i64().unwrap();
            let kind_name = capture["type"].as_str().unwrap();
            let saved = saved_at(x, y, z);
            assert_eq!(saved.string("id"), Some(kind_name));
            let kind = kind(kind_name);
            assert_eq!(u64::from(kind), capture["type_id"].as_u64().unwrap());

            let ours = update_tag(kind, state(block_of(kind_name)), saved);
            let expected = hex(capture["raw_hex"].as_str().unwrap());
            let (paper, used) = plank_nbt::from_network_bytes(&expected).unwrap();
            assert_eq!(used, expected.len());
            let paper = match paper {
                Some(Tag::Compound(c)) if c.is_empty() && empty_as_compound => None,
                Some(Tag::Compound(c)) => Some(c),
                None => None,
                Some(other) => panic!("unexpected root {other:?}"),
            };
            // Compounds compare as maps (Paper's order is hash order), lists in order.
            assert_eq!(ours, paper, "{kind_name} at ({x}, {y}, {z})");
            if let Some(tag) = &ours {
                assert!(!tag.contains_key("PublicBukkitValues"));
            }
            kind_name.to_owned()
        };

        let mut checked = Vec::new();
        for chunk in captures["chunks"].as_array().unwrap() {
            for capture in chunk["block_entities"].as_array().unwrap() {
                checked.push(check(capture, false));
            }
        }
        assert_eq!(checked.len(), 31);
        // The chest (a container) sends no tag at all.
        assert_eq!(
            checked.iter().filter(|k| *k == "minecraft:chest").count(),
            2
        );
        // `block_entity_data` always carries a compound (`0a 00` when empty).
        for capture in captures["be_data"].as_array().unwrap() {
            check(capture, true);
        }
    }

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }
}
