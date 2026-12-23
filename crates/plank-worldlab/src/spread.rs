//! `run --paper-twice`: where Plank stands against the spread of two Paper worlds of one seed.
//!
//! Paper is not deterministic, so one Paper world cannot tell a systematic difference from
//! its scheduling noise. This table puts, for every judged group and every flower block,
//! Plank's total next to both Paper totals: the signed distance to their mean, and the
//! distance between the two Paper worlds.

// Counts of blocks are far below 2^52: converting them to `f64` is exact.
#![allow(clippy::cast_precision_loss)]

use crate::stats::StatsReport;

/// The table lines, from the statistics of the first Paper world against Plank (`first`) and
/// of the second Paper world against the same Plank world (`second`). A group is listed when
/// either comparison judged it; `outside` marks a Plank total farther from the Paper mean
/// than the two Paper worlds are from each other. Groups come in name order.
pub fn spread_lines(first: &StatsReport, second: &StatsReport) -> Vec<String> {
    let mut names: Vec<&str> = first
        .judged()
        .chain(second.judged())
        .map(|g| g.group.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    let totals = |report: &StatsReport, name: &str| -> (u64, u64) {
        report
            .groups
            .iter()
            .find(|g| g.group == name)
            .map_or((0, 0), |g| (g.left, g.right))
    };
    let mut lines: Vec<String> = names
        .iter()
        .map(|name| {
            // One Plank world: a name missing from a report has no Plank block at all.
            let (a, plank) = totals(first, name);
            let (b, _) = totals(second, name);
            line(name, a, b, plank)
        })
        .collect();
    let mut flowers: Vec<&String> = first.flowers.keys().chain(second.flowers.keys()).collect();
    flowers.sort_unstable();
    flowers.dedup();
    for name in flowers {
        let (a, plank) = first.flowers.get(name).copied().unwrap_or_default();
        let (b, _) = second.flowers.get(name).copied().unwrap_or_default();
        lines.push(line(&format!("flower.{name}"), a, b, plank));
    }
    lines
}

fn line(name: &str, a: u64, b: u64, plank: u64) -> String {
    let difference = plank as f64 - f64::midpoint(a as f64, b as f64);
    let spread = a.abs_diff(b);
    let place = if difference.abs() > spread as f64 {
        "outside"
    } else {
        "inside"
    };
    format!(
        "spread {name}: paper {a} {b}, plank {plank}, plank-mean {difference:+.1}, \
         paper-paper {spread}, {place}"
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::stats::{GroupRow, Tolerance};

    fn report(rows: &[(&str, u64, u64, bool)], flowers: &[(&str, u64, u64)]) -> StatsReport {
        StatsReport {
            title: String::new(),
            left_label: String::new(),
            right_label: String::new(),
            chunks: 1,
            tolerance: Tolerance::default(),
            groups: rows
                .iter()
                .map(|&(group, left, right, judged)| GroupRow {
                    group: group.to_owned(),
                    left,
                    right,
                    total_ratio: 0.0,
                    chunk_mad: 0.0,
                    chunk_ratio: 0.0,
                    judged,
                })
                .collect(),
            heightmaps: Vec::new(),
            flowers: flowers
                .iter()
                .map(|&(name, l, r)| (name.to_owned(), (l, r)))
                .collect::<BTreeMap<_, _>>(),
            notes: Vec::new(),
        }
    }

    #[test]
    fn every_judged_group_gets_a_signed_distance_to_the_paper_mean() {
        let first = report(
            &[
                ("block.melon", 143, 80, true),
                ("block.vine", 300, 330, true),
                ("block.rare", 3, 4, false),
                ("block.second_only", 90, 120, false),
            ],
            &[("peony", 0, 2), ("poppy", 10, 4)],
        );
        let second = report(
            &[
                ("block.melon", 158, 80, true),
                ("block.vine", 400, 330, true),
                ("block.rare", 3, 4, false),
                ("block.second_only", 130, 120, true),
            ],
            &[("peony", 0, 2), ("poppy", 0, 4)],
        );
        assert_eq!(
            spread_lines(&first, &second),
            [
                "spread block.melon: paper 143 158, plank 80, plank-mean -70.5, paper-paper 15, outside",
                "spread block.second_only: paper 90 130, plank 120, plank-mean +10.0, paper-paper 40, inside",
                "spread block.vine: paper 300 400, plank 330, plank-mean -20.0, paper-paper 100, inside",
                "spread flower.peony: paper 0 0, plank 2, plank-mean +2.0, paper-paper 0, outside",
                "spread flower.poppy: paper 10 0, plank 4, plank-mean -1.0, paper-paper 10, inside",
            ]
        );
    }
}
