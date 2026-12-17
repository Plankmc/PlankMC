//! The check that Paper's log names no problem.

/// The lines of the log printed before and after a forbidden one.
const CONTEXT: usize = 4;

/// Panics when a line of `log` holds one of the `forbidden` words, and shows the lines around
/// it: the line alone often does not say who wrote it.
pub(crate) fn assert_no_line_with(log: &str, forbidden: &[&str]) {
    let lines: Vec<&str> = log.lines().collect();
    for needle in forbidden {
        let hits: Vec<String> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.contains(needle))
            .map(|(hit, _)| {
                let first = hit.saturating_sub(CONTEXT);
                let last = (hit + CONTEXT + 1).min(lines.len());
                lines[first..last].join("\n")
            })
            .collect();
        assert!(
            hits.is_empty(),
            "Paper logged {needle:?}:\n{}",
            hits.join("\n--\n")
        );
    }
}
