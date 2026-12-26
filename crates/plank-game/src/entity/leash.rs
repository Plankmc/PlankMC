//! Leash data (M11d SK-V): the saved attachment of a leashed entity, as data.
//!
//! In 26.3 an entity that can be leashed saves one `leash` key through
//! `Leashable.LeashData.CODEC`, an exclusive choice between a compound field `UUID`
//! (four ints, an entity holder) and a block position (three ints, a fence knot). Both
//! int streams are written as int arrays, so the canonical saved forms are
//! `{UUID: [I; a, b, c, d]}` and `[I; x, y, z]`; numeric lists decode too because the
//! stream codec accepts any numeric collection.
//!
//! [`LeashData`] keeps the typed [`Holder`] and the stored tag. Writing returns the
//! stored tag exactly when the holder did not change, so unknown forms, extension keys,
//! tag order and unusual tag types survive (the M11a opaque round trip). A changed
//! holder is written canonically; a stored compound's other keys are kept in order.
//!
//! No behaviour lives here: holder resolution, the elastic leash, the goals and the
//! attach packet are LD's (see the M11d SK-V leash research note for the source-backed
//! details and the recommended integration contract).

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

/// The distance beyond which the leash breaks (`Leashable.LEASH_TOO_FAR_DIST`).
pub const LEASH_TOO_FAR_DIST: f64 = 12.0;
/// The slack distance of the elastic leash (`Leashable.LEASH_ELASTIC_DIST`).
pub const LEASH_ELASTIC_DIST: f64 = 6.0;
/// The farthest a holder may be for a leash to attach (`Leashable.MAXIMUM_ALLOWED_LEASHED_DIST`).
pub const MAXIMUM_ALLOWED_LEASHED_DIST: f64 = 16.0;
/// Per-axis elasticity of the spring's force (`Leashable.AXIS_SPECIFIC_ELASTICITY`).
pub const AXIS_SPECIFIC_ELASTICITY: Vec3 = Vec3::new(0.8, 0.2, 0.8);
/// Where the leash attaches to the leashed entity, in box fractions.
pub const ENTITY_ATTACHMENT_POINT: Vec3 = Vec3::new(0.0, 0.5, 0.5);
/// Where the leash attaches to the holder, in box fractions.
pub const LEASHER_ATTACHMENT_POINT: Vec3 = Vec3::new(0.0, 0.5, 0.0);
/// The four attachment points shared by a quad-leashable pair.
pub const SHARED_QUAD_ATTACHMENT_POINTS: [Vec3; 4] = [
    Vec3::new(-0.5, 0.5, 0.5),
    Vec3::new(-0.5, 0.5, -0.5),
    Vec3::new(0.5, 0.5, -0.5),
    Vec3::new(0.5, 0.5, 0.5),
];
/// How much the angular momentum is scaled per torque (`Leashable.TORSIONAL_ELASTICITY`).
pub const TORSIONAL_ELASTICITY: f64 = 10.0;
/// The share of the holder's relative velocity added to the pull (`Leashable.STIFFNESS`).
pub const STIFFNESS: f64 = 0.11;

/// Who holds a leash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Holder {
    /// An entity holder, by UUID (the `{UUID: [I; 4]}` saved form).
    Entity(u128),
    /// A fence knot at a block position (the `[I; 3]` saved form).
    Knot(BlockPos),
}

impl Holder {
    /// The holder UUID, for an entity holder.
    pub const fn entity(self) -> Option<u128> {
        match self {
            Self::Entity(uuid) => Some(uuid),
            Self::Knot(_) => None,
        }
    }

    /// The knot block, for a knot holder.
    pub const fn knot(self) -> Option<BlockPos> {
        match self {
            Self::Entity(_) => None,
            Self::Knot(pos) => Some(pos),
        }
    }
}

/// The leash attachment of an entity: the typed holder and the stored tag.
///
/// `Some(LeashData)` only means the `leash` key exists: a tag this codec does not
/// understand is kept with no holder and is not an active leash, so callers ask
/// [`holder`](Self::holder) (or [`is_valid`](Self::is_valid)) before treating it as one.
///
/// The fields are private so that the holder and the tag cannot disagree silently; the
/// accessors are [`holder`](Self::holder) and [`raw`](Self::raw), and
/// [`set_holder`](Self::set_holder) marks an intentional change.
///
/// Equality includes the stored tag: two values with the same holder but different
/// stored forms compare unequal. Compare [`holder`](Self::holder) to compare holders.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LeashData {
    /// The decoded holder, `None` when the stored tag is not a valid form.
    holder: Option<Holder>,
    /// The stored tag, kept verbatim for a faithful write back.
    raw: Option<Tag>,
    /// The elastic leash's angular momentum (26.3 `LeashData.angularMomentum`): runtime state,
    /// never saved, so a load starts at 0 like a fresh attachment.
    angular_momentum: f64,
    /// Whether the saved holder was resolved at least once since it was read (vanilla's
    /// `delayedLeashInfo` being replaced by a live holder): runtime only, never saved, so a
    /// load starts unresolved and restores its holder.
    resolved: bool,
    /// The holder left its level for good while this entity was loaded (a player that quit,
    /// died or respawned, a mob that unloaded or changed dimension): the next leash tick cuts
    /// the leash, even when an entity of the same UUID is back (vanilla keeps the removed
    /// object as the holder). Runtime only, never saved: a saved entity relinks by UUID.
    holder_gone: bool,
    /// The holding player is a spectator: the next leash tick cuts the leash, unless the
    /// player left spectator before it (vanilla asks the holder's state at that tick only).
    /// Runtime only.
    holder_spectator: bool,
}

impl LeashData {
    /// Leash data for `holder` with nothing stored yet (a leash attached at runtime).
    pub fn new(holder: Holder) -> Self {
        Self {
            holder: Some(holder),
            raw: None,
            angular_momentum: 0.0,
            resolved: true,
            holder_gone: false,
            holder_spectator: false,
        }
    }

    /// Whether the next leash tick has to cut the leash: the live holder is gone for good or
    /// is a spectator.
    pub const fn is_holder_lost(&self) -> bool {
        self.holder_gone || self.holder_spectator
    }

    /// Records that the live holder is gone for good; the next leash tick cuts the leash.
    pub fn mark_holder_gone(&mut self) {
        self.holder_gone = true;
    }

    /// Records that the holding player became a spectator, or stopped being one.
    pub fn set_holder_spectator(&mut self, spectator: bool) {
        self.holder_spectator = spectator;
    }

    /// Whether the holder was resolved since the data was read (`delayedLeashInfo` is gone).
    pub const fn is_resolved(&self) -> bool {
        self.resolved
    }

    /// Marks the holder as resolved (a live attachment).
    pub fn mark_resolved(&mut self) {
        self.resolved = true;
    }

    /// The elastic leash's angular momentum (runtime only, not saved).
    pub const fn angular_momentum(&self) -> f64 {
        self.angular_momentum
    }

    /// Adds `delta` to the angular momentum (`leashData.angularMomentum += delta`).
    pub fn add_angular_momentum(&mut self, delta: f64) {
        self.angular_momentum += delta;
    }

    /// Multiplies the angular momentum by `friction` (`leashData.angularMomentum *= friction`).
    pub fn dampen_angular_momentum(&mut self, friction: f64) {
        self.angular_momentum *= friction;
    }

    /// Reads a `leash` tag value. Never fails: a tag this codec does not understand is
    /// kept with no holder, so it is written back unchanged.
    pub fn from_tag(tag: &Tag) -> Self {
        Self {
            holder: decode(tag),
            raw: Some(tag.clone()),
            angular_momentum: 0.0,
            resolved: false,
            holder_gone: false,
            holder_spectator: false,
        }
    }

    /// Reads the `leash` key of a stored entity compound; `None` when it has none.
    /// `Some` for every present tag, malformed forms included: then [`holder`](Self::holder)
    /// is `None` and the tag is only preserved, not an active leash.
    pub fn from_nbt(stored: &Compound) -> Option<Self> {
        stored.get("leash").map(Self::from_tag)
    }

    /// The decoded holder, `None` for an unknown or malformed stored form.
    pub const fn holder(&self) -> Option<Holder> {
        self.holder
    }

    /// The entity holder's UUID.
    pub const fn entity_holder(&self) -> Option<u128> {
        match self.holder {
            Some(holder) => holder.entity(),
            None => None,
        }
    }

    /// The knot holder's block position.
    pub const fn knot_holder(&self) -> Option<BlockPos> {
        match self.holder {
            Some(holder) => holder.knot(),
            None => None,
        }
    }

    /// Whether the stored form decoded to a holder.
    pub const fn is_valid(&self) -> bool {
        self.holder.is_some()
    }

    /// The stored tag as read, for diagnostics.
    pub const fn raw(&self) -> Option<&Tag> {
        self.raw.as_ref()
    }

    /// Sets the holder. The next write normalizes a valid stored form to it.
    ///
    /// `None` clears only a holder that decoded: a malformed stored tag has no holder,
    /// so it stays preserved (remove the whole `leash` field explicitly to purge it).
    pub fn set_holder(&mut self, holder: Option<Holder>) {
        self.holder = holder;
        self.resolved = holder.is_some();
        self.holder_gone = false;
        self.holder_spectator = false;
    }

    /// The tag to store: the stored tag when the holder did not change, the canonical
    /// form of a changed one, `None` when a decoded holder was cleared.
    ///
    /// Changing a stored `UUID` compound to a knot holder writes the bare position array
    /// and necessarily drops the compound's extension keys, which that shape cannot
    /// carry.
    pub fn to_tag(&self) -> Option<Tag> {
        match &self.raw {
            None => self.holder.map(canonical),
            Some(raw) if decode(raw) == self.holder => Some(raw.clone()),
            Some(raw) => self.holder.map(|holder| with_holder(raw, holder)),
        }
    }

    /// Writes the `leash` key of `out` (in place when it exists, appended otherwise) and
    /// removes it when the data writes nothing.
    pub fn write_nbt(&self, out: &mut Compound) {
        match self.to_tag() {
            Some(tag) => {
                out.insert("leash", tag);
            }
            None => {
                out.remove("leash");
            }
        }
    }
}

/// The holder a stored tag decodes to (`LeashData.CODEC`): the `UUID` compound field
/// first (a four-int stream), then a block position (a three-int stream).
fn decode(tag: &Tag) -> Option<Holder> {
    match tag {
        Tag::Compound(compound) => compound
            .get("UUID")
            .and_then(int_stream)
            .and_then(|values| four_ints(&values))
            .map(Holder::Entity),
        _ => int_stream(tag)
            .and_then(|values| three_ints(&values))
            .map(Holder::Knot),
    }
}

/// An int stream as `DynamicOps` reads it: an int, byte or long array, or a list of
/// numbers.
pub(crate) fn int_stream(tag: &Tag) -> Option<Vec<i32>> {
    match tag {
        Tag::List(items) => items.iter().map(int_value).collect(),
        Tag::ByteArray(values) => Some(values.iter().map(|&v| i32::from(v)).collect()),
        Tag::IntArray(values) => Some(values.clone()),
        #[allow(clippy::cast_possible_truncation, reason = "Java's (int) long")]
        Tag::LongArray(values) => Some(values.iter().map(|&v| v as i32).collect()),
        _ => None,
    }
}

/// `Number.intValue` of a tag: integral types narrow like Java, floats truncate toward
/// zero (unlike `CompoundTag.getInt`, which floors).
fn int_value(tag: &Tag) -> Option<i32> {
    #[allow(clippy::cast_possible_truncation, reason = "Java's Number.intValue")]
    match tag {
        Tag::Float(v) => Some(*v as i32),
        Tag::Double(v) => Some(*v as i32),
        other => other.to_int(),
    }
}

/// Four ints as a UUID, most significant first (`UUIDUtil.uuidFromIntArray`).
fn four_ints(values: &[i32]) -> Option<u128> {
    match values {
        [a, b, c, d] => Some([*a, *b, *c, *d].into_iter().fold(0_u128, |acc, part| {
            (acc << 32) | u128::from(part.cast_unsigned())
        })),
        _ => None,
    }
}

/// Three ints as a block position.
fn three_ints(values: &[i32]) -> Option<BlockPos> {
    match values {
        [x, y, z] => Some(BlockPos::new(*x, *y, *z)),
        _ => None,
    }
}

/// The form vanilla writes for a holder: a `UUID` compound for an entity, three ints for
/// a knot.
fn canonical(holder: Holder) -> Tag {
    match holder {
        Holder::Entity(uuid) => {
            Tag::Compound(Compound::new().with("UUID", crate::entity::item::uuid_tag(uuid)))
        }
        Holder::Knot(pos) => Tag::IntArray(vec![pos.x, pos.y, pos.z]),
    }
}

/// `holder` in `raw`'s shape: a stored compound keeps its extension keys in order and its
/// `UUID` in place (appended when absent); any other shape becomes canonical. Changing a
/// compound to a knot therefore necessarily drops the compound-only extras: a knot is a
/// bare int array.
fn with_holder(raw: &Tag, holder: Holder) -> Tag {
    match (raw, holder) {
        (Tag::Compound(compound), Holder::Entity(uuid)) => {
            let mut out = compound.clone();
            out.insert("UUID", crate::entity::item::uuid_tag(uuid));
            Tag::Compound(out)
        }
        _ => canonical(holder),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(compound: &Compound) -> Vec<u8> {
        plank_nbt::to_network_bytes(&Tag::Compound(compound.clone())).unwrap()
    }

    /// The four big-endian ints of a UUID repeated `n` times.
    fn uuid(n: i32) -> u128 {
        [n, n, n, n].into_iter().fold(0_u128, |acc, part| {
            (acc << 32) | u128::from(part.cast_unsigned())
        })
    }

    #[test]
    fn entity_holder_round_trips() {
        let parts = [0x1122_3344_i32, 0x5566_7788, -0x6655_4434, 0x7dde_ff00];
        let tag = Tag::Compound(Compound::new().with("UUID", Tag::IntArray(parts.to_vec())));
        let expected = parts.into_iter().fold(0_u128, |acc, part| {
            (acc << 32) | u128::from(part.cast_unsigned())
        });
        let data = LeashData::from_tag(&tag);
        assert_eq!(data.holder(), Some(Holder::Entity(expected)));
        assert_eq!(data.entity_holder(), Some(expected));
        assert_eq!(data.knot_holder(), None);
        assert!(data.is_valid());
        assert_eq!(data.to_tag(), Some(tag.clone()));

        // In place in a mob-like compound: the whole document is unchanged.
        let stored = Compound::new()
            .with("id", "minecraft:zombie")
            .with("leash", tag)
            .with("Paper.SpawnReason", "COMMAND");
        let mut out = stored.clone();
        LeashData::from_nbt(&stored).unwrap().write_nbt(&mut out);
        assert_eq!(bytes(&out), bytes(&stored));
    }

    #[test]
    fn knot_holder_round_trips() {
        let tag = Tag::IntArray(vec![6, -60, 4]);
        let data = LeashData::from_tag(&tag);
        assert_eq!(data.holder(), Some(Holder::Knot(BlockPos::new(6, -60, 4))));
        assert_eq!(data.knot_holder(), Some(BlockPos::new(6, -60, 4)));
        assert_eq!(data.entity_holder(), None);
        assert_eq!(data.to_tag(), Some(tag));
    }

    /// The int stream codec also accepts numeric lists (and other numeric
    /// collections) where a stream is read; the stored tag is kept as it was.
    #[test]
    fn numeric_list_forms_keep_their_tag() {
        // The entity form is a `UUID` compound field, so a bare four-int list is
        // not a holder (the block position stream needs three ints); it is kept.
        let four = Tag::List(vec![Tag::Int(1), Tag::Int(2), Tag::Int(3), Tag::Int(4)]);
        let data = LeashData::from_tag(&four);
        assert_eq!(data.holder(), None);
        assert_eq!(data.to_tag(), Some(four));

        let knot = Tag::List(vec![Tag::Int(6), Tag::Int(-60), Tag::Int(4)]);
        let data = LeashData::from_tag(&knot);
        assert_eq!(data.holder(), Some(Holder::Knot(BlockPos::new(6, -60, 4))));
        assert_eq!(data.to_tag(), Some(knot));

        // Inside the `UUID` field the same stream codec reads the list.
        let in_field = Tag::Compound(Compound::new().with(
            "UUID",
            Tag::List(vec![Tag::Int(9), Tag::Int(9), Tag::Int(9), Tag::Int(9)]),
        ));
        assert_eq!(
            LeashData::from_tag(&in_field).holder(),
            Some(Holder::Entity(uuid(9)))
        );
        assert_eq!(LeashData::from_tag(&in_field).to_tag(), Some(in_field));
    }

    /// `Number.intValue`: floats truncate toward zero (not floor), longs keep the low
    /// 32 bits, byte and long arrays are int streams, and one non-number fails a list.
    #[test]
    fn numeric_coercion_follows_java() {
        #[allow(clippy::cast_possible_truncation, reason = "the 32-bit quarters")]
        fn parts(uuid: u128) -> [i32; 4] {
            [
                (uuid >> 96) as i32,
                (uuid >> 64) as i32,
                (uuid >> 32) as i32,
                uuid as i32,
            ]
        }

        fn entity_parts(tag: Tag) -> Option<[i32; 4]> {
            let in_field = Tag::Compound(Compound::new().with("UUID", tag));
            match LeashData::from_tag(&in_field).holder()? {
                Holder::Entity(uuid) => Some(parts(uuid)),
                Holder::Knot(_) => None,
            }
        }

        // Float/Double.intValue truncates toward zero: -1.5 is -1, where
        // `Tag::to_int` would floor to -2.
        assert_eq!(
            entity_parts(Tag::List(vec![
                Tag::Float(-1.5),
                Tag::Float(0.5),
                Tag::Float(2.9),
                Tag::Float(3.0),
            ])),
            Some([-1, 0, 2, 3])
        );
        assert_eq!(
            entity_parts(Tag::List(vec![
                Tag::Double(-1.5),
                Tag::Double(0.5),
                Tag::Double(2.9),
                Tag::Double(3.0),
            ])),
            Some([-1, 0, 2, 3])
        );

        // Long.intValue keeps the low 32 bits.
        assert_eq!(
            entity_parts(Tag::List(vec![
                Tag::Long(0x1_0000_0001),
                Tag::Long(-1),
                Tag::Long(i64::MIN),
                Tag::Long(0),
            ])),
            Some([1, -1, 0, 0])
        );

        // Byte and long arrays are int streams too.
        assert_eq!(
            entity_parts(Tag::ByteArray(vec![1, -2, 3, 4])),
            Some([1, -2, 3, 4])
        );
        assert_eq!(
            entity_parts(Tag::LongArray(vec![1, 2, -3, 4])),
            Some([1, 2, -3, 4])
        );
        assert_eq!(
            LeashData::from_tag(&Tag::LongArray(vec![6, -60, 4])).holder(),
            Some(Holder::Knot(BlockPos::new(6, -60, 4)))
        );

        // One non-number fails the whole list.
        assert_eq!(
            entity_parts(Tag::List(vec![
                Tag::Int(1),
                Tag::String("x".into()),
                Tag::Int(3),
                Tag::Int(4),
            ])),
            None
        );
    }

    #[test]
    fn unknown_extensions_keep_their_order() {
        let tag = Tag::Compound(
            Compound::new()
                .with("Paper.First", 1_i32)
                .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
                .with("Bukkit.Last", "x"),
        );
        let mut data = LeashData::from_tag(&tag);
        assert_eq!(data.to_tag(), Some(tag));

        // A changed UUID keeps its position and every extension.
        data.set_holder(Some(Holder::Entity(uuid(9))));
        let Some(Tag::Compound(out)) = data.to_tag() else {
            panic!("a compound");
        };
        let keys: Vec<&str> = out.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["Paper.First", "UUID", "Bukkit.Last"]);
        assert_eq!(out.int_array("UUID"), Some(&[9, 9, 9, 9][..]));
    }

    /// Every form the 26.3 codec rejects is kept verbatim and never panics.
    #[test]
    fn malformed_forms_are_kept() {
        let forms = [
            Tag::IntArray(vec![1, 2]),
            Tag::IntArray(vec![1, 2, 3, 4]),
            Tag::Compound(Compound::new()),
            Tag::Compound(Compound::new().with("UUID", Tag::IntArray(vec![1, 2, 3]))),
            Tag::Compound(Compound::new().with("UUID", "nope")),
            Tag::Compound(
                Compound::new()
                    .with("X", 1_i32)
                    .with("Y", 2_i32)
                    .with("Z", 3_i32),
            ),
            Tag::String("oak".into()),
            Tag::List(vec![Tag::Int(1), Tag::Int(2)]),
            Tag::List(vec![Tag::Int(1), Tag::String("x".into()), Tag::Int(3)]),
        ];
        for tag in forms {
            let mut data = LeashData::from_tag(&tag);
            assert_eq!(data.holder(), None, "{tag:?}");
            assert!(!data.is_valid(), "{tag:?}");
            assert_eq!(data.to_tag(), Some(tag.clone()), "{tag:?}");
            // Clearing only clears a decoded holder: a malformed form stays.
            data.set_holder(None);
            assert_eq!(data.to_tag(), Some(tag.clone()), "{tag:?}");
            let mut out = Compound::new().with("leash", tag.clone());
            data.write_nbt(&mut out);
            assert_eq!(out.get("leash"), Some(&tag), "{tag:?}");
        }
    }

    #[test]
    fn changing_the_holder_kind_writes_the_canonical_form() {
        // A knot to an entity holder.
        let mut data = LeashData::from_tag(&Tag::IntArray(vec![6, -60, 4]));
        data.set_holder(Some(Holder::Entity(uuid(5))));
        assert_eq!(
            data.to_tag(),
            Some(Tag::Compound(
                Compound::new().with("UUID", Tag::IntArray(vec![5, 5, 5, 5]))
            ))
        );

        // An entity holder to a knot: an int array cannot carry the extensions.
        let mut data = LeashData::from_tag(&Tag::Compound(
            Compound::new()
                .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
                .with("Paper.Foo", 1_i32),
        ));
        data.set_holder(Some(Holder::Knot(BlockPos::new(1, 2, 3))));
        assert_eq!(data.to_tag(), Some(Tag::IntArray(vec![1, 2, 3])));

        // Clearing a decoded holder removes the tag.
        let mut data = LeashData::from_tag(&Tag::Compound(
            Compound::new().with("UUID", Tag::IntArray(vec![1, 2, 3, 4])),
        ));
        data.set_holder(None);
        assert_eq!(data.to_tag(), None);
        let mut out = Compound::new().with("leash", Tag::IntArray(vec![1, 2, 3]));
        data.write_nbt(&mut out);
        assert!(!out.contains_key("leash"));
    }

    #[test]
    fn new_holder_writes_the_canonical_form() {
        let mut data = LeashData::new(Holder::Entity(uuid(7)));
        assert_eq!(
            data.to_tag(),
            Some(Tag::Compound(
                Compound::new().with("UUID", Tag::IntArray(vec![7, 7, 7, 7]))
            ))
        );
        data.set_holder(Some(Holder::Knot(BlockPos::new(1, 2, 3))));
        assert_eq!(data.to_tag(), Some(Tag::IntArray(vec![1, 2, 3])));
    }

    #[test]
    fn absent_leash_is_none() {
        let stored = Compound::new().with("id", "minecraft:zombie");
        assert!(LeashData::from_nbt(&stored).is_none());
    }
}
