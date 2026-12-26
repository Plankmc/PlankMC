//! The two stops of a start that the operator may wave through: a world that is missing from
//! the folder chosen for it, and ban lists or a white list that cannot be read. Paper goes on
//! in both cases without a word; Plank asks first at a console, and stops everywhere else.
//!
//! The answer counts for this start only and is stored nowhere. Unlike the EULA question, a
//! line typed before the question never answers it, on any system.

use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use plank_types::log_line;
use tracing::warn;

use crate::{LaunchConfig, check_admin_lists, shown, unread_lists};

/// The word that makes a new world.
const CREATE: &str = "create";
/// The word that starts with empty lists.
const CONTINUE: &str = "continue";
/// How long the input must be silent before what it held counts as dropped.
const QUIET: Duration = Duration::from_millis(300);
/// An input that never falls silent is nobody answering.
const DRAIN_LIMIT: Duration = Duration::from_secs(5);

/// The `--missing-world` command-line value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum MissingWorldFlag {
    /// Make a new world in the folder chosen for it.
    Create,
    /// Stop without asking.
    Stop,
}

/// Why a start stops when the folder chosen for the worlds is not there, or holds no world
/// while another folder of the server does. A new world may be made in it on request.
#[derive(Debug)]
pub struct MissingWorld {
    /// The folder a new world goes into.
    pub(crate) container: PathBuf,
    /// What is wrong, where the old world was seen and how to repair it.
    pub(crate) problem: String,
}

impl std::fmt::Display for MissingWorld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "stopping the server: {}. No world was created",
            self.problem
        )
    }
}

impl std::error::Error for MissingWorld {}

/// Follows the world container ([`LaunchConfig::follow_world_container`]). A missing world
/// that a new one may be made for, by `flag` or by the question at a console, is returned
/// for [`settle`] to decide once the EULA is accepted; any other refusal stays an error.
///
/// # Errors
///
/// The start stops here.
pub fn follow(
    config: &mut LaunchConfig,
    flag: Option<MissingWorldFlag>,
    console: bool,
) -> Result<Option<MissingWorld>> {
    let may_create = match flag {
        Some(MissingWorldFlag::Create) => true,
        Some(MissingWorldFlag::Stop) => false,
        None => console,
    };
    match config.follow_world_container() {
        Ok(()) => Ok(None),
        Err(error) if may_create => error.downcast::<MissingWorld>().map(Some),
        Err(error) => Err(error),
    }
}

/// Settles what keeps the server from starting: a missing world, then the lists that cannot
/// be read. Without `console` only `flag` answers, and only about the world. The new world's
/// folder is made last, when nothing else can stop the start.
///
/// `ask` shows the question and says whether the word was typed.
///
/// # Errors
///
/// The start stops: nothing was created or changed.
pub fn settle(
    config: &mut LaunchConfig,
    missing: Option<MissingWorld>,
    flag: Option<MissingWorldFlag>,
    console: bool,
    ask: &mut dyn FnMut(&str, &str) -> bool,
) -> Result<()> {
    if let Some(missing) = &missing {
        warn!("{}", missing.problem);
        if flag != Some(MissingWorldFlag::Create) {
            let question = format!(
                "Type {CREATE} to make a new world \"{}\" in {}; anything else stops the server.",
                log_line(&config.world.level_name),
                shown(&missing.container)
            );
            if !ask(CREATE, &question) {
                bail!("not confirmed at the console: nothing was created or changed");
            }
        }
    }
    let unread = unread_lists(config);
    if console && !unread.is_empty() {
        for list in &unread {
            warn!("{}", log_line(&list.reason));
        }
        let names: Vec<&str> = unread
            .iter()
            .map(|list| plank_userfiles::file_name(list.kind))
            .collect();
        let question = format!(
            "Type {CONTINUE} to start with an empty list for {}: what is in the file does not \
             count in this run, and the file is not changed; anything else stops the server.",
            names.join(", ")
        );
        if !ask(CONTINUE, &question) {
            bail!("not confirmed at the console: nothing was created or changed");
        }
        config.lists_left_out = unread.iter().map(|list| list.kind).collect();
    }
    check_admin_lists(config)?;
    if let Some(missing) = missing {
        config.start_new_world(&missing)?;
    }
    Ok(())
}

/// Shows `question` and returns whether `word` was then typed, in any case. Everything the
/// input held before the question is dropped, and nothing after the answer is read.
///
/// `read_line` gives the next line of the input, `None` at its end. It runs on a thread of
/// its own, so that lines that are already there can be told from the answer without a
/// call of the system that not every console has; `discard_typed` drops what the terminal
/// itself holds, where it can.
pub fn confirm(
    word: &str,
    question: &str,
    mut read_line: impl FnMut() -> Option<Vec<u8>> + Send + 'static,
    output: &mut dyn Write,
    discard_typed: &mut dyn FnMut(),
) -> bool {
    discard_typed();
    let (lines_in, lines) = channel();
    let (more, wanted) = channel::<()>();
    let reader = std::thread::Builder::new()
        .name("Start question reader".into())
        .spawn(move || {
            loop {
                let line = read_line();
                let ended = line.is_none();
                // The next line is read only when the one before was dropped.
                if lines_in.send(line).is_err() || ended || wanted.recv().is_err() {
                    break;
                }
            }
        });
    if reader.is_err() {
        return false;
    }
    let started = Instant::now();
    let mut ended = false;
    loop {
        match lines.recv_timeout(QUIET) {
            Ok(Some(_)) => {
                if started.elapsed() > DRAIN_LIMIT || more.send(()).is_err() {
                    return false;
                }
            }
            Ok(None) => {
                ended = true;
                break;
            }
            Err(RecvTimeoutError::Timeout) => break,
            Err(RecvTimeoutError::Disconnected) => return false,
        }
    }
    // A question that could not be shown is not answered.
    let asked = write!(output, "{question}\nAnswer: ").and_then(|()| output.flush());
    if asked.is_err() {
        return false;
    }
    let line = if ended {
        None
    } else {
        lines.recv().ok().flatten()
    };
    // Without a typed line end the next log line would run into the question.
    if !line.as_ref().is_some_and(|line| line.ends_with(b"\n")) {
        let _ = writeln!(output);
    }
    line.is_some_and(|line| {
        String::from_utf8_lossy(&line)
            .trim()
            .eq_ignore_ascii_case(word)
    })
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, Sender};

    use super::*;

    /// An input fed through a channel; `None` once the sender is gone.
    fn input(lines: Receiver<&'static str>) -> impl FnMut() -> Option<Vec<u8>> + Send + 'static {
        move || lines.recv().ok().map(|line| line.as_bytes().to_vec())
    }

    /// Types `answer` when the question is shown.
    struct Screen {
        shown: Vec<u8>,
        typist: Option<Sender<&'static str>>,
        answer: Option<&'static str>,
    }

    impl Write for Screen {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.shown.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            match (&self.typist, self.answer) {
                (Some(typist), Some(answer)) => typist.send(answer).expect("typed"),
                // The end of the input.
                _ => self.typist = None,
            }
            Ok(())
        }
    }

    /// Asks with `before` already waiting and `answer` typed at the question.
    fn asked(before: &[&'static str], answer: Option<&'static str>) -> (bool, String) {
        let (typist, lines) = channel();
        for line in before {
            typist.send(*line).expect("typed");
        }
        let mut screen = Screen {
            shown: Vec::new(),
            typist: Some(typist),
            answer,
        };
        let yes = confirm(CREATE, "Q", input(lines), &mut screen, &mut || {});
        (yes, String::from_utf8(screen.shown).expect("text"))
    }

    #[test]
    fn only_the_word_typed_at_the_question_counts() {
        for answer in ["create\n", " CREATE \r\n"] {
            assert_eq!(asked(&[], Some(answer)), (true, "Q\nAnswer: ".into()));
        }
        for answer in ["\n", "yes\n", "create it\n", "continue\n"] {
            assert!(!asked(&[], Some(answer)).0, "{answer:?}");
        }
        assert_eq!(asked(&[], None), (false, "Q\nAnswer: \n".into()));
    }

    #[test]
    fn what_was_typed_before_the_question_is_dropped() {
        assert!(!asked(&["create\n", "create\n"], Some("\n")).0);
        assert!(asked(&["no\n"], Some("create\n")).0);
    }

    #[test]
    fn the_line_after_the_answer_is_left_to_be_read() {
        let (typist, lines) = channel();
        let (left, after) = channel();
        let mut read = input(lines);
        let mut screen = Screen {
            shown: Vec::new(),
            typist: Some(typist.clone()),
            answer: Some("create\n"),
        };
        let counted = move || {
            let line = read();
            left.send(line.clone()).expect("counted");
            line
        };
        assert!(confirm(CREATE, "Q", counted, &mut screen, &mut || {}));
        typist.send("say hello\n").expect("typed");
        assert_eq!(after.recv(), Ok(Some(b"create\n".to_vec())));
        // The reader ends without taking the next line, and drops its end.
        assert!(after.recv().is_err());
    }

    #[test]
    fn a_flag_or_a_console_decides_whether_a_missing_world_may_be_made() {
        let dir = tempfile::tempdir().expect("folder");
        std::fs::write(
            dir.path().join("bukkit.yml"),
            "settings:\n  world-container: worlds\n",
        )
        .expect("file");
        let follow_with = |flag, console| {
            let mut config = LaunchConfig::load(dir.path()).expect("configuration");
            follow(&mut config, flag, console).map(|missing| missing.is_some())
        };
        assert!(follow_with(None, true).expect("asked"));
        assert!(follow_with(Some(MissingWorldFlag::Create), false).expect("option"));
        for (flag, console) in [
            (None, false),
            (Some(MissingWorldFlag::Stop), true),
            (Some(MissingWorldFlag::Stop), false),
        ] {
            let error = follow_with(flag, console).expect_err("stops").to_string();
            assert!(error.ends_with("No world was created"), "{error}");
        }
        assert!(!dir.path().join("worlds").exists());
    }
}
