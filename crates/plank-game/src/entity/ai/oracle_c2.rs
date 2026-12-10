//! The M11c2 oracle digests (`testdata/*_c2.digest`) and the fixture script of their cases
//! (`testdata/c2.fx`).
//!
//! Each digest line is `<key> <hash>`: the key names one oracle line (see each file's header),
//! the hash is the first eight bytes of the SHA-256 of that line, in hex. Lines starting with
//! `#` are comments; the trace digest's comments also describe the trace options its cases use
//! and the sensor delays its brain mobs start with. The consumer packages assert their own
//! keys; this module only loads the files and checks their shape.
//!
//! Script notes beyond the M11a format: `biome <id>` sets chunks 2..9 on both axes (the work
//! area and the biome zoom's reach) to that biome over the full height while the fixture is
//! built. The `c2t_` trace cases use the options added for M11c2: `invul` calls the wither's
//! `makeInvulnerable` (the 220-tick charge-up), `phase=<name>` sets the ender dragon's phase,
//! `player=x,y,z pyaw=D ppitch=D` puts a real unconnected player in the level's player list (for
//! player sensors; it is never ticked) and `event=<game_event>@x,y,z` posts one game event right
//! before the first tick, sourced by the case's dummy entity.

use std::collections::BTreeMap;

/// The mob data digest: `A`, `N` and `S` (reason natural) lines of the five M11c2 kinds.
pub(crate) const MOBDATA: &str = include_str!("testdata/mobdata_c2.digest");
/// The spawn digest: `R` and `C` lines of the `c2s_` fixtures.
pub(crate) const SPAWN: &str = include_str!("testdata/spawn_c2.digest");
/// The trace digest: `T` lines of the `c2t_` fixtures, keyed `<fx>:<idx>:<tick>`.
pub(crate) const TRACE: &str = include_str!("testdata/trace_c2.digest");
/// The fixture script of every M11c2 oracle case.
pub(crate) const SCRIPT: &str = include_str!("testdata/c2.fx");

/// The fixtures of [`SCRIPT`] whose name starts with `prefix`, as a script of their own (the
/// oracle's `-Dfilter`), without the `biome` lines the M11a fixture parser does not know.
pub(crate) fn script_of(prefix: &str) -> String {
    let mut out = String::new();
    let mut keep = false;
    for line in SCRIPT.lines() {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix("fixture ") {
            keep = name.trim().starts_with(prefix);
        }
        if keep && !trimmed.starts_with("biome ") {
            out.push_str(line);
            out.push('\n');
        }
        if trimmed == "end" {
            keep = false;
        }
    }
    out
}

/// The entries of a digest (comments skipped), keyed by the oracle line's key.
pub(crate) fn entries(digest: &str) -> BTreeMap<String, String> {
    digest
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.rsplit_once(' '))
        .map(|(key, hash)| (key.to_owned(), hash.to_owned()))
        .collect()
}

/// The comment lines of a digest, without the `# ` prefix.
pub(crate) fn comments(digest: &str) -> Vec<&str> {
    digest
        .lines()
        .filter_map(|line| line.strip_prefix("# "))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every digest has unique keys of the documented kinds and 16-hex-digit hashes.
    #[test]
    fn m11c2_or_digests_are_well_formed() {
        let files: [(&str, &str, &[&str], usize); 3] = [
            ("mobdata_c2", MOBDATA, &["A", "N", "S"], 90),
            ("spawn_c2", SPAWN, &["R", "C"], 90),
            ("trace_c2", TRACE, &["c2t_"], 1000),
        ];
        for (name, text, kinds, at_least) in files {
            let mut keys = std::collections::BTreeSet::new();
            for line in text
                .lines()
                .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
            {
                let (key, hash) = line
                    .rsplit_once(' ')
                    .unwrap_or_else(|| panic!("{name}: no hash: {line}"));
                assert_eq!(hash.len(), 16, "{name}: hash width: {line}");
                assert!(
                    hash.bytes().all(|b| b.is_ascii_hexdigit()),
                    "{name}: non-hex hash: {line}"
                );
                assert!(
                    kinds.iter().any(|kind| key.starts_with(kind)),
                    "{name}: unexpected key: {key}"
                );
                assert!(keys.insert(key), "{name}: duplicate key: {key}");
            }
            assert!(keys.len() >= at_least, "{name}: {} entries", keys.len());
            assert_eq!(entries(text).len(), keys.len(), "{name}");
        }
    }

    /// Every fixture of the script is closed and the trace digest names its brain and player cases.
    #[test]
    fn m11c2_or_script_and_trace_notes() {
        let opened = SCRIPT.lines().filter(|l| l.starts_with("fixture ")).count();
        let closed = SCRIPT.lines().filter(|l| l.trim() == "end").count();
        assert_eq!(opened, closed);
        assert!(opened >= 6, "{opened} fixtures");
        let noted = comments(TRACE);
        assert_eq!(
            noted
                .iter()
                .filter(|c| c.starts_with("H ") && c.contains(" sensors="))
                .count(),
            4,
            "breeze, warden and the two creakings"
        );
        assert_eq!(
            noted
                .iter()
                .filter(|c| c.starts_with("H ") && c.contains(" event="))
                .count(),
            1
        );
        assert_eq!(
            noted
                .iter()
                .filter(|c| c.starts_with("H ") && c.contains(" player="))
                .count(),
            2
        );
        assert_eq!(
            noted
                .iter()
                .filter(|c| c.starts_with("H ") && c.contains(" phase="))
                .count(),
            1
        );
        assert_eq!(
            noted
                .iter()
                .filter(|c| c.starts_with("H ") && c.contains(" invul"))
                .count(),
            1
        );
        assert!(script_of("c2t_").contains("fixture c2t_flat"));
        assert!(!script_of("c2t_").contains("fixture c2s_"));
    }
}
