//! The saved fields of a command block (`BaseCommandBlock.save`/`load` over
//! `CommandBlockEntity.saveAdditional`/`loadAdditional`), hand-derived from vanilla.

use plank_nbt::{Compound, Tag};
use plank_types::TextComponent;

use super::*;

fn text_tag(text: &str) -> Tag {
    encode_component(&NbtOps, &TextComponent::text(text)).unwrap()
}

#[test]
fn decode_defaults_match_load() {
    // Every key missing: vanilla's defaults.
    let fields = Fields::decode(&Compound::new());
    assert_eq!(fields, Fields::fresh(false));
    assert_eq!(fields.name(), TextComponent::text("@"));
    assert_eq!(fields.last_output_component(), TextComponent::text(""));
}

#[test]
fn round_trip_keeps_every_field() {
    let mut fields = Fields::fresh(true);
    fields.command = "say hi".to_owned();
    fields.success_count = 3;
    fields.custom_name = Some(text_tag("Box"));
    fields.last_output = Some(text_tag("[10:11:12] hi"));
    fields.last_execution = 1234;
    fields.powered = true;
    fields.condition_met = true;
    let mut nbt = Compound::new();
    fields.encode(&mut nbt);
    assert_eq!(Fields::decode(&nbt), fields);
    assert_eq!(fields.name(), TextComponent::text("Box"));
}

#[test]
fn encode_drops_what_load_would_not_read() {
    // Untracked output is not saved, and a stale key goes with it.
    let mut fields = Fields::fresh(false);
    fields.track_output = false;
    fields.last_output = Some(text_tag("stale"));
    fields.update_last_execution = false;
    fields.last_execution = 99;
    let mut nbt = Compound::new().with("LastOutput", text_tag("stale"));
    fields.encode(&mut nbt);
    assert!(!nbt.contains_key("LastOutput"), "untracked output saved");
    assert!(!nbt.contains_key("LastExecution"), "unupdated run saved");
    assert_eq!(Fields::decode(&nbt).last_output, None);
    assert_eq!(Fields::decode(&nbt).last_execution, NO_LAST_EXECUTION);

    // Tracked but never run: no LastExecution key.
    let mut nbt = Compound::new();
    Fields::fresh(false).encode(&mut nbt);
    assert!(!nbt.contains_key("LastExecution"));
    assert!(!nbt.contains_key("LastOutput"));
    assert!(!nbt.contains_key("CustomName"));
}

#[test]
fn decode_gates_output_and_execution_on_the_switches() {
    // Vanilla reads LastOutput only while tracking and LastExecution only while updating,
    // even when the keys are present.
    let nbt = Compound::new()
        .with("TrackOutput", Tag::Byte(0))
        .with("LastOutput", text_tag("hi"))
        .with("UpdateLastExecution", Tag::Byte(0))
        .with("LastExecution", Tag::Long(7));
    let fields = Fields::decode(&nbt);
    assert_eq!(fields.last_output, None);
    assert_eq!(fields.last_execution, NO_LAST_EXECUTION);
}

#[test]
fn fresh_fields_by_block() {
    // The repeating block is automatic; the others are not.
    for (name, auto) in [
        ("minecraft:command_block", false),
        ("minecraft:repeating_command_block", true),
        ("minecraft:chain_command_block", false),
    ] {
        let state = plank_data::blocks::default_state(name).unwrap();
        assert!(is_command_block(state), "{name}");
        assert_eq!(automatic_of(state), auto, "{name}");
        let fields = Fields::fresh_fields(auto);
        assert_eq!(fields.byte("auto"), Some(i8::from(auto)), "{name}");
        assert_eq!(Fields::decode(&fields), Fields::fresh(auto), "{name}");
    }
    assert_eq!(
        mode_of(plank_data::blocks::default_state("minecraft:command_block").unwrap()),
        Mode::Redstone
    );
    assert_eq!(
        mode_of(plank_data::blocks::default_state("minecraft:repeating_command_block").unwrap()),
        Mode::Auto
    );
    assert_eq!(
        mode_of(plank_data::blocks::default_state("minecraft:chain_command_block").unwrap()),
        Mode::Sequence
    );
}
