//! Marks beside the names under Startup: programs that are unsigned, signed by
//! nobody this PC trusts, changed after signing, or there to run other files.
//! The publisher listed there is a text in the program, which its maker can
//! choose freely; a signature is not.
//!
//! As for the process list (see [`crate::program_marks`]), the files are read
//! offline on one thread at the lowest priority, which takes no lock the
//! window uses, and only while the page is open. Each is read once per visit:
//! the page loads its entries again every few seconds, and hashing every
//! program each time would cost far more than it tells.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use wtm_core::startup::StartupEntry;
use wtm_sys::modules::FileTrust;

use crate::backend::Data;
use crate::program_marks::Marks;

/// Results per startup command.
pub type Found = HashMap<String, Marks>;

/// How long the page may be away before checking stops, in ms.
const WANTED_FOR_MS: u64 = 5_000;
/// Opening the page again within this time checks nothing twice.
const REST: Duration = Duration::from_secs(120);

/// Has the programs of the startup entries checked.
#[derive(Default)]
pub struct Checker {
    /// When each command's program was last checked.
    checked: HashMap<String, Instant>,
    /// Since when the page is open.
    open_since: Option<Instant>,
    /// The results of the running thread; closed when it is done.
    results: Option<Receiver<(String, Marks)>>,
    stop: Arc<AtomicBool>,
}

impl Checker {
    /// Call after each sample. Starts at most one thread at a time.
    pub fn refresh(&mut self, data: &Mutex<Data>) {
        let due = {
            let mut data = data.lock().unwrap_or_else(PoisonError::into_inner);
            let wanted = data.startup_marks_wanted_ms.load(Ordering::Relaxed);
            let shown = data.mark_programs
                && wtm_core::hardware::unix_ms().saturating_sub(wanted) < WANTED_FOR_MS;
            self.stop.store(!shown, Ordering::Relaxed);
            let now = Instant::now();
            self.collect(&mut data, now);
            if !data.mark_programs {
                self.checked.clear();
                data.startup_marks.clear();
            }
            if !shown {
                self.open_since = None;
                return;
            }
            self.due(&mut data, now)
        };
        if due.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let stop = self.stop.clone();
        let started = std::thread::Builder::new()
            .name("startup-signatures".into())
            .spawn(move || {
                let _ = wtm_core::control::enter_background_mode();
                check(due, &stop, marks, &tx);
            });
        // Without a thread they stay due: tried again with the next sample.
        if started.is_ok() {
            self.results = Some(rx);
        }
    }

    /// Takes over the results that are ready. Programs the thread stopped
    /// before have none and stay due.
    fn collect(&mut self, data: &mut Data, now: Instant) {
        let Some(results) = &self.results else { return };
        loop {
            match results.try_recv() {
                Ok((command, marks)) => {
                    self.checked.insert(command.clone(), now);
                    data.startup_marks.insert(command, marks);
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        self.results = None;
    }

    /// The entries to check now, one per command, and forgets those that are
    /// no longer listed.
    fn due(&mut self, data: &mut Data, now: Instant) -> Vec<StartupEntry> {
        let since = *self.open_since.get_or_insert(now);
        let Data {
            startup: Some(entries),
            startup_marks,
            ..
        } = data
        else {
            return Vec::new();
        };
        if self.results.is_some() {
            return Vec::new();
        }
        let mut listed = HashSet::new();
        let entries: Vec<_> = entries
            .iter()
            .filter(|e| listed.insert(e.command.as_str()))
            .collect();
        self.checked.retain(|c, _| listed.contains(c.as_str()));
        startup_marks.retain(|c, _| listed.contains(c.as_str()));
        entries
            .into_iter()
            .filter(|e| {
                self.checked
                    .get(&e.command)
                    .is_none_or(|&at| at < since && now.saturating_duration_since(at) >= REST)
            })
            .cloned()
            .collect()
    }
}

fn check(
    entries: Vec<StartupEntry>,
    stop: &AtomicBool,
    marks: impl Fn(&StartupEntry) -> Marks,
    results: &Sender<(String, Marks)>,
) {
    for entry in entries {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let found = marks(&entry);
        if results.send((entry.command, found)).is_err() {
            return;
        }
    }
}

/// Reads and hashes the program of `entry`.
fn marks(entry: &StartupEntry) -> Marks {
    let Some(program) = program(&entry.command, |link| {
        wtm_sys::shell::read_shortcut(link)?.target
    }) else {
        return Marks::default();
    };
    // Opening a file on a network or removable drive can stall, and a server
    // named in the path would be sent this account's sign-in.
    let trust = if wtm_sys::volumes::stays_on_fixed_drives(&program) {
        wtm_sys::modules::file_trust(&program)
    } else {
        FileTrust::Unknown
    };
    let vouched = trust == FileTrust::Unsigned
        && entry
            .app_id
            .as_deref()
            .is_some_and(|id| in_signed_package(id, &program));
    Marks {
        runs_others: crate::interpreter::runs_other_files(&program),
        ..Marks::of(Some(trust), vouched)
    }
}

/// The program a startup command runs, also through a shortcut. `target`
/// reads where one leads. `None` for a script or document.
fn program(command: &str, target: impl FnOnce(&str) -> Option<String>) -> Option<String> {
    let var = |name: &str| std::env::var(name).ok();
    if command.to_lowercase().ends_with(".lnk") {
        wtm_core::startup::executable(&target(command)?, var)
    } else {
        wtm_core::startup::executable(command, var)
    }
}

/// Whether the Store app `app_id` (`family!application`) came signed and
/// installed `program` itself.
fn in_signed_package(app_id: &str, program: &str) -> bool {
    app_id.split_once('!').is_some_and(|(family, _)| {
        wtm_sys::packages::installed(family)
            .iter()
            .any(|full| wtm_sys::modules::in_signed_package(full, program))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wtm_core::startup::{StartupScope, StartupSource};

    const UNSIGNED: Marks = Marks {
        x86: false,
        unsigned: true,
        altered: false,
        untrusted: false,
        unchecked: false,
        runs_others: false,
    };

    fn entry(command: &str) -> StartupEntry {
        StartupEntry {
            name: "Example".into(),
            command: command.into(),
            scope: StartupScope::CurrentUser,
            source: StartupSource::Run,
            enabled: true,
            publisher: None,
            app_id: None,
        }
    }

    fn listed(commands: &[&str]) -> Data {
        Data {
            mark_programs: true,
            startup: Some(commands.iter().map(|c| entry(c)).collect()),
            ..Data::default()
        }
    }

    fn due(checker: &mut Checker, data: &mut Data, now: Instant) -> Vec<String> {
        let due = checker.due(data, now);
        due.into_iter().map(|e| e.command).collect()
    }

    /// Hands over the results of a pretended thread that is done.
    fn checked(checker: &mut Checker, data: &mut Data, commands: &[&str], now: Instant) {
        let (tx, rx) = mpsc::channel();
        for command in commands {
            tx.send(((*command).to_owned(), UNSIGNED)).unwrap();
        }
        drop(tx);
        checker.results = Some(rx);
        checker.collect(data, now);
        assert!(checker.results.is_none());
    }

    #[test]
    fn each_program_is_checked_once_per_visit() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut checker = Checker::default();
        // Listed twice, such as for one user and for all: read once.
        let mut data = listed(&["a.exe", "b.exe -x", "a.exe"]);
        assert_eq!(due(&mut checker, &mut data, start), ["a.exe", "b.exe -x"]);
        // The thread was stopped before b.exe: that one stays due.
        checked(&mut checker, &mut data, &["a.exe"], at(1));
        assert_eq!(data.startup_marks.get("a.exe"), Some(&UNSIGNED));
        assert_eq!(due(&mut checker, &mut data, at(1)), ["b.exe -x"]);
        checked(&mut checker, &mut data, &["b.exe -x"], at(2));
        // The page stays open and loads its entries again and again.
        assert!(due(&mut checker, &mut data, at(1000)).is_empty());
        // An entry that is new is checked at once, one that is gone forgotten.
        let marks = std::mem::take(&mut data.startup_marks);
        data = listed(&["a.exe", "c.exe"]);
        data.startup_marks = marks;
        assert_eq!(due(&mut checker, &mut data, at(1001)), ["c.exe"]);
        assert!(!data.startup_marks.contains_key("b.exe -x"));
        checked(&mut checker, &mut data, &["c.exe"], at(1002));
        // Opened again: an update may have replaced the file meanwhile, but
        // not read twice within two minutes.
        checker.open_since = None;
        assert_eq!(due(&mut checker, &mut data, at(1003)), ["a.exe"]);
        assert!(data.startup_marks.contains_key("a.exe"), "shown until then");
    }

    #[test]
    fn nothing_more_is_due_while_a_check_runs_or_before_the_list_is_there() {
        let now = Instant::now();
        let mut checker = Checker::default();
        assert!(due(&mut checker, &mut Data::default(), now).is_empty());
        let (_tx, rx) = mpsc::channel();
        checker.results = Some(rx);
        assert!(due(&mut checker, &mut listed(&["a.exe"]), now).is_empty());
    }

    #[test]
    fn files_are_read_only_while_the_page_is_open_and_marks_are_on() {
        let mut checker = Checker::default();
        let mut data = listed(&[r"C:\none\a.exe"]);
        data.startup_marks.insert("kept.exe".into(), UNSIGNED);
        let data = Mutex::new(data);
        let show = |at: u64| {
            let data = data.lock().unwrap();
            data.startup_marks_wanted_ms.store(at, Ordering::Relaxed);
        };
        checker.refresh(&data);
        assert!(checker.results.is_none(), "not open");
        assert_eq!(data.lock().unwrap().startup_marks.len(), 1, "kept");
        let now = wtm_core::hardware::unix_ms();
        show(now);
        checker.refresh(&data);
        assert!(checker.results.is_some());
        assert!(!checker.stop.load(Ordering::Relaxed));
        show(now - 2 * WANTED_FOR_MS);
        checker.refresh(&data);
        assert!(checker.stop.load(Ordering::Relaxed), "left: it stops");
        assert!(checker.open_since.is_none());
        // Turned off: nothing stays, and everything is read when on again.
        show(now);
        data.lock().unwrap().mark_programs = false;
        checker.refresh(&data);
        assert!(checker.stop.load(Ordering::Relaxed));
        assert!(data.lock().unwrap().startup_marks.is_empty() && checker.checked.is_empty());
    }

    #[test]
    fn leaving_the_page_stops_a_check_that_is_under_way() {
        let stop = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        let found = |_: &StartupEntry| {
            stop.store(true, Ordering::Relaxed);
            UNSIGNED
        };
        check(vec![entry("a.exe"), entry("b.exe")], &stop, found, &tx);
        let commands: Vec<_> = rx.try_iter().map(|(command, _)| command).collect();
        assert_eq!(commands, ["a.exe"]);
    }

    #[test]
    fn a_shortcut_is_judged_by_the_program_it_leads_to() {
        let none = |_: &str| -> Option<String> { panic!("not a shortcut") };
        let run = r#""C:\Apps\a.exe" --tray"#;
        assert_eq!(program(run, none).as_deref(), Some(r"C:\Apps\a.exe"));
        let to = |target: &'static str| {
            program(r"C:\Startup\A.LNK", |link| {
                assert_eq!(link, r"C:\Startup\A.LNK");
                Some(target.to_owned())
            })
        };
        let inside = r"C:\Program Files\App\a.exe";
        assert_eq!(to(inside).as_deref(), Some(inside));
        // A document or script is no program.
        assert_eq!(to(r"C:\Apps\run.cmd"), None);
        assert_eq!(program(r"C:\Startup\a.lnk", |_| None), None);
        assert_eq!(program(r"C:\Startup\run.vbs", none), None);
    }

    #[test]
    fn real_programs_are_told_apart() {
        // This test program is built here and signed by nobody.
        let me = std::env::current_exe().unwrap();
        let me = format!("\"{}\" --tray", me.display());
        assert_eq!(marks(&entry(&me)), UNSIGNED);
        // An app that only claims a package is not vouched for.
        let mut app = entry(&me);
        app.app_id = Some("No.Such.App_abc!App".into());
        assert_eq!(marks(&app), UNSIGNED);
        let none = Marks::default();
        assert_eq!(marks(&entry(r"%SystemRoot%\System32\notepad.exe")), none);
        assert_eq!(marks(&entry(r"C:\no\such\file.exe")), none);
        assert_eq!(marks(&entry(r"\\no-such-server\share\a.exe")), none);
        // Signed by Microsoft, which says nothing about the file it loads;
        // also when the command leaves it to Windows to find the program.
        let launcher = Marks {
            runs_others: true,
            ..none
        };
        for command in [
            r"%SystemRoot%\System32\rundll32.exe C:\Apps\a.dll,Start",
            "cmd.exe /c start C:\\Apps\\a.cmd",
        ] {
            assert_eq!(marks(&entry(command)), launcher, "{command}");
        }
    }
}
