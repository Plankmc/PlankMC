// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! Test doubles shared by the ported suites.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use plank_brigadier::{
    BuiltInErrorType, Command, CommandContext, CommandSyntaxError, ErrorType, Source,
};

/// A source standing in for Mockito's `Object` mocks: compared by its tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Src(pub u32);

impl Source for Src {
    fn permission_level(&self) -> u8 {
        0
    }
}

/// An integer source (`CommandDispatcher<Integer>` in the upstream tests).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntSrc(pub i32);

impl Source for IntSrc {
    fn permission_level(&self) -> u8 {
        0
    }
}

/// A command returning `result` that counts its runs and records the sources it saw.
pub struct Mock<S> {
    pub command: Command<S>,
    pub calls: Arc<AtomicUsize>,
    pub sources: Arc<Mutex<Vec<S>>>,
}

impl<S: Clone + Send + Sync + 'static> Mock<S> {
    pub fn returning(result: i32) -> Self {
        Self::with(move |_| Ok(result))
    }

    pub fn failing(error: CommandSyntaxError) -> Self {
        Self::with(move |_| Err(error.clone()))
    }

    pub fn with(
        body: impl Fn(&CommandContext<S>) -> Result<i32, CommandSyntaxError> + Send + Sync + 'static,
    ) -> Self {
        let calls = Arc::new(AtomicUsize::new(0));
        let sources = Arc::new(Mutex::new(Vec::new()));
        let (c, s) = (Arc::clone(&calls), Arc::clone(&sources));
        let command: Command<S> = Arc::new(move |context: &CommandContext<S>| {
            c.fetch_add(1, Ordering::SeqCst);
            s.lock().unwrap().push(context.source().clone());
            body(context)
        });
        Self {
            command,
            calls,
            sources,
        }
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    pub fn sources(&self) -> Vec<S> {
        self.sources.lock().unwrap().clone()
    }
}

/// A result consumer recording `(source, success, result)` triples.
pub type Recorded<S> = Arc<Mutex<Vec<(S, bool, i32)>>>;

pub fn recorder<S: Clone + Send + Sync + 'static>() -> (
    Recorded<S>,
    impl Fn(&CommandContext<S>, bool, i32) + Send + Sync + 'static,
) {
    let log: Recorded<S> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&log);
    (log, move |context: &CommandContext<S>, success, result| {
        sink.lock()
            .unwrap()
            .push((context.source().clone(), success, result));
    })
}

pub fn built_in(kind: BuiltInErrorType) -> ErrorType {
    ErrorType::BuiltIn(kind)
}

/// A UTF-16 unit for an ASCII character.
pub fn unit(c: char) -> u16 {
    u16::try_from(u32::from(c)).unwrap()
}
