//! [`RecordingHooks`]: test support that logs every hook call and post-event and answers what
//! a test told it to. Not for production use.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use plank_types::TextComponent;

use super::{
    BlockBreak, BlockPlace, BreakChange, Chat, Command, Damage, Death, DeathChange, Decision,
    DropItem, GameHooks, HookId, Interact, Join, Observed, PickupItem, PreLogin, Quit, Scope,
};

/// One hook call, with its event.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    /// `player.pre_login`.
    PreLogin(PreLogin),
    /// `player.join`.
    Join(Scope, Join),
    /// `player.quit`.
    Quit(Scope, Quit),
    /// `player.chat`.
    Chat(Scope, Chat),
    /// `player.command`.
    Command(Scope, Command),
    /// `block.break`.
    BlockBreak(Scope, BlockBreak),
    /// `block.place`.
    BlockPlace(Scope, BlockPlace),
    /// `player.interact`.
    Interact(Scope, Interact),
    /// `entity.damage`.
    Damage(Scope, Damage),
    /// `player.death`.
    Death(Scope, Death),
    /// `player.drop_item`.
    DropItem(Scope, DropItem),
    /// `player.pickup_item`.
    PickupItem(Scope, PickupItem),
}

impl Call {
    /// The hook point of the call.
    pub const fn id(&self) -> HookId {
        match self {
            Self::PreLogin(_) => HookId::PreLogin,
            Self::Join(..) => HookId::Join,
            Self::Quit(..) => HookId::Quit,
            Self::Chat(..) => HookId::Chat,
            Self::Command(..) => HookId::Command,
            Self::BlockBreak(..) => HookId::BlockBreak,
            Self::BlockPlace(..) => HookId::BlockPlace,
            Self::Interact(..) => HookId::Interact,
            Self::Damage(..) => HookId::Damage,
            Self::Death(..) => HookId::Death,
            Self::DropItem(..) => HookId::DropItem,
            Self::PickupItem(..) => HookId::PickupItem,
        }
    }
}

/// What a [`RecordingHooks`] answers at one hook point.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// [`Decision::Cancel`].
    Cancel,
    /// `Modify` with a text (chat, command).
    Text(String),
    /// `Modify` with a component (pre-login's refusal reason).
    Reason(TextComponent),
    /// `Modify` with a message or none (join, quit).
    Message(Option<TextComponent>),
    /// `Modify` with an amount (damage).
    Amount(f32),
    /// `Modify` of a block break.
    Break(BreakChange),
    /// `Modify` of a death.
    Death(DeathChange),
}

/// Logs every call and post-event; answers [`Decision::Allow`] unless told otherwise with
/// [`RecordingHooks::answer`]. An answer of the wrong kind for a hook allows.
#[derive(Debug, Default)]
pub struct RecordingHooks {
    calls: Mutex<Vec<Call>>,
    observed: Mutex<Vec<(Scope, Observed)>>,
    answers: Mutex<HashMap<HookId, Answer>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl RecordingHooks {
    /// Hooks that allow everything and record.
    pub fn new() -> Self {
        Self::default()
    }

    /// From now on, answer `answer` at `hook`.
    pub fn answer(&self, hook: HookId, answer: Answer) {
        lock(&self.answers).insert(hook, answer);
    }

    /// From now on, allow at `hook` again.
    pub fn allow(&self, hook: HookId) {
        lock(&self.answers).remove(&hook);
    }

    /// The calls so far, in order.
    pub fn calls(&self) -> Vec<Call> {
        lock(&self.calls).clone()
    }

    /// The calls of one hook point so far.
    pub fn calls_of(&self, hook: HookId) -> Vec<Call> {
        lock(&self.calls)
            .iter()
            .filter(|call| call.id() == hook)
            .cloned()
            .collect()
    }

    /// The post-events so far, in order.
    pub fn observed(&self) -> Vec<Observed> {
        lock(&self.observed)
            .iter()
            .map(|(_, event)| event.clone())
            .collect()
    }

    /// Forgets the calls and post-events (the answers stay).
    pub fn clear(&self) {
        lock(&self.calls).clear();
        lock(&self.observed).clear();
    }

    fn record<M>(&self, call: Call, modify: impl FnOnce(Answer) -> Option<M>) -> Decision<M> {
        let hook = call.id();
        lock(&self.calls).push(call);
        match lock(&self.answers).get(&hook).cloned() {
            None => Decision::Allow,
            Some(Answer::Cancel) => Decision::Cancel,
            Some(answer) => modify(answer).map_or(Decision::Allow, Decision::Modify),
        }
    }
}

impl GameHooks for RecordingHooks {
    fn observes(&self) -> bool {
        true
    }

    fn observe(&self, scope: Scope, event: &Observed) {
        lock(&self.observed).push((scope, event.clone()));
    }

    fn pre_login(&self, event: &PreLogin) -> Decision<TextComponent> {
        self.record(Call::PreLogin(event.clone()), |answer| match answer {
            Answer::Reason(reason) => Some(reason),
            _ => None,
        })
    }

    fn join(&self, scope: Scope, event: &Join) -> Decision<Option<TextComponent>> {
        self.record(Call::Join(scope, event.clone()), |answer| match answer {
            Answer::Message(message) => Some(message),
            _ => None,
        })
    }

    fn quit(&self, scope: Scope, event: &Quit) -> Decision<Option<TextComponent>> {
        self.record(Call::Quit(scope, event.clone()), |answer| match answer {
            Answer::Message(message) => Some(message),
            _ => None,
        })
    }

    fn chat(&self, scope: Scope, event: &Chat) -> Decision<String> {
        self.record(Call::Chat(scope, event.clone()), |answer| match answer {
            Answer::Text(text) => Some(text),
            _ => None,
        })
    }

    fn command(&self, scope: Scope, event: &Command) -> Decision<String> {
        self.record(Call::Command(scope, event.clone()), |answer| match answer {
            Answer::Text(text) => Some(text),
            _ => None,
        })
    }

    fn block_break(&self, scope: Scope, event: &BlockBreak) -> Decision<BreakChange> {
        self.record(Call::BlockBreak(scope, *event), |answer| match answer {
            Answer::Break(change) => Some(change),
            _ => None,
        })
    }

    fn block_place(&self, scope: Scope, event: &BlockPlace) -> Decision {
        self.record(Call::BlockPlace(scope, event.clone()), |_| None)
    }

    fn interact(&self, scope: Scope, event: &Interact) -> Decision {
        self.record(Call::Interact(scope, *event), |_| None)
    }

    fn damage(&self, scope: Scope, event: &Damage) -> Decision<f32> {
        self.record(Call::Damage(scope, event.clone()), |answer| match answer {
            Answer::Amount(amount) => Some(amount),
            _ => None,
        })
    }

    fn death(&self, scope: Scope, event: &Death) -> Decision<DeathChange> {
        self.record(Call::Death(scope, event.clone()), |answer| match answer {
            Answer::Death(change) => Some(change),
            _ => None,
        })
    }

    fn drop_item(&self, scope: Scope, event: &DropItem) -> Decision {
        self.record(Call::DropItem(scope, *event), |_| None)
    }

    fn pickup_item(&self, scope: Scope, event: &PickupItem) -> Decision {
        self.record(Call::PickupItem(scope, *event), |_| None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::{ItemRef, NoHooks, PlayerRef};

    const SCOPE: Scope = Scope::level("minecraft:overworld");
    const ALEX: PlayerRef = PlayerRef {
        entity_id: 7,
        uuid: 42,
    };

    fn chat(text: &str) -> Chat {
        Chat {
            player: ALEX,
            message: text.to_owned(),
        }
    }

    #[test]
    fn no_hooks_allow_and_build_nothing() {
        let hooks: &dyn GameHooks = &NoHooks;
        assert!(!hooks.active());
        assert!(!hooks.observes());
        let decision: Decision<String> = hooks.ask(|_| unreachable!("NoHooks builds no event"));
        assert_eq!(decision, Decision::Allow);
        hooks.tell(SCOPE, || unreachable!("NoHooks builds no post-event"));
        assert_eq!(NoHooks.chat(SCOPE, &chat("hi")), Decision::Allow);
    }

    #[test]
    fn recording_logs_and_answers() {
        let hooks = RecordingHooks::new();
        assert_eq!(hooks.chat(SCOPE, &chat("a")), Decision::Allow);
        hooks.answer(HookId::Chat, Answer::Cancel);
        assert_eq!(hooks.chat(SCOPE, &chat("b")), Decision::Cancel);
        hooks.answer(HookId::Chat, Answer::Text("c".into()));
        assert_eq!(
            hooks.chat(SCOPE, &chat("b")),
            Decision::Modify("c".to_owned())
        );
        // An answer of the wrong kind allows.
        hooks.answer(HookId::Chat, Answer::Amount(1.0));
        assert_eq!(hooks.chat(SCOPE, &chat("d")), Decision::Allow);
        hooks.allow(HookId::Chat);
        assert_eq!(hooks.calls_of(HookId::Chat).len(), 4);
        assert!(hooks.calls_of(HookId::Damage).is_empty());

        let dynamic: &dyn GameHooks = &hooks;
        dynamic.tell(SCOPE, || Observed::Joined(ALEX));
        let item = ItemRef {
            item: "minecraft:stone",
            count: 1,
        };
        dynamic.tell(SCOPE, || Observed::ItemDropped {
            player: ALEX,
            item_entity: 3,
            item,
        });
        assert_eq!(hooks.observed().len(), 2);
        hooks.clear();
        assert!(hooks.calls().is_empty() && hooks.observed().is_empty());
    }

    #[test]
    fn decision_helpers() {
        assert!(Decision::<()>::Cancel.is_cancelled());
        assert!(!Decision::<()>::Allow.is_cancelled());
        assert_eq!(Decision::Modify(3).modification(), Some(3));
        assert_eq!(Decision::<i32>::Cancel.modification(), None);
        assert_eq!(HookId::BlockPlace.as_str(), "block.place");
    }
}
