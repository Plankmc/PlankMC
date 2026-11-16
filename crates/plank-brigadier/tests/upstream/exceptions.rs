// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! `DynamicCommandSyntaxExceptionTypeTest` and `SimpleCommandSyntaxExceptionTypeTest`.

use plank_brigadier::error::{DynamicCommandErrorType, SimpleCommandErrorType};
use plank_brigadier::{CommandSyntaxError, ErrorType, Message, MessageArg, StringReader};

fn reader_at_5() -> StringReader {
    let mut reader = StringReader::new("Foo bar");
    reader.set_cursor(5);
    reader
}

#[test]
fn dynamic_create_with_context() {
    let error_type = DynamicCommandErrorType::new("test.hello", |args| {
        Message::literal(format!("Hello, {}!", args[0]))
    });
    let exception =
        error_type.create_with_context(&reader_at_5(), vec![MessageArg::Text("World".into())]);
    assert_eq!(exception.error_type(), error_type.error_type());
    assert_eq!(exception.input(), Some("Foo bar"));
    assert_eq!(exception.cursor(), Some(5));
    assert_eq!(exception.raw_message().string(), "Hello, World!");
}

#[test]
fn simple_create_with_context() {
    let error_type = SimpleCommandErrorType::new("test.error", "error");
    let exception = error_type.create_with_context(&reader_at_5());
    assert_eq!(exception.error_type(), error_type.error_type());
    assert_eq!(exception.input(), Some("Foo bar"));
    assert_eq!(exception.cursor(), Some(5));
}

#[test]
fn get_context_none() {
    let exception = CommandSyntaxError::new(ErrorType::Custom("test"), "error");
    assert_eq!(exception.context(), None);
    assert_eq!(exception.message(), "error");
}

#[test]
fn get_context_short() {
    let exception =
        CommandSyntaxError::new(ErrorType::Custom("test"), "error").with_input("Hello world!", 5);
    assert_eq!(exception.context().as_deref(), Some("Hello<--[HERE]"));
}

#[test]
fn get_context_long() {
    let exception = CommandSyntaxError::new(ErrorType::Custom("test"), "error")
        .with_input("Hello world! This has an error in it. Oh dear!", 20);
    assert_eq!(
        exception.context().as_deref(),
        Some("...d! This ha<--[HERE]")
    );
    assert_eq!(
        exception.message(),
        "error at position 20: ...d! This ha<--[HERE]"
    );
}

#[test]
fn get_context_cursor_clamped_to_input() {
    let exception =
        CommandSyntaxError::new(ErrorType::Custom("test"), "error").with_input("abc", 99);
    assert_eq!(exception.context().as_deref(), Some("abc<--[HERE]"));
}

#[test]
fn get_context_counts_utf16_units() {
    // Each emoji is two UTF-16 units: the 10-unit window holds five of them.
    let input = "\u{1F600}".repeat(6);
    let exception =
        CommandSyntaxError::new(ErrorType::Custom("test"), "error").with_input(input, 12);
    assert_eq!(
        exception.context().as_deref(),
        Some("...\u{1F600}\u{1F600}\u{1F600}\u{1F600}\u{1F600}<--[HERE]")
    );
}
