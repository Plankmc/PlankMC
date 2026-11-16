// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! Brigadier's upstream `JUnit` suites (`src/test/java`), ported test by test. Mockito mocks
//! become closures with counters; Guava's `EqualsTester` becomes explicit equality checks.
//! The benchmarks are not ported.

// Test helpers outside `#[test]` functions unwrap freely, like the tests themselves.
#![allow(clippy::unwrap_used)]

mod arguments;
mod builder;
mod common;
mod context;
mod dispatcher;
mod exceptions;
mod string_reader;
mod suggestion;
mod suggestions;
mod tree;
mod usages;
