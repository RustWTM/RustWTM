//! Marks beside program names in the process list: 32-bit, unsigned, signed
//! by nobody this PC trusts, and changed after signing.
//!
//! Signatures are checked offline on one background thread at the lowest
//! priority, as the whole file has to be read and hashed: a second of work for
//! a large program. So they are checked only while the process list is open,
//! and a program that keeps starting waits longer between checks. Each new
//! process still has its file checked again: nothing cheaper proves that it is
//! unchanged (its times can be set back, and writes through a mapping leave no
//! trace in the change journal).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText, Ui};
use wtm_sys::modules::FileTrust;

use crate::backend::Data;

/// Results per image path of the running programs.
pub type Trust = HashMap<String, FileTrust>;

/// How long the process list may be away before checking stops, in ms.
const WANTED_FOR_MS: u64 = 5_000;
/// A program is checked again at most after this many times what its last
/// check took, so one that keeps starting costs about 1 % of a core ...
const REST: u32 = 100;
/// ... but never later than this.
const LONGEST_REST: Duration = Duration::from_secs(120);

/// A program, what its signature says, and how long finding out took.
type Checked = (String, FileTrust, Duration);

/// Finds programs that newly run and has their files checked.
///
/// The checking thread runs only when nothing else wants the processor, so it
/// must never hold a lock the window waits for: on a busy PC it could be
/// stopped while holding it. It sends results and shares nothing but `stop`.
#[derive(Default)]
pub struct Checker {
    /// Processes seen at the last look. Not their paths: a file may be
    /// replaced while another copy of it still runs.
    seen: HashSet<(u32, i64)>,
    /// Programs of new processes whose files have not been checked since.
    owed: HashSet<String>,
    /// Handed to the running thread, without a result so far.
    checking: HashSet<String>,
    /// When a program that was checked may be checked again.
    rests: HashMap<String, Instant>,
    /// The results of the running thread; closed when it is done.
    results: Option<Receiver<Checked>>,
    stop: Arc<AtomicBool>,
}

impl Checker {
    /// Call after each sample. Starts at most one thread at a time.
    pub fn refresh(&mut self, data: &Mutex<Data>) {
        let pending = {
            let mut data = data.lock().unwrap_or_else(PoisonError::into_inner);
            let shown = data.mark_programs
                && wtm_core::hardware::unix_ms()
                    .saturating_sub(data.marks_wanted_ms.load(Ordering::Relaxed))
                    < WANTED_FOR_MS;
            self.stop.store(!shown, Ordering::Relaxed);
            let now = Instant::now();
            self.collect(&mut data, now);
            if data.mark_programs && !shown {
                return;
            }
            self.notice(&mut data);
            if self.results.is_some() {
                return;
            }
            self.pending(now)
        };
        if pending.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let stop = self.stop.clone();
        let paths = pending.clone();
        let started = std::thread::Builder::new()
            .name("signatures".into())
            .spawn(move || {
                let _ = wtm_core::control::enter_background_mode();
                check(
                    paths,
                    &stop,
                    wtm_sys::volumes::stays_on_fixed_drives,
                    wtm_sys::modules::file_trust,
                    &tx,
                );
            });
        // Without a thread they stay owed: tried again with the next sample.
        if started.is_ok() {
            self.hand_over(pending, rx);
        }
    }

    fn hand_over(&mut self, pending: Vec<String>, results: Receiver<Checked>) {
        for path in &pending {
            self.owed.remove(path);
        }
        self.checking = pending.into_iter().collect();
        self.results = Some(results);
    }

    /// Takes over the results that are ready.
    fn collect(&mut self, data: &mut Data, now: Instant) {
        let Some(results) = &self.results else { return };
        loop {
            match results.try_recv() {
                Ok((path, trust, took)) => {
                    self.checking.remove(&path);
                    let rest = (took * REST).min(LONGEST_REST);
                    self.rests.insert(path.clone(), now + rest);
                    data.trust.insert(path.clone(), trust);
                    // Its file may be newer than the one just checked.
                    if self.owed.contains(&path) {
                        withdraw(&mut data.trust, &path);
                    }
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        self.results = None;
        // Stopped before it got to these.
        self.owed.extend(self.checking.drain());
    }

    /// Notes the programs of the processes that started since the last look.
    fn notice(&mut self, data: &mut Data) {
        if !data.mark_programs {
            self.seen.clear();
            self.owed.clear();
            data.trust.clear();
            return;
        }
        let Data {
            image_paths, trust, ..
        } = data;
        let known: HashSet<&String> = image_paths
            .iter()
            .filter(|(key, _)| self.seen.contains(*key))
            .map(|(_, path)| path)
            .collect();
        for (key, path) in image_paths.iter() {
            if !path.is_empty() && !self.seen.contains(key) {
                self.owed.insert(path.clone());
                if self.rests.contains_key(path) {
                    withdraw(trust, path);
                }
            }
        }
        // A result holds for the processes it was found for. Once they have
        // all ended it is forgotten, unless the program has to rest: a warning
        // then stays until the next check.
        trust.retain(|path, _| known.contains(path) || self.rests.contains_key(path));
        let running: HashSet<&String> = image_paths.values().collect();
        self.owed.retain(|path| running.contains(path));
        self.seen = image_paths.keys().copied().collect();
    }

    /// The owed programs that need not wait.
    fn pending(&mut self, now: Instant) -> Vec<String> {
        self.rests.retain(|_, until| *until > now);
        let mut pending: Vec<_> = self
            .owed
            .iter()
            .filter(|path| !self.rests.contains_key(*path))
            .cloned()
            .collect();
        pending.sort_unstable();
        pending
    }
}

/// A process started whose own check is still owed: a good result no longer
/// speaks for the program. A warning stays, as the safer of the two.
fn withdraw(trust: &mut Trust, path: &str) {
    if let Some(known @ (FileTrust::Signed | FileTrust::Unknown)) = trust.get_mut(path) {
        *known = FileTrust::Unchecked;
    }
}

/// `local` is asked before a file is touched: opening one on a network or
/// removable drive can stall, and a server named in the path would be sent
/// this account's sign-in. Such files get [`FileTrust::Unknown`].
fn check(
    paths: Vec<String>,
    stop: &AtomicBool,
    local: impl Fn(&str) -> bool,
    trust: impl Fn(&str) -> FileTrust,
    results: &Sender<Checked>,
) {
    for path in paths {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let start = Instant::now();
        let found = if local(&path) {
            trust(&path)
        } else {
            FileTrust::Unknown
        };
        if results.send((path, found, start.elapsed())).is_err() {
            return;
        }
    }
}

/// What is known about a row; for an app, about any of its processes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Marks {
    pub x86: bool,
    pub unsigned: bool,
    pub altered: bool,
    pub untrusted: bool,
    /// Started again while its file rests between two checks.
    pub unchecked: bool,
    /// There to run other files, as `rundll32.exe` is: a good signature of
    /// its own says nothing about those.
    pub runs_others: bool,
}

impl Marks {
    /// What a program's signature says. `vouched`: it belongs to an app
    /// package that came signed, and Windows checks such a package as a whole.
    pub fn of(trust: Option<FileTrust>, vouched: bool) -> Self {
        Self {
            unsigned: trust == Some(FileTrust::Unsigned) && !vouched,
            untrusted: trust == Some(FileTrust::Untrusted),
            altered: trust == Some(FileTrust::Altered),
            unchecked: trust == Some(FileTrust::Unchecked),
            ..Self::default()
        }
    }

    pub fn or(self, other: Self) -> Self {
        Self {
            x86: self.x86 || other.x86,
            unsigned: self.unsigned || other.unsigned,
            altered: self.altered || other.altered,
            untrusted: self.untrusted || other.untrusted,
            unchecked: self.unchecked || other.unchecked,
            runs_others: self.runs_others || other.runs_others,
        }
    }

    fn texts(self) -> impl Iterator<Item = &'static str> {
        let signature = if self.altered {
            Some("Changed after signing")
        } else if self.untrusted {
            Some("Untrusted signature")
        } else if self.unsigned {
            Some("Unsigned")
        } else if self.unchecked {
            Some("Not checked yet")
        } else {
            self.runs_others.then_some("Runs other files")
        };
        signature.into_iter().chain(self.x86.then_some("32-bit"))
    }

    /// The room the marks take after a name, so that a long name is cut
    /// short before it pushes them out of the column.
    pub fn width(self, ui: &Ui) -> f32 {
        let font = egui::TextStyle::Small.resolve(ui.style());
        self.texts()
            .map(|text| {
                let text = crate::i18n::tr(text).to_owned();
                let galley = ui
                    .painter()
                    .layout_no_wrap(text, font.clone(), egui::Color32::WHITE);
                galley.size().x + ui.spacing().item_spacing.x
            })
            .sum()
    }

    pub fn show(self, ui: &mut Ui) {
        if self.altered {
            let color = crate::theme::text_color(ui, crate::theme::bad());
            ui.label(
                RichText::new(crate::i18n::tr("Changed after signing"))
                    .color(color)
                    .small(),
            )
            .on_hover_text(crate::i18n::tr(
                "The program file does not match its digital signature: it was changed after it was signed.",
            ));
        } else if self.untrusted {
            let color = crate::theme::text_color(ui, crate::theme::warn());
            ui.label(
                RichText::new(crate::i18n::tr("Untrusted signature"))
                    .color(color)
                    .small(),
            )
            .on_hover_text(crate::i18n::tr(
                "The program file is signed, but this PC does not trust who signed it. The certificate may be self-made, withdrawn, or not known to this PC.",
            ));
        } else if self.unsigned {
            ui.label(RichText::new(crate::i18n::tr("Unsigned")).weak().small())
                .on_hover_text(crate::i18n::tr(
                    "The program file has no digital signature. Many small or self-built programs have none; it alone does not mean harm.",
                ));
        } else if self.unchecked {
            ui.label(RichText::new(crate::i18n::tr("Not checked yet")).weak().small())
                .on_hover_text(crate::i18n::tr(
                    "This program started again a moment ago. Its file is checked again within two minutes.",
                ));
        } else if self.runs_others {
            ui.label(RichText::new(crate::i18n::tr("Runs other files")).weak().small())
                .on_hover_text(crate::i18n::tr(
                    "This program is there to run other files, such as scripts. What it runs here was not checked.",
                ));
        }
        if self.x86 {
            ui.label(RichText::new(crate::i18n::tr("32-bit")).weak().small());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running(paths: &[&str]) -> Data {
        Data {
            mark_programs: true,
            image_paths: paths
                .iter()
                .enumerate()
                .map(|(i, p)| ((i as u32, 1), (*p).to_owned()))
                .collect(),
            ..Data::default()
        }
    }

    fn queued(checker: &mut Checker, data: &mut Data, now: Instant) -> Vec<String> {
        checker.notice(data);
        checker.pending(now)
    }

    /// Hands `pending` to a pretended thread that finds `trust` in `took`.
    fn checked(
        checker: &mut Checker,
        data: &mut Data,
        pending: Vec<String>,
        trust: FileTrust,
        took: Duration,
        now: Instant,
    ) {
        let (tx, rx) = mpsc::channel();
        for path in &pending {
            tx.send((path.clone(), trust, took)).unwrap();
        }
        checker.hand_over(pending, rx);
        drop(tx);
        checker.collect(data, now);
    }

    #[test]
    fn each_program_is_queued_when_it_starts_and_only_then() {
        let now = Instant::now();
        let mut checker = Checker::default();
        let mut data = running(&["a.exe", "a.exe", "b.exe", ""]);
        let pending = queued(&mut checker, &mut data, now);
        assert_eq!(pending, ["a.exe", "b.exe"]);
        let quick = Duration::ZERO;
        checked(
            &mut checker,
            &mut data,
            pending,
            FileTrust::Signed,
            quick,
            now,
        );
        assert!(queued(&mut checker, &mut data, now).is_empty());
        // Another copy of a.exe: its file may have been replaced meanwhile.
        data.image_paths.insert((9, 9), "a.exe".into());
        let pending = queued(&mut checker, &mut data, now);
        assert_eq!(pending, ["a.exe"]);
        assert!(data.trust.contains_key("a.exe"), "others still run it");
        checked(
            &mut checker,
            &mut data,
            pending,
            FileTrust::Signed,
            quick,
            now,
        );
        // All but the first process end and start again: their files may be
        // new, a.exe's too.
        let trust = data.trust.clone();
        let mut without = running(&["a.exe"]);
        without.trust = trust.clone();
        assert!(queued(&mut checker, &mut without, now).is_empty());
        data.trust = trust;
        assert_eq!(queued(&mut checker, &mut data, now), ["a.exe", "b.exe"]);
        assert!(
            !data.trust.contains_key("b.exe"),
            "a new process is not judged by what an ended one ran"
        );
        // Off: nothing is read. On again: everything is.
        data.mark_programs = false;
        assert!(queued(&mut checker, &mut data, now).is_empty());
        assert!(data.trust.is_empty());
        data.mark_programs = true;
        assert_eq!(queued(&mut checker, &mut data, now).len(), 2);
    }

    #[test]
    fn a_program_that_keeps_starting_is_checked_at_a_steady_cost() {
        let start = Instant::now();
        let second = Duration::from_secs(1);
        let mut checker = Checker::default();
        let mut checks = 0;
        let mut trust = Trust::new();
        for tick in 0..600_u32 {
            let now = start + second * tick;
            // Every second the last process has ended and a new one runs.
            let mut data = running(&[]);
            let key = (tick, i64::from(tick));
            data.image_paths.insert(key, "large.exe".into());
            data.trust = std::mem::take(&mut trust);
            let pending = queued(&mut checker, &mut data, now);
            if !pending.is_empty() {
                checks += 1;
                let took = Duration::from_millis(1700);
                checked(
                    &mut checker,
                    &mut data,
                    pending,
                    FileTrust::Unsigned,
                    took,
                    now,
                );
            }
            // Its warning shows all the time, also while it rests.
            assert_eq!(data.trust.get("large.exe"), Some(&FileTrust::Unsigned));
            trust = std::mem::take(&mut data.trust);
        }
        assert_eq!(checks, 5, "every two minutes, not 600 times");
        assert!(checker.rests.len() <= 1);
        // The last one stays owed and gets its turn.
        let mut data = running(&[]);
        data.image_paths.insert((599, 599), "large.exe".into());
        let later = start + second * 800;
        assert_eq!(queued(&mut checker, &mut data, later), ["large.exe"]);
        // One that ended before its turn is never read.
        assert!(queued(&mut checker, &mut running(&[]), later).is_empty());
    }

    #[test]
    fn a_good_signature_does_not_speak_for_a_process_started_later() {
        let now = Instant::now();
        let second = Duration::from_secs(1);
        let mut checker = Checker::default();
        let mut data = running(&["a.exe"]);
        let pending = queued(&mut checker, &mut data, now);
        checked(
            &mut checker,
            &mut data,
            pending,
            FileTrust::Signed,
            second,
            now,
        );
        assert_eq!(data.trust["a.exe"], FileTrust::Signed);
        data.image_paths.insert((9, 9), "a.exe".into());
        assert!(queued(&mut checker, &mut data, now + second).is_empty());
        assert_eq!(data.trust["a.exe"], FileTrust::Unchecked);
        let later = now + second * 101;
        let pending = queued(&mut checker, &mut data, later);
        assert_eq!(pending, ["a.exe"]);
        checked(
            &mut checker,
            &mut data,
            pending,
            FileTrust::Signed,
            second,
            later,
        );
        assert_eq!(data.trust["a.exe"], FileTrust::Signed);
    }

    #[test]
    fn files_are_read_only_while_the_process_list_is_open() {
        let mut checker = Checker::default();
        let mut data = running(&["C:\\none\\a.exe"]);
        data.trust.insert("kept.exe".into(), FileTrust::Signed);
        let data = Mutex::new(data);
        checker.refresh(&data);
        assert!(checker.results.is_none() && checker.seen.is_empty());
        assert_eq!(data.lock().unwrap().trust.len(), 1, "found before, kept");
        let now = wtm_core::hardware::unix_ms();
        data.lock()
            .unwrap()
            .marks_wanted_ms
            .store(now, Ordering::Relaxed);
        checker.refresh(&data);
        assert!(checker.results.is_some());
        assert!(!checker.stop.load(Ordering::Relaxed));
        data.lock()
            .unwrap()
            .marks_wanted_ms
            .store(now - 2 * WANTED_FOR_MS, Ordering::Relaxed);
        checker.refresh(&data);
        assert!(checker.stop.load(Ordering::Relaxed), "left: it stops");
    }

    #[test]
    fn results_arrive_without_the_checking_thread_touching_the_data() {
        let now = Instant::now();
        let mut checker = Checker::default();
        let mut data = running(&["a.exe", "b.exe"]);
        let pending = queued(&mut checker, &mut data, now);
        let (tx, rx) = mpsc::channel();
        checker.hand_over(pending, rx);
        let send = |trust| tx.send(("a.exe".into(), trust, Duration::ZERO)).unwrap();
        send(FileTrust::Altered);
        checker.collect(&mut data, now);
        assert_eq!(data.trust.get("a.exe"), Some(&FileTrust::Altered));
        assert!(checker.results.is_some(), "still checking");
        // Another a.exe starts during the check: it is owed one of its own.
        data.image_paths.insert((9, 9), "a.exe".into());
        checker.notice(&mut data);
        send(FileTrust::Signed);
        drop(tx);
        checker.collect(&mut data, now);
        assert_eq!(
            data.trust.get("a.exe"),
            Some(&FileTrust::Unchecked),
            "the check began before the newest a.exe"
        );
        assert!(checker.results.is_none(), "done");
        // b.exe had no result before the thread stopped.
        assert_eq!(checker.pending(now), ["a.exe", "b.exe"]);
        // Forgotten with the last process that runs it.
        data.image_paths.clear();
        checker.notice(&mut data);
        assert!(data.trust.is_empty() && checker.pending(now).is_empty());
    }

    #[test]
    fn turning_the_marks_off_stops_a_check_that_is_under_way() {
        let stop = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        let paths = vec!["a.exe".to_owned(), "b.exe".to_owned()];
        let trust = |_: &str| {
            stop.store(true, Ordering::Relaxed);
            FileTrust::Signed
        };
        check(paths, &stop, |_| true, trust, &tx);
        assert_eq!(rx.try_iter().count(), 1);
    }

    #[test]
    fn a_file_on_a_network_or_removable_drive_is_never_opened() {
        let (tx, rx) = mpsc::channel();
        let path = r"\\server\share\a.exe".to_owned();
        let stop = AtomicBool::new(false);
        check(
            vec![path.clone()],
            &stop,
            |_| false,
            |_| panic!("opened"),
            &tx,
        );
        let (found, trust, _) = rx.try_recv().unwrap();
        assert_eq!((found, trust), (path, FileTrust::Unknown));
    }
}
