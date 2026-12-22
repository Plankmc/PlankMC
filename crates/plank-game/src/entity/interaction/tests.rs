use plank_data::GameVersion;
use plank_data::game_data::with_version;
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::{Interaction, KEYS, PlayerAction};
use crate::entity::EntityBase;
use crate::entity::data::DataValue;
use crate::entity::types;

const PLAYER: u128 = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210;

fn loaded(stored: &Compound) -> Interaction {
    let mut interaction = Interaction::default();
    interaction.read(stored);
    interaction
}

fn saved(interaction: &Interaction) -> Compound {
    let mut out = Compound::new();
    interaction.write(&mut out);
    out
}

fn keys(compound: &Compound) -> Vec<&str> {
    compound.iter().map(|(key, _)| key).collect()
}

fn base() -> EntityBase {
    let type_id = types::type_id("minecraft:interaction").unwrap();
    EntityBase::new(1, 0, type_id, Vec3::new(0.0, 64.0, 0.0), 0.0, 0.0)
}

#[test]
fn the_default_saves_size_and_response_only() {
    let out = saved(&Interaction::default());
    assert_eq!(keys(&out), ["width", "height", "response"]);
    assert_eq!(out.get("width"), Some(&Tag::Float(1.0)));
    assert_eq!(out.get("response"), Some(&Tag::Byte(0)));
    assert_eq!(loaded(&Compound::new()), Interaction::default());
}

#[test]
fn clicks_are_recorded_saved_and_reloaded() {
    let mut interaction = Interaction {
        width: 2.0,
        height: 0.5,
        response: true,
        ..Interaction::default()
    };
    interaction.record_attack(PLAYER, 100);
    interaction.record_interaction(1, 200);
    let out = saved(&interaction);
    assert_eq!(keys(&out), KEYS);
    let attack = out.compound("attack").unwrap();
    assert_eq!(keys(attack), ["player", "timestamp"]);
    assert_eq!(
        attack.int_array("player"),
        Some(
            &[
                0x0123_4567,
                0x89ab_cdef_u32.cast_signed(),
                0xfedc_ba98_u32.cast_signed(),
                0x7654_3210
            ][..]
        )
    );
    assert_eq!(attack.get("timestamp"), Some(&Tag::Long(100)));
    assert_eq!(loaded(&out), interaction);
}

#[test]
fn a_load_forgets_what_the_compound_lacks_and_malformed_records_are_dropped() {
    let mut interaction = Interaction::default();
    interaction.record_attack(PLAYER, 1);
    interaction.record_interaction(PLAYER, 2);
    interaction.read(&Compound::new().with("width", 3));
    assert_eq!(
        interaction,
        Interaction {
            width: 3.0,
            ..Interaction::default()
        }
    );
    let uuid = Tag::IntArray(vec![0, 0, 0, 7, 9]);
    for bad in [
        Compound::new().with("player", uuid.clone()),
        Compound::new().with("timestamp", 4),
        Compound::new()
            .with("player", Tag::IntArray(vec![1, 2, 3]))
            .with("timestamp", 4),
        Compound::new().with("player", "Steve").with("timestamp", 4),
        // One element that is not a number fails the whole list.
        Compound::new()
            .with(
                "player",
                Tag::List(vec![
                    Tag::Int(1),
                    Tag::Int(2),
                    Tag::Int(3),
                    Tag::Int(4),
                    Tag::String("x".into()),
                ]),
            )
            .with("timestamp", 4),
    ] {
        let stored = Compound::new().with("attack", bad);
        assert_eq!(loaded(&stored).attack, None);
    }
    // Extra words are ignored and the time takes any number.
    let stored = Compound::new().with(
        "attack",
        Compound::new()
            .with("player", uuid)
            .with("timestamp", Tag::Double(4.5)),
    );
    assert_eq!(
        loaded(&stored).attack,
        Some(PlayerAction {
            player: 7,
            timestamp: 4
        })
    );
}

#[test]
fn the_size_and_response_are_synced_and_shape_the_box_in_both_versions() {
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        with_version(version, || {
            let mut base = base();
            let mut interaction = Interaction::default();
            interaction.sync(&mut base);
            assert_eq!((base.width, base.height), (1.0, 1.0));
            assert!(base.data.values().is_empty());

            interaction.width = 3.0;
            interaction.height = 2.0;
            interaction.response = true;
            interaction.sync(&mut base);
            assert_eq!((base.width, base.height), (3.0, 2.0));
            assert_eq!(
                base.data.pack_dirty_typed(base.type_id),
                [
                    (8, DataValue::Float(3.0)),
                    (9, DataValue::Float(2.0)),
                    (10, DataValue::Boolean(true)),
                ]
            );
            assert_eq!(interaction.eye_height(), 2.0 * 0.85);

            interaction.read(&Compound::new());
            interaction.sync(&mut base);
            assert_eq!(
                base.data.pack_dirty_typed(base.type_id),
                [
                    (8, DataValue::Float(1.0)),
                    (9, DataValue::Float(1.0)),
                    (10, DataValue::Boolean(false)),
                ]
            );
        });
    }
}

/// `UUIDUtil.CODEC` reads any numeric collection, and `Codec.LONG` takes a number's
/// `longValue`: fractions are cut toward zero.
#[test]
fn a_click_reads_every_numeric_collection() {
    let click = |player: Tag, timestamp: Tag| {
        let attack = Compound::new()
            .with("player", player)
            .with("timestamp", timestamp);
        loaded(&Compound::new().with("attack", attack)).attack
    };
    let seven = |timestamp| {
        Some(PlayerAction {
            player: 7,
            timestamp,
        })
    };
    let doubles = [0.0, -0.5, 0.0, 7.9].map(Tag::Double).to_vec();
    for player in [
        Tag::ByteArray(vec![0, 0, 0, 7]),
        Tag::LongArray(vec![0, 0, 0, 7]),
        Tag::List(doubles),
    ] {
        assert_eq!(
            click(player.clone(), Tag::Double(-4.5)),
            seven(-4),
            "{player:?}"
        );
    }
}

/// A negative width or height gives the sorted box, as `new AABB` does; the values stay.
#[test]
fn a_negative_size_gives_the_sorted_box() {
    let mut base = base();
    Interaction {
        width: -2.0,
        height: -1.0,
        ..Interaction::default()
    }
    .sync(&mut base);
    assert_eq!(base.bounding_box(), [-1.0, 63.0, -1.0, 1.0, 64.0, 1.0]);
    assert_eq!((base.width, base.height), (-2.0, -1.0));
}
