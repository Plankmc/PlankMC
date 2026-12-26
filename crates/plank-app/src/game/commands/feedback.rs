//! Feedback delivery (M6 D7): vanilla's rules for what a command reports, in one place.
//!
//! [`plan_feedback`] is pure: it turns one [`Feedback`] of a source into [`Delivery`]s
//! following `CommandSourceStack.sendSuccess` / `broadcastToAdmins` / `sendFailure` and the
//! sender rules of `CommandSource` (research `arguments-commands.md` §1.3, §1.5):
//!
//! * success reaches the sender if it accepts success (players only while the game rule
//!   `send_command_feedback` is on; console and RCON always) and the source is not silent;
//! * a broadcast success is wrapped as grey italic `chat.type.admin` (`[Name: message]`) and,
//!   if the sender informs admins (players always, console with `broadcast-console-to-ops`,
//!   RCON with `broadcast-rcon-to-ops`), sent to every online op except the sender while
//!   `send_command_feedback` is on, and logged as `System chat: ...` while
//!   `log_admin_commands` is on unless the sender is the console itself;
//! * failures reach senders that accept failures, wrapped red (`empty().append(msg)` red);
//! * system messages go to one player regardless of the source.
//!
//! `ServerState::deliver` applies the deliveries: players get `system_chat` (when their chat
//! visibility accepts system messages, like `ServerPlayer.sendSystemMessage`), the console
//! logs `System chat: <English text>`, RCON appends the English text to its response.

use bytes::Bytes;
use plank_ports::ConnectionId;
use plank_protocol::encode_packet;
use plank_protocol::packets::play::SystemChat;
use plank_types::text::{
    Content, NamedColor, ObjectContent, ObjectInfo, TextColor, TranslationArg,
};
use plank_types::{Identifier, ProfileBody, TextComponent, log_line};
use tracing::{info, warn};

use super::{CommandBlockTarget, CommandSource, Feedback, Sender};
use crate::game::ServerState;

/// The settings and game rules feedback delivery depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // four independent switches
pub struct FeedbackRules {
    /// Game rule `send_command_feedback` of the source's level.
    pub send_command_feedback: bool,
    /// Game rule `log_admin_commands` of the source's level.
    pub log_admin_commands: bool,
    /// Game rule `command_block_output` of the source's level: a command block source
    /// informs the admins.
    pub command_block_output: bool,
    /// `broadcast-console-to-ops`.
    pub broadcast_console_to_ops: bool,
    /// `broadcast-rcon-to-ops`.
    pub broadcast_rcon_to_ops: bool,
}

impl Default for FeedbackRules {
    /// Vanilla's defaults: everything on.
    fn default() -> Self {
        Self {
            send_command_feedback: true,
            log_admin_commands: true,
            command_block_output: true,
            broadcast_console_to_ops: true,
            broadcast_rcon_to_ops: true,
        }
    }
}

/// One message to one receiver.
#[derive(Debug, Clone, PartialEq)]
pub enum Delivery {
    /// `system_chat` to a player.
    Player(ConnectionId, TextComponent),
    /// The server's `sendSystemMessage`: logs `System chat: <text>`.
    Console(TextComponent),
    /// Appended to an RCON response.
    Rcon(TextComponent),
    /// Captured into a command block's `LastOutput` (with the `[HH:mm:ss] ` stamp the
    /// delivery applies).
    CommandBlockOutput {
        /// The block or cart.
        target: CommandBlockTarget,
        /// The message.
        message: TextComponent,
    },
}

/// Where a sender's own messages go (`CommandSource.sendSystemMessage`).
fn to_sender(sender: Sender, message: TextComponent) -> Option<Delivery> {
    match sender {
        Sender::Player(connection) => Some(Delivery::Player(connection, message)),
        Sender::Console => Some(Delivery::Console(message)),
        Sender::Rcon(_) => Some(Delivery::Rcon(message)),
        Sender::Null => None,
        // The block source drops the message unless the output is tracked.
        Sender::CommandBlock {
            target,
            track_output,
        } => track_output.then_some(Delivery::CommandBlockOutput { target, message }),
    }
}

/// `CommandSource.acceptsSuccess()`.
fn accepts_success(sender: Sender, rules: FeedbackRules) -> bool {
    match sender {
        Sender::Player(_) | Sender::CommandBlock { .. } => rules.send_command_feedback,
        Sender::Console | Sender::Rcon(_) => true,
        Sender::Null => false,
    }
}

/// `CommandSource.acceptsFailure()`.
fn accepts_failure(sender: Sender) -> bool {
    match sender {
        Sender::Null => false,
        // A block source accepts failures only while the output is tracked.
        Sender::CommandBlock { track_output, .. } => track_output,
        _ => true,
    }
}

/// `CommandSource.shouldInformAdmins()`.
fn informs_admins(sender: Sender, rules: FeedbackRules) -> bool {
    match sender {
        Sender::Player(_) => true,
        Sender::Console => rules.broadcast_console_to_ops,
        Sender::Rcon(_) => rules.broadcast_rcon_to_ops,
        // Untracked output hands the command a null feedback source (`createSource`
        // returns null), which informs no admins; tracked, the block source does while
        // `command_block_output` is on.
        Sender::CommandBlock { track_output, .. } => track_output && rules.command_block_output,
        Sender::Null => false,
    }
}

/// The grey italic `[Name: message]` ops see (`chat.type.admin`).
pub fn admin_broadcast(display_name: &TextComponent, message: TextComponent) -> TextComponent {
    let mut broadcast =
        TextComponent::translatable("chat.type.admin", vec![display_name.clone(), message])
            .color(TextColor::Named(NamedColor::Gray));
    broadcast.style.italic = Some(true);
    broadcast
}

/// `Component.empty().append(message).withStyle(RED)`: how `sendFailure` styles a failure.
pub fn red_failure(message: TextComponent) -> TextComponent {
    TextComponent::text("")
        .append(message)
        .color(TextColor::Named(NamedColor::Red))
}

/// The deliveries of one feedback item from `source` (see the module docs). `online_ops`
/// lists the connections of every online op.
pub fn plan_feedback(
    source: &CommandSource,
    feedback: Feedback,
    rules: FeedbackRules,
    online_ops: &[ConnectionId],
) -> Vec<Delivery> {
    let mut out = Vec::new();
    match feedback {
        Feedback::Success { message, broadcast } => {
            let to_self = accepts_success(source.sender, rules) && !source.silent;
            let to_admins = broadcast && informs_admins(source.sender, rules) && !source.silent;
            if to_admins {
                if to_self {
                    out.extend(to_sender(source.sender, message.clone()));
                }
                let broadcast = admin_broadcast(&source.display_name, message);
                if rules.send_command_feedback {
                    for &op in online_ops {
                        if source.sender != Sender::Player(op) {
                            out.push(Delivery::Player(op, broadcast.clone()));
                        }
                    }
                }
                if source.sender != Sender::Console && rules.log_admin_commands {
                    out.push(Delivery::Console(broadcast));
                }
            } else if to_self {
                out.extend(to_sender(source.sender, message));
            }
        }
        Feedback::Failure(message) => {
            out.extend(plan_raw_failure(source, red_failure(message)));
        }
        Feedback::System { to, message } => out.push(Delivery::Player(to, message)),
    }
    out
}

/// A failure sent as is, without the red wrapping (Paper's `sendFailure(message, false)`, used
/// for the merged parse error).
pub fn plan_raw_failure(source: &CommandSource, message: TextComponent) -> Option<Delivery> {
    if accepts_failure(source.sender) && !source.silent {
        to_sender(source.sender, message)
    } else {
        None
    }
}

/// Renders a component as plain English text, like vanilla's `Component.getString()` with the
/// server's `en_us` table: literal text as is, translatable text from [`plank_data::lang`]
/// (the fallback, then the key itself when unknown) with its arguments rendered recursively,
/// then the children. Styles are dropped. Paper's bound on what each translated component
/// adds applies ([`TRANSLATION_PIECES`]), and the work spent inside translations is bounded
/// too ([`TRANSLATION_WORK`]).
pub fn render_english(component: &TextComponent) -> String {
    let mut plain = Bounded {
        out: String::new(),
        pieces: Vec::new(),
        work: TRANSLATION_WORK,
    };
    // Only a translation bounds the text, and it takes its own overflow.
    let _ = plain.component(component);
    plain.out
}

/// Renders a translation argument as plain English text: a component like
/// [`render_english`], a number like Java's `String.valueOf`.
pub fn render_arg(arg: &TranslationArg) -> String {
    match arg {
        TranslationArg::Component(component) => render_english(component),
        TranslationArg::Byte(v) => v.to_string(),
        TranslationArg::Short(v) => v.to_string(),
        TranslationArg::Int(v) => v.to_string(),
        TranslationArg::Long(v) => v.to_string(),
        TranslationArg::Float(v) => plank_brigadier::java::format_float(*v),
        TranslationArg::Double(v) => plank_brigadier::java::format_double(*v),
    }
}

/// The pieces of text one translated component passes on in Paper's `getString` before the
/// rest of it reads `...` (`TranslatableContents.visit`, the same in both versions).
const TRANSLATION_PIECES: u32 = 33;

/// The work one rendering spends inside translations, in components visited and template
/// bytes taken apart, before what is left of them reads `...`. Arguments without text add no
/// piece, so the pieces alone do not bound it.
const TRANSLATION_WORK: usize = 1 << 22;

/// An identifier as a sprite's text names it (`AtlasSprite.toShortName`).
fn short_name(id: &Identifier) -> String {
    if id.namespace() == "minecraft" {
        id.path().to_owned()
    } else {
        id.to_string()
    }
}

/// A translation has passed on as many pieces, or cost as much work, as it may.
struct Full;

/// Plain text in the making, with the pieces counted by each translation being written.
struct Bounded {
    out: String,
    pieces: Vec<u32>,
    /// What is left of [`TRANSLATION_WORK`].
    work: usize,
}

impl Bounded {
    /// One piece of text, counted from the innermost translation outwards.
    fn piece(&mut self, text: &str) -> Result<(), Full> {
        for count in self.pieces.iter_mut().rev() {
            if *count >= TRANSLATION_PIECES {
                return Err(Full);
            }
            *count += 1;
        }
        self.out.push_str(text);
        Ok(())
    }

    /// Takes `cost` from the work left, inside a translation only: the rest of a component
    /// is walked once.
    fn spend(&mut self, cost: usize) -> Result<(), Full> {
        if self.pieces.is_empty() {
            return Ok(());
        }
        self.work = self.work.checked_sub(cost).ok_or(Full)?;
        Ok(())
    }

    /// One piece of text, if it has any.
    fn text(&mut self, text: &str) -> Result<(), Full> {
        if text.is_empty() {
            return Ok(());
        }
        self.piece(text)
    }

    /// `ObjectContents.visit`: the fallback like any component, else the object's own text.
    fn object(&mut self, object: &ObjectContent) -> Result<(), Full> {
        if let Some(fallback) = &object.fallback {
            return self.component(fallback);
        }
        // The text is built from the object's strings, so their length is work.
        match &object.info {
            ObjectInfo::Atlas { atlas, sprite } => {
                self.spend(atlas.path().len() + sprite.path().len())?;
                let sprite = short_name(sprite);
                if *atlas == ObjectInfo::default_atlas() {
                    self.piece(&format!("[{sprite}]"))
                } else {
                    self.piece(&format!("[{sprite}@{}]", short_name(atlas)))
                }
            }
            ObjectInfo::Player { player, .. } => {
                let name = match &player.body {
                    ProfileBody::Complete(profile) => Some(&profile.name),
                    ProfileBody::Partial { name, .. } => name.as_ref(),
                };
                let Some(name) = name else {
                    return self.piece("[unknown player head]");
                };
                self.spend(name.len())?;
                self.piece(&format!("[{name} head]"))
            }
        }
    }

    /// The content, then the children. Empty content is no piece. Every kind of content
    /// costs constant work beyond what it spends and the pieces it passes on.
    fn component(&mut self, component: &TextComponent) -> Result<(), Full> {
        self.spend(1)?;
        match &component.content {
            Content::Text(text) => self.text(text)?,
            Content::Translatable {
                key,
                args,
                fallback,
            } => {
                let template = plank_data::lang::get(key)
                    .or(fallback.as_deref())
                    .unwrap_or(key);
                self.pieces.push(0);
                let whole = self
                    .spend(template.len())
                    .and_then(|()| self.translation(template, args));
                self.pieces.pop();
                if whole.is_err() {
                    self.piece("...")?;
                }
            }
            Content::Keybind(key) => self.text(key)?,
            Content::Selector { pattern, .. } => self.text(pattern)?,
            // Written once resolved, which leaves literal text.
            Content::Score { .. } | Content::Nbt(_) => {}
            Content::Object(object) => self.object(object)?,
        }
        component
            .extra
            .iter()
            .try_for_each(|child| self.component(child))
    }

    /// The literal parts and arguments of `template`, or the template itself when it does
    /// not decompose.
    fn translation(&mut self, template: &str, args: &[TranslationArg]) -> Result<(), Full> {
        let Some(parts) = plank_data::lang::decompose(template, args.len()) else {
            return self.piece(template);
        };
        parts.into_iter().try_for_each(|part| match part {
            plank_data::lang::Part::Text(text) => self.piece(text),
            plank_data::lang::Part::Arg(index) => match &args[index] {
                TranslationArg::Component(component) => self.component(component),
                other => self.piece(&render_arg(other)),
            },
        })
    }
}

impl ServerState {
    /// The feedback rules of the overworld and the server settings.
    pub(crate) fn feedback_rules(&self) -> FeedbackRules {
        FeedbackRules {
            send_command_feedback: self.game_rule_send_command_feedback(),
            log_admin_commands: self.game_rule_log_admin_commands(),
            command_block_output: self.game_rule_bool("command_block_output"),
            broadcast_console_to_ops: self.settings.broadcast_console_to_ops,
            broadcast_rcon_to_ops: self.settings.broadcast_rcon_to_ops,
        }
    }

    /// Game rule `send_command_feedback`.
    fn game_rule_send_command_feedback(&self) -> bool {
        self.game_rule_bool("send_command_feedback")
    }

    /// Game rule `log_admin_commands`.
    fn game_rule_log_admin_commands(&self) -> bool {
        self.game_rule_bool("log_admin_commands")
    }

    /// The connections of every online op.
    pub(crate) fn online_ops(&self) -> Vec<ConnectionId> {
        let mut ops: Vec<ConnectionId> = self
            .players
            .iter()
            .filter(|(_, player)| self.is_op(player.uuid()))
            .map(|(connection, _)| *connection)
            .collect();
        ops.sort_unstable();
        ops
    }

    /// Delivers one feedback item of `source`; RCON text is appended to `rcon`.
    pub(crate) fn deliver_feedback(
        &mut self,
        source: &CommandSource,
        feedback: Feedback,
        rcon: &mut String,
    ) {
        let rules = self.feedback_rules();
        let ops = if matches!(
            feedback,
            Feedback::Success {
                broadcast: true,
                ..
            }
        ) {
            self.online_ops()
        } else {
            Vec::new()
        };
        for delivery in plan_feedback(source, feedback, rules, &ops) {
            self.deliver(delivery, rcon);
        }
    }

    /// Applies one delivery.
    pub(crate) fn deliver(&mut self, delivery: Delivery, rcon: &mut String) {
        match delivery {
            Delivery::Player(connection, content) => {
                let Some(player) = self.players.get_mut(&connection) else {
                    return;
                };
                if !player.chat().accepts_system_messages() {
                    return;
                }
                match encode_packet(&SystemChat {
                    content,
                    overlay: false,
                }) {
                    Ok(bytes) => player.send_bytes(&Bytes::from(bytes)),
                    Err(e) => warn!("failed to encode command feedback: {e}"),
                }
            }
            Delivery::Console(message) => {
                info!("System chat: {}", log_line(&render_english(&message)));
            }
            Delivery::Rcon(message) => rcon.push_str(&render_english(&message)),
            Delivery::CommandBlockOutput { target, message } => {
                self.capture_command_block_output(target, message);
            }
        }
    }

    /// `CloseableCommandBlockSource.sendSystemMessage`: the message, stamped with the
    /// local time as `[HH:mm:ss] `, becomes the block's (or cart's) `LastOutput`, and the
    /// block is sent again (`onUpdated`).
    fn capture_command_block_output(&mut self, target: CommandBlockTarget, message: TextComponent) {
        use plank_game::world::BlockWorld as _;

        let stamped = TextComponent::text(format!("[{}] ", command_block_time())).append(message);
        let Ok(tag) =
            plank_items::components::text::encode_component(&plank_items::ops::NbtOps, &stamped)
        else {
            return;
        };
        let mut world = self.level_blocks();
        match target {
            CommandBlockTarget::Block(pos) => {
                plank_game::blocks::command_block::with_fields(&mut world, pos, |fields| {
                    fields.last_output = Some(tag);
                });
                world.block_changed(pos);
            }
            CommandBlockTarget::Entity(id) => {
                plank_game::entity::vehicle::command_minecart::set_last_output(
                    &mut world,
                    id,
                    Some(tag),
                );
            }
        }
    }
}

/// The local time as `HH:mm:ss` (the stamp of a command block's output).
fn command_block_time() -> String {
    jiff::Zoned::now().strftime("%H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    use plank_ports::LevelId;
    use plank_types::Vec3;

    use super::*;
    use crate::game::commands::PermissionSet;

    fn player(connection: ConnectionId) -> CommandSource {
        CommandSource::player(
            connection,
            "Alex",
            TextComponent::text("Alex"),
            Vec3::new(0.0, 0.0, 0.0),
            (0.0, 0.0),
            LevelId::OVERWORLD,
            PermissionSet::OWNER,
        )
    }

    fn console() -> CommandSource {
        CommandSource::console(LevelId::OVERWORLD, Vec3::new(0.0, 0.0, 0.0))
    }

    fn success(text: &str, broadcast: bool) -> Feedback {
        Feedback::Success {
            message: TextComponent::text(text),
            broadcast,
        }
    }

    fn admin(name: &str, text: &str) -> TextComponent {
        admin_broadcast(&TextComponent::text(name), TextComponent::text(text))
    }

    #[test]
    fn success_goes_to_the_sender_only_unless_broadcast() {
        let rules = FeedbackRules::default();
        let plan = plan_feedback(&player(1), success("hi", false), rules, &[1, 2]);
        assert_eq!(plan, vec![Delivery::Player(1, TextComponent::text("hi"))]);
    }

    #[test]
    fn broadcasts_reach_other_ops_and_the_log() {
        plank_mojang::testing::install_lang().expect("official server jar");
        let rules = FeedbackRules::default();
        let plan = plan_feedback(&player(1), success("done", true), rules, &[1, 2, 3]);
        assert_eq!(
            plan,
            vec![
                Delivery::Player(1, TextComponent::text("done")),
                Delivery::Player(2, admin("Alex", "done")),
                Delivery::Player(3, admin("Alex", "done")),
                Delivery::Console(admin("Alex", "done")),
            ]
        );
        assert_eq!(render_english(&admin("Alex", "done")), "[Alex: done]");
        let broadcast = admin("Alex", "done");
        assert_eq!(broadcast.style.italic, Some(true));
        assert_eq!(
            broadcast.style.color,
            Some(TextColor::Named(NamedColor::Gray))
        );
    }

    #[test]
    fn send_command_feedback_off_silences_players_but_not_the_log() {
        let rules = FeedbackRules {
            send_command_feedback: false,
            ..FeedbackRules::default()
        };
        let plan = plan_feedback(&player(1), success("done", true), rules, &[1, 2]);
        assert_eq!(plan, vec![Delivery::Console(admin("Alex", "done"))]);
        // The console still accepts its own success.
        let plan = plan_feedback(&console(), success("done", false), rules, &[2]);
        assert_eq!(plan, vec![Delivery::Console(TextComponent::text("done"))]);
    }

    #[test]
    fn the_console_never_logs_its_own_broadcast() {
        let rules = FeedbackRules::default();
        let plan = plan_feedback(&console(), success("Stopping", true), rules, &[2]);
        assert_eq!(
            plan,
            vec![
                Delivery::Console(TextComponent::text("Stopping")),
                Delivery::Player(2, admin("Server", "Stopping")),
            ]
        );
        let quiet = FeedbackRules {
            broadcast_console_to_ops: false,
            ..rules
        };
        let plan = plan_feedback(&console(), success("Stopping", true), quiet, &[2]);
        assert_eq!(
            plan,
            vec![Delivery::Console(TextComponent::text("Stopping"))]
        );
    }

    #[test]
    fn rcon_collects_and_logs_admin_broadcasts() {
        let rules = FeedbackRules::default();
        let source = CommandSource::rcon(7, LevelId::OVERWORLD, Vec3::new(0.0, 0.0, 0.0));
        let plan = plan_feedback(&source, success("Saved", true), rules, &[]);
        assert_eq!(
            plan,
            vec![
                Delivery::Rcon(TextComponent::text("Saved")),
                Delivery::Console(admin("Rcon", "Saved")),
            ]
        );
        let no_log = FeedbackRules {
            log_admin_commands: false,
            broadcast_rcon_to_ops: false,
            ..rules
        };
        let plan = plan_feedback(&source, success("Saved", true), no_log, &[4]);
        assert_eq!(plan, vec![Delivery::Rcon(TextComponent::text("Saved"))]);
    }

    #[test]
    fn failures_are_red_and_silent_sources_get_nothing() {
        let rules = FeedbackRules::default();
        let plan = plan_feedback(
            &player(1),
            Feedback::Failure(TextComponent::text("no")),
            rules,
            &[],
        );
        let red = red_failure(TextComponent::text("no"));
        assert_eq!(plan, vec![Delivery::Player(1, red.clone())]);
        assert_eq!(red.style.color, Some(TextColor::Named(NamedColor::Red)));
        let mut silent = player(1);
        silent.silent = true;
        assert!(plan_feedback(&silent, success("x", true), rules, &[2]).is_empty());
        assert!(
            plan_feedback(
                &silent,
                Feedback::Failure(TextComponent::text("x")),
                rules,
                &[]
            )
            .is_empty()
        );
        let mut null = console();
        null.sender = Sender::Null;
        assert!(plan_feedback(&null, success("x", true), rules, &[2]).is_empty());
    }

    fn command_block(track_output: bool) -> CommandSource {
        let pos = plank_types::BlockPos::new(1, 64, 2);
        CommandSource {
            sender: Sender::CommandBlock {
                target: CommandBlockTarget::Block(pos),
                track_output,
            },
            ..console()
        }
    }

    #[test]
    fn command_block_captures_and_broadcasts_like_paper() {
        let rules = FeedbackRules::default();
        let capture = |text: &str| Delivery::CommandBlockOutput {
            target: CommandBlockTarget::Block(plank_types::BlockPos::new(1, 64, 2)),
            message: TextComponent::text(text),
        };
        // Tracked: success is captured and (broadcast) also reaches the ops and the log.
        let plan = plan_feedback(&command_block(true), success("done", true), rules, &[2]);
        assert_eq!(
            plan,
            vec![
                capture("done"),
                Delivery::Player(2, admin("Server", "done")),
                Delivery::Console(admin("Server", "done")),
            ]
        );
        // Untracked: the official server hands the command a null feedback source
        // (`createSource` is null while tracking is off), so a broadcast success reaches
        // neither the block nor the admins nor the log.
        let plan = plan_feedback(&command_block(false), success("done", true), rules, &[2]);
        assert!(plan.is_empty(), "untracked broadcast: {plan:?}");
        // `command_block_output` off: captured, but the admins hear nothing.
        let quiet = FeedbackRules {
            command_block_output: false,
            ..rules
        };
        let plan = plan_feedback(&command_block(true), success("done", true), quiet, &[2]);
        assert_eq!(plan, vec![capture("done")]);
        // Failures are red and captured only while tracked.
        let plan = plan_feedback(
            &command_block(true),
            Feedback::Failure(TextComponent::text("bad")),
            rules,
            &[],
        );
        assert_eq!(
            plan,
            vec![Delivery::CommandBlockOutput {
                target: CommandBlockTarget::Block(plank_types::BlockPos::new(1, 64, 2)),
                message: red_failure(TextComponent::text("bad")),
            }]
        );
        let plan = plan_feedback(
            &command_block(false),
            Feedback::Failure(TextComponent::text("bad")),
            rules,
            &[],
        );
        assert!(plan.is_empty());
        // `send_command_feedback` off: success is not captured (and no op hears it), the
        // log still does; failures still are.
        let no_feedback = FeedbackRules {
            send_command_feedback: false,
            ..rules
        };
        let plan = plan_feedback(
            &command_block(true),
            success("done", true),
            no_feedback,
            &[2],
        );
        assert_eq!(plan, vec![Delivery::Console(admin("Server", "done"))]);
    }

    #[test]
    fn system_messages_ignore_the_source() {
        let mut silent = console();
        silent.silent = true;
        let plan = plan_feedback(
            &silent,
            Feedback::System {
                to: 5,
                message: TextComponent::text("mode"),
            },
            FeedbackRules::default(),
            &[],
        );
        assert_eq!(plan, vec![Delivery::Player(5, TextComponent::text("mode"))]);
    }

    #[test]
    fn english_rendering() {
        plank_mojang::testing::install_lang().expect("official server jar");
        let list = TextComponent::translatable(
            "commands.list.players",
            vec![
                TextComponent::text("2"),
                TextComponent::text("20"),
                TextComponent::text("A").append(TextComponent::text(", ")),
            ],
        );
        assert_eq!(
            render_english(&list),
            "There are 2 of a max of 20 players online: A, "
        );
        let unknown = TextComponent::translatable("no.such.key", vec![]);
        assert_eq!(render_english(&unknown), "no.such.key");
    }

    /// `levels` translations, each of which names its one argument ten times, around `leaf`.
    /// The keys are unknown, so each is its own template.
    fn nested(levels: usize, leaf: &str) -> TextComponent {
        (0..levels).fold(TextComponent::text(leaf.to_owned()), |inner, _| {
            TextComponent::translatable("%1$s".repeat(10), vec![inner])
        })
    }

    #[test]
    fn repeated_translation_arguments_are_cut_short() {
        // Without a limit: 300 000 characters.
        let text = render_english(&nested(5, "abc"));
        assert!(text.len() < 500, "{} characters", text.len());
        assert!(text.ends_with("..."), "{text}");
    }

    /// Arguments without any text add no piece, yet the work stays bounded.
    #[test]
    fn repeated_empty_arguments_take_bounded_work() {
        let started = std::time::Instant::now();
        let text = render_english(&nested(12, ""));
        assert!(text.ends_with("..."), "{text}");
        assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
    }

    /// An inline sprite of `minecraft:item/stick` with `fallback`.
    fn sprite(fallback: Option<TextComponent>) -> TextComponent {
        let mut component = TextComponent::text("");
        component.content = Content::Object(Box::new(ObjectContent {
            info: ObjectInfo::Atlas {
                atlas: ObjectInfo::default_atlas(),
                sprite: plank_types::Identifier::minecraft("item/stick").unwrap(),
            },
            fallback: fallback.map(Box::new),
        }));
        component
    }

    /// A sprite's fallback costs work like any component, however little of it shows.
    #[test]
    fn a_large_fallback_without_text_takes_bounded_work() {
        let mut fallback = TextComponent::text("");
        fallback.extra = vec![TextComponent::text(""); 5000];
        let leaf = sprite(Some(fallback));
        let repeated = (0..8).fold(leaf, |inner, _| {
            TextComponent::translatable("%1$s".repeat(10), vec![inner])
        });
        let started = std::time::Instant::now();
        let text = render_english(&repeated);
        assert!(text.ends_with("..."), "{text}");
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }

    /// `ObjectContents.visit`: the fallback like any component, else the sprite's own text.
    #[test]
    fn a_sprite_reads_as_its_fallback_or_its_name() {
        plank_mojang::testing::install_lang().expect("official server jar");
        let pig = TextComponent::translatable("entity.minecraft.pig", vec![]);
        assert_eq!(render_english(&sprite(Some(pig))), "Pig");
        assert_eq!(render_english(&sprite(None)), "[item/stick]");
    }
}
