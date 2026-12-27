//! A cheap identity of a stack, to remember what was worked out about a large one.
//!
//! The large values of a component patch are shared (`Arc`), and a stack that is moved,
//! copied or split keeps them. An identity holds them weakly and compares their addresses,
//! never their contents:
//!
//! * a changed value is a new allocation (`Arc::make_mut` moves one that is weakly held), so
//!   nothing remembered outlives a change;
//! * a weak reference keeps the address from being used again, so another stack never
//!   inherits it, and it keeps no value alive.

use std::any::Any;
use std::sync::{Arc, Weak};

use crate::components::{ComponentType, ComponentValue};
use crate::stack::{ItemId, ItemStack};

/// One patch value, as the identity remembers it.
#[derive(Debug)]
enum Value {
    /// A value held inline, compared as it is (all of them are small).
    Plain(ComponentValue),
    /// A shared value, compared by address.
    Shared(Weak<dyn Any + Send + Sync>),
}

/// The identity of a stack: its item, its count and its patch values.
#[derive(Debug)]
pub struct StackIdentity {
    item: ItemId,
    count: i32,
    entries: Vec<(ComponentType, Option<Value>)>,
}

impl StackIdentity {
    /// The identity of `stack`.
    pub fn of(stack: &ItemStack) -> Self {
        Self {
            item: stack.item(),
            count: stack.count(),
            entries: stack
                .patch()
                .entries()
                .map(|(ty, value)| {
                    let value = value.map(|value| match value.shared() {
                        Some(shared) => Value::Shared(Arc::downgrade(&shared)),
                        None => Value::Plain(value.clone()),
                    });
                    (ty, value)
                })
                .collect(),
        }
    }

    /// Whether `stack` is the one this identity was made of, unchanged.
    pub fn is_of(&self, stack: &ItemStack) -> bool {
        self.item == stack.item()
            && self.count == stack.count()
            && self.entries.len() == stack.patch().len()
            && self.entries.iter().zip(stack.patch().entries()).all(
                |((ty, ours), (their_type, theirs))| {
                    *ty == their_type
                        && match (ours, theirs) {
                            (None, None) => true,
                            (Some(Value::Plain(ours)), Some(theirs)) => ours == theirs,
                            (Some(Value::Shared(ours)), Some(theirs)) => {
                                theirs.shared().is_some_and(|theirs| {
                                    std::ptr::addr_eq(ours.as_ptr(), Arc::as_ptr(&theirs))
                                })
                            }
                            _ => false,
                        }
                },
            )
    }

    /// Whether a shared value of the stack is gone: no stack has this identity any more.
    pub fn is_gone(&self) -> bool {
        self.entries.iter().any(
            |(_, value)| matches!(value, Some(Value::Shared(value)) if value.strong_count() == 0),
        )
    }
}

#[cfg(test)]
mod tests {
    use plank_nbt::{Compound, Tag};

    use super::*;

    fn stack(text: &str) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        let stored = Compound::new()
            .with("id", "minecraft:paper")
            .with("count", 1)
            .with(
                "components",
                Compound::new().with(
                    "minecraft:custom_data",
                    Compound::new().with("page", Tag::String(text.into())),
                ),
            );
        ItemStack::from_nbt(&stored).unwrap()
    }

    #[test]
    fn a_copy_is_the_same_stack_and_a_change_is_not() {
        let original = stack("a");
        let identity = StackIdentity::of(&original);
        assert!(identity.is_of(&original.clone()));
        // Equal contents built apart are another stack.
        assert!(!identity.is_of(&stack("a")));
        let mut fewer = original.clone();
        fewer.set_count(2);
        assert!(!identity.is_of(&fewer));
    }

    #[test]
    fn an_identity_keeps_no_value_alive_and_nothing_inherits_it() {
        let original = stack("a");
        let identity = StackIdentity::of(&original);
        assert!(!identity.is_gone());
        drop(original);
        assert!(identity.is_gone());
        for _ in 0..100 {
            assert!(!identity.is_of(&stack("a")));
        }
    }
}
