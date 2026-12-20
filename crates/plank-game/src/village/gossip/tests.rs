//! GP tests: the gossip container against the official 26.3 gossip oracle
//! (`GossipGolden` in `dev-notes/oracle`, captured in `data/e2`), the Java
//! `HashMap` iteration order, the lossless codec and Paper's reputation API.

use super::{GossipContainer, GossipType, Reputation, ReputationEvent, UuidMap, target_uuid};
use crate::util::java_random::JavaRandom;
use plank_nbt::{Compound, Tag};

/// The four subjects the oracle uses: `UUID(0, 1)` to `UUID(0, 4)`.
const IDS: [u128; 4] = [1, 2, 3, 4];

/// `UUID.toString`, from the 128-bit value.
fn uuid_text(uuid: u128) -> String {
    let hex = format!("{uuid:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// The oracle's sorted `uuid/type=value` rows (`-` when empty).
fn state(container: &GossipContainer) -> String {
    let mut rows: Vec<String> = container
        .unpack()
        .into_iter()
        .map(|entry| {
            format!(
                "{}/{}={}",
                uuid_text(entry.target),
                entry.kind.name(),
                entry.value
            )
        })
        .collect();
    rows.sort();
    if rows.is_empty() {
        "-".to_owned()
    } else {
        rows.join(",")
    }
}

/// `Long.toHexString(random.nextLong())`.
fn next_hex(random: &mut JavaRandom) -> String {
    format!("{:x}", random.next_long().cast_unsigned())
}

/// One codec list element.
fn entry_tag(target: &[i32], kind: &str, value: i32) -> Tag {
    Tag::Compound(
        Compound::new()
            .with("Target", Tag::IntArray(target.to_vec()))
            .with("Type", Tag::String(kind.to_owned()))
            .with("Value", Tag::Int(value)),
    )
}

/// A `Gossips` compound holding `entries`.
fn gossips_tag(entries: Vec<Tag>) -> Compound {
    Compound::new().with("Gossips", Tag::List(entries))
}

/// The oracle's canonical text of one codec element.
fn codec_text(tag: &Tag) -> String {
    let Tag::Compound(entry) = tag else {
        panic!("a gossip entry is a compound")
    };
    let target: Vec<String> = entry
        .int_array("Target")
        .expect("a target")
        .iter()
        .map(i32::to_string)
        .collect();
    format!(
        "{{Target:[I;{}],Type:\"{}\",Value:{}}}",
        target.join(","),
        entry.string("Type").expect("a type"),
        entry.int("Value").expect("a value")
    )
}

#[test]
fn m11e_gp_types_match_the_source() {
    // The capture's G lines: name, weight, max, decay per day, decay per transfer.
    let expected = [
        ("major_negative", -5, 100, 10, 10),
        ("minor_negative", -1, 200, 20, 20),
        ("minor_positive", 1, 25, 1, 5),
        ("major_positive", 5, 20, 0, 20),
        ("trading", 1, 25, 2, 20),
    ];
    assert_eq!(GossipType::ALL.len(), expected.len());
    for (kind, (name, weight, max, day, transfer)) in GossipType::ALL.into_iter().zip(expected) {
        assert_eq!(kind.name(), name);
        assert_eq!(GossipType::from_name(name), Some(kind));
        assert_eq!(
            (
                kind.weight(),
                kind.maximum(),
                kind.daily_decay(),
                kind.transfer_decay()
            ),
            (weight, max, day, transfer),
            "{name}"
        );
    }
    assert_eq!(GossipType::from_name("unknown"), None);
}

#[test]
fn m11e_gp_add_clamps_and_discards() {
    for kind in GossipType::ALL {
        let max = kind.maximum();
        let mut gossip = GossipContainer::new();
        let steps = [
            (max - 1, Some(max - 1)),
            (1, Some(max)),
            (1, Some(max)),
            (100, Some(max)),
            (-max, None),
            (max - 2, Some(max - 2)),
            (-1, Some(max - 3)),
            (2, Some(max - 1)),
        ];
        for (amount, expected) in steps {
            gossip.add(IDS[0], kind, amount);
            assert_eq!(
                gossip.value(IDS[0], kind),
                expected,
                "{kind:?} after {amount}"
            );
        }
        gossip.remove_type(IDS[0], kind);
        assert!(gossip.is_empty(), "{kind:?}");
        gossip.add(IDS[1], kind, 5);
        gossip.remove_all(kind);
        assert!(gossip.is_empty(), "{kind:?}");
    }
    // Java int overflow wraps before the clamp.
    let mut gossip = GossipContainer::new();
    gossip.add(IDS[0], GossipType::Trading, 25);
    gossip.add(IDS[0], GossipType::Trading, i32::MAX);
    assert_eq!(gossip.value(IDS[0], GossipType::Trading), None);
    // The remove form is the negated add.
    gossip.add(IDS[0], GossipType::Trading, 10);
    gossip.remove(IDS[0], GossipType::Trading, 4);
    assert_eq!(gossip.value(IDS[0], GossipType::Trading), Some(6));
}

#[test]
fn m11e_gp_decay_boundaries() {
    for kind in GossipType::ALL {
        let day = kind.daily_decay();
        for value in [2, 3, day - 1, day, day + 1, day + 2, kind.maximum()] {
            if value < 2 {
                continue;
            }
            let mut gossip = GossipContainer::new();
            gossip.add(IDS[0], kind, value);
            assert_eq!(gossip.value(IDS[0], kind), Some(value), "{kind:?}");
            gossip.decay();
            let after = value - day;
            let expected = if after < 2 { None } else { Some(after) };
            assert_eq!(gossip.value(IDS[0], kind), expected, "{kind:?} {value}");
        }
    }
    // The capture's four days over three subjects.
    let mut gossip = GossipContainer::new();
    gossip.add(IDS[0], GossipType::MajorNegative, 100);
    gossip.add(IDS[1], GossipType::MinorPositive, 3);
    gossip.add(IDS[2], GossipType::Trading, 25);
    let expected = [
        (Some(90), Some(2), Some(23)),
        (Some(80), None, Some(21)),
        (Some(70), None, Some(19)),
        (Some(60), None, Some(17)),
    ];
    for (day, (major_negative, minor_positive, trading)) in expected.into_iter().enumerate() {
        gossip.decay();
        assert_eq!(
            (
                gossip.value(IDS[0], GossipType::MajorNegative),
                gossip.value(IDS[1], GossipType::MinorPositive),
                gossip.value(IDS[2], GossipType::Trading)
            ),
            (major_negative, minor_positive, trading),
            "day {}",
            day + 1
        );
    }
}

#[test]
fn m11e_gp_reputation_and_counts_match_the_source() {
    let mut gossip = GossipContainer::new();
    for kind in GossipType::ALL {
        gossip.add(IDS[0], kind, kind.maximum());
        gossip.add(IDS[1], kind, 3);
    }
    gossip.add(IDS[2], GossipType::MajorNegative, 1);
    assert_eq!(gossip.reputation(IDS[0]), -550);
    assert_eq!(gossip.reputation(IDS[1]), 3);
    assert_eq!(gossip.reputation(IDS[2]), 0);
    assert_eq!(
        gossip.reputation_filtered(IDS[0], |kind| kind.weight() > 0),
        150
    );
    assert_eq!(
        gossip.reputation_filtered(IDS[0], |kind| kind.weight() < 0),
        -700
    );
    assert_eq!(
        gossip.reputation_filtered(IDS[0], |kind| kind == GossipType::Trading),
        25
    );
    assert_eq!(
        gossip.reputation_filtered(IDS[1], |kind| kind.weight() > 0),
        21
    );
    assert_eq!(
        gossip.reputation_filtered(IDS[1], |kind| kind.weight() < 0),
        -18
    );
    for kind in GossipType::ALL {
        let (positive, negative) = if kind.weight() < 0 { (0, 2) } else { (2, 0) };
        assert_eq!(
            gossip.count_for_type(kind, |value| value > 0),
            positive,
            "{kind:?}"
        );
        assert_eq!(
            gossip.count_for_type(kind, |value| value < 0),
            negative,
            "{kind:?}"
        );
        assert_eq!(
            gossip.count_for_type(kind, |value| value != 0),
            2,
            "{kind:?}"
        );
    }
}

#[test]
fn m11e_gp_codec_round_trip_matches_the_oracle() {
    let mut gossip = GossipContainer::new();
    gossip.add(IDS[0], GossipType::MajorPositive, 20);
    gossip.add(IDS[0], GossipType::Trading, 3);
    gossip.add(IDS[3], GossipType::MinorNegative, 17);
    let mut saved = Compound::new();
    gossip.save(&mut saved);
    let mut texts: Vec<String> = saved
        .list("Gossips")
        .expect("the list")
        .iter()
        .map(codec_text)
        .collect();
    texts.sort();
    assert_eq!(
        texts,
        [
            "{Target:[I;0,0,0,1],Type:\"major_positive\",Value:20}",
            "{Target:[I;0,0,0,1],Type:\"trading\",Value:3}",
            "{Target:[I;0,0,0,4],Type:\"minor_negative\",Value:17}",
        ]
    );
    let mut reloaded = GossipContainer::new();
    reloaded.load(&saved);
    assert_eq!(
        state(&reloaded),
        "00000000-0000-0000-0000-000000000001/major_positive=20,\
         00000000-0000-0000-0000-000000000001/trading=3,\
         00000000-0000-0000-0000-000000000004/minor_negative=17"
            .replace(' ', "")
    );
    let mut empty = Compound::new();
    GossipContainer::new().save(&mut empty);
    assert_eq!(empty.get("Gossips"), Some(&Tag::List(Vec::new())));
}

#[test]
fn m11e_gp_codec_merges_duplicate_keys_last_wins() {
    // The codec constructor is a `Map.put` per element: the last `(Target, Type)` wins.
    let input = gossips_tag(vec![
        entry_tag(&[0, 0, 0, 1], "trading", 5),
        entry_tag(&[0, 0, 0, 1], "trading", 9),
        entry_tag(&[0, 0, 0, 1], "major_negative", 4),
    ]);
    let mut gossip = GossipContainer::new();
    gossip.load(&input);
    assert_eq!(gossip.value(1, GossipType::Trading), Some(9));
    assert_eq!(gossip.value(1, GossipType::MajorNegative), Some(4));
    assert_eq!(gossip.len(), 2);
    let mut saved = Compound::new();
    gossip.save(&mut saved);
    assert_eq!(saved.list("Gossips").expect("the list").len(), 2);
}

#[test]
fn m11e_gp_codec_keeps_unreadable_entries() {
    let bad_target = entry_tag(&[1, 2, 3], "trading", 5);
    let bad_type = entry_tag(&[0, 0, 0, 1], "future", 5);
    let bad_value = entry_tag(&[0, 0, 0, 1], "trading", 0);
    let missing_type = Tag::Compound(Compound::new().with("Value", 4));
    let unknown = vec![bad_target, bad_type, bad_value, missing_type];
    let input = gossips_tag(unknown.clone());
    let mut gossip = GossipContainer::new();
    gossip.load(&input);
    assert!(gossip.unpack().is_empty());
    assert_eq!(gossip.len(), 4);
    gossip.decay();
    gossip.add(IDS[0], GossipType::Trading, 3);
    let mut saved = Compound::new();
    gossip.save(&mut saved);
    let list = saved.list("Gossips").expect("the list");
    assert_eq!(list.len(), 5);
    assert_eq!(
        codec_text(&list[0]),
        "{Target:[I;0,0,0,1],Type:\"trading\",Value:3}"
    );
    assert_eq!(&list[1..], &unknown[..]);
}

#[test]
fn m11e_gp_codec_reencodes_known_entries_canonically() {
    // A known entry's extra fields are dropped, as vanilla's codec does; its value is kept.
    let mut with_extra = Compound::new();
    with_extra.insert("Target", Tag::IntArray(vec![0, 0, 0, 1]));
    with_extra.insert("Type", Tag::String("trading".into()));
    with_extra.insert("Value", 7);
    with_extra.insert("PluginExtra", Tag::Long(3));
    let mut gossip = GossipContainer::new();
    gossip.load(&gossips_tag(vec![Tag::Compound(with_extra)]));
    assert_eq!(gossip.value(1, GossipType::Trading), Some(7));
    let mut saved = Compound::new();
    gossip.save(&mut saved);
    let list = saved.list("Gossips").expect("the list");
    assert_eq!(list.len(), 1);
    assert_eq!(
        codec_text(&list[0]),
        "{Target:[I;0,0,0,1],Type:\"trading\",Value:7}"
    );
}

#[test]
fn m11e_gp_codec_absent_and_empty() {
    let mut gossip = GossipContainer::new();
    gossip.add(IDS[0], GossipType::Trading, 7);
    gossip.load(&Compound::new());
    assert!(gossip.is_empty());
    gossip.load(&Compound::new().with("Gossips", Tag::Compound(Compound::new())));
    assert!(gossip.is_empty());
}

#[test]
fn m11e_gp_codec_round_trips_signed_target_ints() {
    // UUIDUtil.CODEC writes the four ints; negative halves must survive the round trip.
    let target = [0, -1, i32::MIN, i32::MAX];
    let mut gossip = GossipContainer::new();
    gossip.add(
        target_uuid(&target).expect("four ints"),
        GossipType::Trading,
        4,
    );
    let mut saved = Compound::new();
    gossip.save(&mut saved);
    let mut reloaded = GossipContainer::new();
    reloaded.load(&saved);
    assert_eq!(reloaded, gossip);
    let list = saved.list("Gossips").expect("the list");
    let Tag::Compound(entry) = &list[0] else {
        panic!("an entry")
    };
    assert_eq!(entry.int_array("Target"), Some(&target[..]));
}

/// One source entry per subject, as the capture's `transferSelection` builds it.
const TRANSFER_SOURCE: [(u128, GossipType, i32); 8] = [
    (10, GossipType::MajorNegative, 100),
    (11, GossipType::MinorNegative, 199),
    (12, GossipType::MinorPositive, 23),
    (13, GossipType::MajorPositive, 17),
    (14, GossipType::Trading, 21),
    (15, GossipType::MajorNegative, 95),
    (16, GossipType::MinorNegative, 194),
    (17, GossipType::MinorPositive, 18),
];

/// `T seed=... max=10 moved=... target=... next=...` from the capture: the seed, the
/// moved count, the sorted target state and the next-long fingerprint.
const TRANSFER_EXPECTED: [(i64, usize, &str, &str); 16] = [
    (
        0,
        4,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000010/minor_negative=174",
        "554dcd2b40b5f04b",
    ),
    (
        1,
        4,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000b/minor_negative=179,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000010/minor_negative=174",
        "190e5722719b812",
    ),
    (
        2,
        4,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000b/minor_negative=179,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000011/minor_positive=13",
        "fcc79c9c73ee60bd",
    ),
    (
        3,
        5,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000b/minor_negative=179,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000010/minor_negative=174",
        "a90ab4e35a522884",
    ),
    (
        4,
        4,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000c/minor_positive=18,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000010/minor_negative=174",
        "65a2e47da450f68",
    ),
    (
        5,
        7,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000b/minor_negative=179,00000000-0000-0000-0000-00000000000c/minor_positive=18,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000010/minor_negative=174",
        "b29d468ec0a8d72f",
    ),
    (
        6,
        4,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000b/minor_negative=179,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000010/minor_negative=174",
        "add3fdb90d7d7fd9",
    ),
    (
        7,
        4,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000010/minor_negative=174",
        "5a1715fff3e147a1",
    ),
    (
        8,
        5,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000b/minor_negative=179,00000000-0000-0000-0000-00000000000c/minor_positive=18,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000010/minor_negative=174",
        "b7668f6473d42e84",
    ),
    (
        9,
        3,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000010/minor_negative=174",
        "63a9a7ac5a37f64c",
    ),
    (
        10,
        6,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000b/minor_negative=179,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000010/minor_negative=174,00000000-0000-0000-0000-000000000011/minor_positive=13",
        "5ee05ed5a70c9ef6",
    ),
    (
        11,
        5,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000b/minor_negative=179,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000010/minor_negative=174",
        "b23771c8d7066bd",
    ),
    (
        12,
        5,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000b/minor_negative=179,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000010/minor_negative=174",
        "6872f0810d634da1",
    ),
    (
        13,
        4,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000b/minor_negative=179,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000010/minor_negative=174",
        "14b608c8f3c71568",
    ),
    (
        14,
        4,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000010/minor_negative=174",
        "fecbff3409bbe13",
    ),
    (
        15,
        6,
        "00000000-0000-0000-0000-00000000000a/major_negative=90,00000000-0000-0000-0000-00000000000b/minor_negative=179,00000000-0000-0000-0000-00000000000f/major_negative=85,00000000-0000-0000-0000-000000000010/minor_negative=174,00000000-0000-0000-0000-000000000011/minor_positive=13",
        "bc2fd83a26ff85da",
    ),
];

#[test]
fn m11e_gp_transfer_matches_the_vanilla_oracle() {
    let mut source = GossipContainer::new();
    for (target, kind, value) in TRANSFER_SOURCE {
        source.add(target, kind, value);
    }
    assert_eq!(
        state(&source),
        "00000000-0000-0000-0000-00000000000a/major_negative=100,\
         00000000-0000-0000-0000-00000000000b/minor_negative=199,\
         00000000-0000-0000-0000-00000000000c/minor_positive=23,\
         00000000-0000-0000-0000-00000000000d/major_positive=17,\
         00000000-0000-0000-0000-00000000000e/trading=21,\
         00000000-0000-0000-0000-00000000000f/major_negative=95,\
         00000000-0000-0000-0000-000000000010/minor_negative=194,\
         00000000-0000-0000-0000-000000000011/minor_positive=18"
            .replace(' ', "")
    );
    for (seed, moved, target_state, next) in TRANSFER_EXPECTED {
        let mut target = GossipContainer::new();
        let mut random = JavaRandom::new(seed);
        assert_eq!(
            target.transfer_from(&source, &mut random, 10),
            moved,
            "seed {seed}"
        );
        assert_eq!(state(&target), target_state, "seed {seed}");
        assert_eq!(next_hex(&mut random), next, "seed {seed}");
    }
    // Counts 0, 1 and 3 on seed 7 reuse the same draws in sequence.
    let cases = [
        (0, 0, "-", "bb0f1798a3773418"),
        (
            1,
            1,
            "00000000-0000-0000-0000-00000000000f/major_negative=85",
            "a3773417bfc9945a",
        ),
        (
            3,
            2,
            "00000000-0000-0000-0000-00000000000f/major_negative=85",
            "2770b39592ad309",
        ),
    ];
    for (max, moved, target_state, next) in cases {
        let mut target = GossipContainer::new();
        let mut random = JavaRandom::new(7);
        assert_eq!(target.transfer_from(&source, &mut random, max), moved);
        assert_eq!(state(&target), target_state);
        assert_eq!(next_hex(&mut random), next);
    }
}

#[test]
fn m11e_gp_transfer_merge_matches_the_vanilla_oracle() {
    // The capture's M lines are only stable for the insertion order that produced them
    // (the sorted source line cannot show it); this is the block order 100..107,
    // 200..207, 300..307 that reproduces all four seeds. The map-order emulation itself
    // is pinned by `m11e_gp_uuid_map_iteration_matches_java`.
    let mut source = GossipContainer::new();
    let mut target = GossipContainer::new();
    for (i, kind) in GossipType::ALL.into_iter().cycle().take(8).enumerate() {
        let index = u128::try_from(i).expect("eight entries");
        source.add(100 + index, kind, kind.transfer_decay() + 10);
        target.add(100 + index, kind, kind.maximum() - 1);
    }
    for (i, kind) in GossipType::ALL.into_iter().cycle().take(8).enumerate() {
        let index = u128::try_from(i).expect("eight entries");
        source.add(200 + index, kind, kind.transfer_decay() + 1);
    }
    for (i, kind) in GossipType::ALL.into_iter().cycle().take(8).enumerate() {
        let index = u128::try_from(i).expect("eight entries");
        source.add(300 + index, kind, kind.transfer_decay());
    }
    let before = state(&target);
    // seed: moved, next-long fingerprint.
    let expected = [
        (0, 24, "361385b10c542cfa"),
        (1, 18, "5fe907945ce6c0a1"),
        (2, 19, "e26881eb6b2f05ae"),
        (3, 18, "c3e03cdbbc19954"),
    ];
    for (seed, moved, next) in expected {
        let mut copy = target.clone();
        let mut random = JavaRandom::new(seed);
        assert_eq!(
            copy.transfer_from(&source, &mut random, 100),
            moved,
            "seed {seed}"
        );
        // Every decayed value is below the target's existing one: maxima keep it unchanged.
        assert_eq!(state(&copy), before, "seed {seed}");
        assert_eq!(next_hex(&mut random), next, "seed {seed}");
    }
}

#[test]
fn m11e_gp_major_positive_does_not_spread() {
    let mut source = GossipContainer::new();
    let mut target = GossipContainer::new();
    source.add(IDS[0], GossipType::MajorPositive, 20);
    let mut random = JavaRandom::new(1);
    assert_eq!(target.transfer_from(&source, &mut random, 10), 1);
    assert_eq!(target.value(IDS[0], GossipType::MajorPositive), None);
    source.decay();
    assert_eq!(source.value(IDS[0], GossipType::MajorPositive), Some(20));
    assert_eq!(source.reputation(IDS[0]), 100);
}

#[test]
fn m11e_gp_transfer_counts_discarded_selections() {
    let mut source = GossipContainer::new();
    source.add(IDS[0], GossipType::MajorPositive, 20);
    let mut target = GossipContainer::new();
    let mut random = JavaRandom::new(3);
    assert_eq!(target.transfer_from(&source, &mut random, 10), 1);
    assert!(target.is_empty(), "the selection decays away");
}

/// `V timestamp=... lastA=... lastB=... a=... b=... ra=... rb=...` from the capture.
const VILLAGER_EXCHANGE: [(i64, i64, i64, &str, &str, &str, &str); 6] = [
    (
        0,
        0,
        0,
        "00000000-0000-0000-0000-000000000001/major_positive=20,00000000-0000-0000-0000-000000000002/minor_negative=25",
        "00000000-0000-0000-0000-000000000001/major_negative=30,00000000-0000-0000-0000-000000000003/trading=6",
        "baf79be4b6f46298",
        "bada41450f50dcb8",
    ),
    (
        1199,
        0,
        0,
        "00000000-0000-0000-0000-000000000001/major_positive=20,00000000-0000-0000-0000-000000000002/minor_negative=25",
        "00000000-0000-0000-0000-000000000001/major_negative=30,00000000-0000-0000-0000-000000000003/trading=6",
        "baf79be4b6f46298",
        "bada41450f50dcb8",
    ),
    (
        1200,
        1200,
        1200,
        "00000000-0000-0000-0000-000000000001/major_negative=20,00000000-0000-0000-0000-000000000001/major_positive=20,00000000-0000-0000-0000-000000000002/minor_negative=25",
        "00000000-0000-0000-0000-000000000001/major_negative=30,00000000-0000-0000-0000-000000000003/trading=6",
        "b23771c8d7066bd",
        "bada41450f50dcb8",
    ),
    (
        2400,
        2400,
        2400,
        "00000000-0000-0000-0000-000000000001/major_negative=20,00000000-0000-0000-0000-000000000001/major_positive=20,00000000-0000-0000-0000-000000000002/minor_negative=25",
        "00000000-0000-0000-0000-000000000001/major_negative=30,00000000-0000-0000-0000-000000000003/trading=6",
        "b23771c8d7066bd",
        "bada41450f50dcb8",
    ),
    (
        3599,
        3599,
        3599,
        "00000000-0000-0000-0000-000000000001/major_negative=20,00000000-0000-0000-0000-000000000001/major_positive=20,00000000-0000-0000-0000-000000000002/minor_negative=25",
        "00000000-0000-0000-0000-000000000001/major_negative=30,00000000-0000-0000-0000-000000000003/trading=6",
        "b23771c8d7066bd",
        "bada41450f50dcb8",
    ),
    (
        3600,
        3600,
        3600,
        "00000000-0000-0000-0000-000000000001/major_negative=20,00000000-0000-0000-0000-000000000001/major_positive=20,00000000-0000-0000-0000-000000000002/minor_negative=25",
        "00000000-0000-0000-0000-000000000001/major_negative=30,00000000-0000-0000-0000-000000000003/trading=6",
        "b23771c8d7066bd",
        "bada41450f50dcb8",
    ),
];

#[test]
fn m11e_gp_villager_exchange_matches_the_source() {
    for (timestamp, last_a, last_b, a_state, b_state, ra, rb) in VILLAGER_EXCHANGE {
        // Fresh villagers per timestamp, as the oracle creates them.
        let mut a = GossipContainer::new();
        a.add(IDS[0], GossipType::MajorPositive, 20);
        a.add(IDS[1], GossipType::MinorNegative, 25);
        let mut b = GossipContainer::new();
        b.add(IDS[0], GossipType::MajorNegative, 30);
        b.add(IDS[2], GossipType::Trading, 6);
        let mut random_a = JavaRandom::new(11);
        let mut random_b = JavaRandom::new(12);
        let mut clock_a = 0;
        let mut clock_b = 0;
        let exchanged = a.exchange(&mut b, &mut clock_a, &mut clock_b, &mut random_a, timestamp);
        assert_eq!((clock_a, clock_b), (last_a, last_b), "{timestamp}");
        assert_eq!(exchanged.is_some(), timestamp >= 1200, "{timestamp}");
        assert_eq!(state(&a), a_state, "{timestamp}");
        assert_eq!(state(&b), b_state, "{timestamp}");
        assert_eq!(next_hex(&mut random_a), ra, "{timestamp}");
        assert_eq!(next_hex(&mut random_b), rb, "{timestamp}");
    }
}

#[test]
fn m11e_gp_exchange_cooldown_boundaries_and_rollback() {
    let mut a = GossipContainer::new();
    let mut b = GossipContainer::new();
    let mut clock_a = 100;
    let mut clock_b = 100;
    let mut random = JavaRandom::new(1);
    // A timestamp before the clock is accepted (the source compares with `<`).
    assert!(
        a.exchange(&mut b, &mut clock_a, &mut clock_b, &mut random, 50)
            .is_some()
    );
    assert_eq!((clock_a, clock_b), (50, 50));
    // Exactly the cooldown is accepted ...
    assert!(
        a.exchange(&mut b, &mut clock_a, &mut clock_b, &mut random, 1250)
            .is_some()
    );
    // ... anything between the clock and the cooldown is blocked, and neither clock moves.
    assert!(
        a.exchange(&mut b, &mut clock_a, &mut clock_b, &mut random, 1300)
            .is_none()
    );
    assert_eq!((clock_a, clock_b), (1250, 1250));
    // One party's cooldown is enough to block.
    clock_b = 2000;
    assert!(
        a.exchange(&mut b, &mut clock_a, &mut clock_b, &mut random, 3000)
            .is_none()
    );
    assert_eq!((clock_a, clock_b), (1250, 2000));
}

/// `W gameTime=... lastDecay=... state=...` from the capture.
const DECAY_CLOCK: [(i64, i64, &str); 5] = [
    (
        0,
        0,
        "00000000-0000-0000-0000-000000000001/major_negative=30,00000000-0000-0000-0000-000000000002/minor_positive=3",
    ),
    (
        23999,
        23999,
        "00000000-0000-0000-0000-000000000001/major_negative=30,00000000-0000-0000-0000-000000000002/minor_positive=3",
    ),
    (
        24000,
        23999,
        "00000000-0000-0000-0000-000000000001/major_negative=30,00000000-0000-0000-0000-000000000002/minor_positive=3",
    ),
    (
        47999,
        47999,
        "00000000-0000-0000-0000-000000000001/major_negative=20,00000000-0000-0000-0000-000000000002/minor_positive=2",
    ),
    (
        48000,
        47999,
        "00000000-0000-0000-0000-000000000001/major_negative=20,00000000-0000-0000-0000-000000000002/minor_positive=2",
    ),
];

#[test]
fn m11e_gp_decay_clock_matches_the_source() {
    let mut gossip = GossipContainer::new();
    gossip.add(IDS[0], GossipType::MajorNegative, 30);
    gossip.add(IDS[1], GossipType::MinorPositive, 3);
    let mut last = 0;
    for (time, expected_last, expected_state) in DECAY_CLOCK {
        gossip.maybe_decay(&mut last, time);
        assert_eq!(last, expected_last, "{time}");
        assert_eq!(state(&gossip), expected_state, "{time}");
    }
}

#[test]
fn m11e_gp_no_double_decay_on_reload() {
    let mut gossip = GossipContainer::new();
    gossip.add(IDS[0], GossipType::MajorNegative, 100);
    let mut last = 0;
    gossip.maybe_decay(&mut last, 0); // initializes the clock at zero
    gossip.maybe_decay(&mut last, 23_999); // a zero clock is set to the current time
    gossip.maybe_decay(&mut last, 47_999); // one decay
    assert_eq!(gossip.value(IDS[0], GossipType::MajorNegative), Some(90));
    let mut saved = Compound::new();
    gossip.save(&mut saved);
    let mut reloaded = GossipContainer::new();
    reloaded.load(&saved);
    reloaded.maybe_decay(&mut last, 48_000); // the clock says no
    assert_eq!(reloaded, gossip);
    assert_eq!(last, 47_999);
}

/// `E event=... state=... rep=...` from the capture.
const REPUTATION_EVENTS: [(&str, ReputationEvent, &str, i32); 5] = [
    (
        "zombie_villager_cured",
        ReputationEvent::ZombieVillagerCured,
        "00000000-0000-0000-0000-000000000007/major_positive=20,00000000-0000-0000-0000-000000000007/minor_positive=25",
        125,
    ),
    (
        "golem_killed",
        ReputationEvent::GolemKilled,
        "00000000-0000-0000-0000-000000000007/major_positive=20,00000000-0000-0000-0000-000000000007/minor_positive=25",
        125,
    ),
    (
        "villager_hurt",
        ReputationEvent::VillagerHurt,
        "00000000-0000-0000-0000-000000000007/major_positive=20,00000000-0000-0000-0000-000000000007/minor_negative=25,00000000-0000-0000-0000-000000000007/minor_positive=25",
        100,
    ),
    (
        "villager_killed",
        ReputationEvent::VillagerKilled,
        "00000000-0000-0000-0000-000000000007/major_negative=25,00000000-0000-0000-0000-000000000007/major_positive=20,00000000-0000-0000-0000-000000000007/minor_negative=25,00000000-0000-0000-0000-000000000007/minor_positive=25",
        -25,
    ),
    (
        "trade",
        ReputationEvent::Trade,
        "00000000-0000-0000-0000-000000000007/major_negative=25,00000000-0000-0000-0000-000000000007/major_positive=20,00000000-0000-0000-0000-000000000007/minor_negative=25,00000000-0000-0000-0000-000000000007/minor_positive=25,00000000-0000-0000-0000-000000000007/trading=2",
        -23,
    ),
];

#[test]
fn m11e_gp_reputation_events_match_the_source() {
    let mut gossip = GossipContainer::new();
    for (name, event, expected_state, expected_reputation) in REPUTATION_EVENTS {
        gossip.on_reputation_event(event, 7);
        assert_eq!(state(&gossip), expected_state, "{name}");
        assert_eq!(gossip.reputation(7), expected_reputation, "{name}");
    }
}

#[test]
fn m11e_gp_paper_reputation_api() {
    let mut gossip = GossipContainer::new();
    gossip.add(IDS[0], GossipType::MajorNegative, 40);
    let mut reputation = gossip.reputation_of(IDS[0]);
    assert_eq!(reputation.get(GossipType::MajorNegative), 40);
    assert!(reputation.has(GossipType::MajorNegative));
    assert!(!reputation.has(GossipType::MinorPositive));
    assert_eq!(reputation.get(GossipType::MinorPositive), 0);
    assert_eq!(
        reputation.types().collect::<Vec<_>>(),
        [GossipType::MajorNegative]
    );
    reputation.set(GossipType::MinorPositive, 7);
    reputation.set(GossipType::Trading, 0);
    gossip.assign_reputation(IDS[0], &reputation);
    assert_eq!(gossip.value(IDS[0], GossipType::MinorPositive), Some(7));
    assert_eq!(gossip.value(IDS[0], GossipType::Trading), None);
    assert_eq!(gossip.reputation_of(IDS[1]), Reputation::new());
    // An empty reputation still creates the subject, as Paper's `computeIfAbsent` does.
    gossip.assign_reputation(IDS[1], &Reputation::new());
    assert_eq!(gossip.reputations().len(), 2);
    assert_eq!(gossip.reputation_of(IDS[1]).types().count(), 0);
    gossip.clear();
    assert!(gossip.reputations().is_empty());
}

#[test]
fn m11e_gp_copy_rebuilds_the_map_like_vanilla() {
    // 17 subjects grow the table to 32; removing 9 leaves 8 entries in a 32-bucket table.
    let mut gossip = GossipContainer::new();
    for target in (1..=13).chain(17..=20) {
        gossip.add(target, GossipType::Trading, 5);
    }
    for target in 5..=13 {
        gossip.remove_type(target, GossipType::Trading);
    }
    let targets = |container: &GossipContainer| -> Vec<u128> {
        container
            .unpack()
            .into_iter()
            .map(|entry| entry.target)
            .collect()
    };
    assert_eq!(targets(&gossip), [1, 2, 3, 4, 17, 18, 19, 20]);
    // `copy` reinserts in iteration order into a 16-bucket table: 17 and 1 share bucket 1.
    let copy = gossip.copy();
    assert_eq!(copy, gossip);
    assert_eq!(targets(&copy), [1, 17, 2, 18, 3, 19, 4, 20]);
    // `Clone` keeps the table (and so the order) exactly.
    assert_eq!(targets(&gossip.clone()), [1, 2, 3, 4, 17, 18, 19, 20]);
}

#[test]
fn m11e_gp_uuid_map_iteration_matches_java() {
    // `HashMap<UUID, Integer>` on JDK 17 with the 24 keys UUID(0, 100..107), UUID(0, 200..207)
    // and UUID(0, 300..307) put in that interleaved order: the iteration order printed by a
    // plain Java program. A doubling at the thirteenth key splits the buckets stably.
    let expected: Vec<u128> = vec![
        100, 101, 102, 103, 200, 104, 201, 105, 202, 106, 203, 107, 300, 204, 301, 205, 302, 206,
        303, 207, 304, 305, 306, 307,
    ];
    let mut map = UuidMap::default();
    for key in (0..8).flat_map(|i| [100 + i, 200 + i, 300 + i]) {
        assert!(map.insert(key, ()).is_none());
    }
    assert_eq!(map.len(), 24);
    assert_eq!(
        map.iter().map(|(key, ())| key).collect::<Vec<_>>(),
        expected
    );

    // Removals keep the order of the rest; a re-inserted key goes to the end of its bucket.
    // 1 and 17 share bucket 1 of 16, so the bucket order shows the re-insertion.
    let mut map = UuidMap::default();
    assert!(map.insert(1, ()).is_none());
    assert!(map.insert(17, ()).is_none());
    assert_eq!(map.iter().map(|(key, ())| key).collect::<Vec<_>>(), [1, 17]);
    assert_eq!(map.remove(&1), Some(()));
    assert!(map.insert(1, ()).is_none());
    assert_eq!(map.iter().map(|(key, ())| key).collect::<Vec<_>>(), [17, 1]);
    map.clear();
    assert!(map.is_empty());
}

#[test]
fn m11e_gp_remove_type_keeps_the_subjects_other_entries() {
    let mut gossip = GossipContainer::new();
    gossip.add(IDS[0], GossipType::Trading, 10);
    gossip.add(IDS[0], GossipType::MinorPositive, 7);
    gossip.add(IDS[1], GossipType::Trading, 4);
    // Dropping a type the subject does not hold changes nothing.
    gossip.remove_type(IDS[0], GossipType::MajorNegative);
    assert_eq!(gossip.value(IDS[0], GossipType::Trading), Some(10));
    assert_eq!(gossip.value(IDS[0], GossipType::MinorPositive), Some(7));
    // Dropping one of two types keeps the subject and the other entry.
    gossip.remove_type(IDS[0], GossipType::Trading);
    assert_eq!(gossip.value(IDS[0], GossipType::Trading), None);
    assert_eq!(gossip.value(IDS[0], GossipType::MinorPositive), Some(7));
    assert_eq!(gossip.value(IDS[1], GossipType::Trading), Some(4));
    // A subject that is not there is not created.
    gossip.remove_type(IDS[2], GossipType::Trading);
    assert_eq!(gossip.value(IDS[2], GossipType::Trading), None);
    assert_eq!(
        gossip
            .unpack()
            .iter()
            .map(|entry| entry.target)
            .collect::<Vec<_>>(),
        [IDS[0], IDS[1]]
    );
    // Dropping the last type of a subject removes the subject itself.
    gossip.remove_type(IDS[0], GossipType::MinorPositive);
    assert_eq!(
        gossip
            .unpack()
            .iter()
            .map(|entry| entry.target)
            .collect::<Vec<_>>(),
        [IDS[1]]
    );
}

#[test]
fn m11e_gp_add_discards_below_threshold_without_losing_other_types() {
    let mut gossip = GossipContainer::new();
    // A first add that lands below the discard threshold leaves no subject behind.
    gossip.add(IDS[0], GossipType::Trading, 1);
    assert!(gossip.is_empty());
    // The same discard on a subject holding another type keeps that type.
    gossip.add(IDS[0], GossipType::MinorPositive, 9);
    gossip.add(IDS[0], GossipType::Trading, 1);
    assert_eq!(gossip.value(IDS[0], GossipType::Trading), None);
    assert_eq!(gossip.value(IDS[0], GossipType::MinorPositive), Some(9));
}
