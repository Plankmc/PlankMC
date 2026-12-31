use super::*;

#[test]
fn the_training_world_and_players_are_the_same_in_every_run() {
    let commands = summon_commands();
    assert_eq!(commands.len(), 1460);
    assert_eq!(commands, summon_commands());
    assert!(commands.iter().all(|c| c.contains("run summon minecraft:")));
    let plan = bench_plan(50);
    assert_eq!(plan["bots"].as_array().map(Vec::len), Some(50));
    assert_eq!(plan["scenario"]["bots"], 50);
}

#[test]
fn every_load_file_is_there() {
    let scenarios = util::workspace_root().join("crates/plank-worldlab/scenarios");
    for load in LOADS {
        assert!(scenarios.join(load).is_file(), "{load}");
    }
}

#[test]
fn players_and_functions_are_counted_from_the_tools_output() {
    let log = "[12:00:00 INFO]: Train00 joined the game\n\
               [12:00:00 INFO]: Train00 joined the game\n\
               [12:00:01 INFO]: Train01 joined the game\n\
               [12:00:01 INFO]: Other joined the game\n";
    assert_eq!(joined_players(log), 2);
    assert_eq!(
        functions("Instrumentation level: IR\nTotal functions: 53156\n").ok(),
        Some(53156)
    );
    assert!(functions("nothing").is_err());
}
