//! The raid wave seam tests (M11e SK-W): the raider kinds and their per-wave counts.

use super::*;

#[test]
fn m11e_seam_raid_waves_match_the_source_table() {
    // `Raid.RaiderType`'s arrays, entry by entry, in declaration order.
    let expected: [(&str, [i32; 8]); 5] = [
        ("minecraft:vindicator", [0, 0, 2, 0, 1, 4, 2, 5]),
        ("minecraft:evoker", [0, 0, 0, 0, 0, 1, 1, 2]),
        ("minecraft:pillager", [0, 4, 3, 3, 4, 4, 4, 2]),
        ("minecraft:witch", [0, 0, 0, 0, 3, 0, 0, 1]),
        ("minecraft:ravager", [0, 0, 0, 1, 0, 1, 0, 2]),
    ];
    for (kind, (name, counts)) in RaiderKind::ALL.into_iter().zip(expected) {
        assert_eq!(kind.name(), name);
        assert_eq!(*kind.spawns_per_wave(), counts, "{name}");
    }
}

#[test]
fn m11e_seam_raid_waves_count_at_clamps() {
    assert_eq!(RaiderKind::Pillager.count_at(1), 4);
    assert_eq!(RaiderKind::Pillager.count_at(7), 2);
    // Out of the table: the last entry; a negative index reads the first.
    assert_eq!(RaiderKind::Pillager.count_at(8), 2);
    assert_eq!(RaiderKind::Pillager.count_at(-1), 0);
}

#[test]
fn m11e_seam_raid_waves_base_groups_are_in_kind_order() {
    let groups = base_groups(3);
    assert_eq!(groups.len(), RaiderKind::ALL.len());
    for (group, kind) in groups.iter().zip(RaiderKind::ALL) {
        assert_eq!(group.kind, kind);
        assert_eq!(group.count, kind.count_at(3));
    }
}
