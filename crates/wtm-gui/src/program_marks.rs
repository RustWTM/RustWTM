//! Marks beside program names in the process list: 32-bit, unsigned, signed
//! by nobody this PC trusts, and changed after signing.
//!
//! Signatures are checked offline on one background thread at the lowest
//! priority, once per file: the whole file has to be read and hashed.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use eframe::egui::{self, RichText, Ui};
use wtm_sys::modules::{FileStamp, FileTrust};

use crate::backend::Data;

/// Results per image path, each with the file it belongs to: an updated or
/// replaced program is checked again when it next starts. Without a stamp the
/// result holds for the processes running now, and each new one is checked.
pub type Trust = HashMap<String, (Option<FileStamp>, FileTrust)>;

/// Results kept, so that a program started again and again (a compiler) is
/// not read each time.
const KEPT: usize = 1024;

/// Finds programs that newly run and has their files checked.
#[derive(Default)]
pub struct Checker {
    /// Processes that ran at the last look. Not their paths: a file may be
    /// replaced while another copy of it still runs.
    live: HashSet<(u32, i64)>,
    busy: Arc<AtomicBool>,
}

impl Checker {
    /// Call after each sample. Starts at most one thread at a time.
    pub fn refresh(&mut self, data: &Arc<Mutex<Data>>, ctx: &egui::Context) {
        if self.busy.load(Ordering::Acquire) {
            return;
        }
        let pending = self.pending(&mut data.lock().unwrap_or_else(PoisonError::into_inner));
        if pending.is_empty() {
            return;
        }
        self.busy.store(true, Ordering::Release);
        let (data, ctx, busy) = (data.clone(), ctx.clone(), self.busy.clone());
        let started = std::thread::Builder::new()
            .name("signatures".into())
            .spawn(move || {
                let _ = wtm_core::control::enter_background_mode();
                check(
                    &pending,
                    &data,
                    wtm_sys::volumes::on_fixed_drive,
                    wtm_sys::modules::file_stamp,
                    wtm_sys::modules::file_trust,
                );
                busy.store(false, Ordering::Release);
                ctx.request_repaint();
            });
        if started.is_err() {
            // Tried again with the next sample.
            self.live.clear();
            self.busy.store(false, Ordering::Release);
        }
    }

    /// The programs of the processes that started since the last look.
    fn pending(&mut self, data: &mut Data) -> Vec<String> {
        if !data.mark_programs {
            self.live.clear();
            return Vec::new();
        }
        if data.trust.len() > KEPT {
            let running: HashSet<&String> = data.image_paths.values().collect();
            data.trust.retain(|path, _| running.contains(path));
        }
        let mut pending: Vec<_> = data
            .image_paths
            .iter()
            .filter(|(key, path)| !path.is_empty() && !self.live.contains(*key))
            .map(|(_, path)| path.clone())
            .collect();
        pending.sort_unstable();
        pending.dedup();
        self.live = data.image_paths.keys().copied().collect();
        pending
    }
}

/// `local` is asked before a file is touched: opening one on a network or
/// removable drive can stall, and a server named in the path would be sent
/// this account's sign-in.
fn check(
    paths: &[String],
    data: &Mutex<Data>,
    local: impl Fn(&str) -> bool,
    stamp: impl Fn(&str) -> Option<FileStamp>,
    trust: impl Fn(&str) -> FileTrust,
) {
    let lock = || data.lock().unwrap_or_else(PoisonError::into_inner);
    for path in paths {
        if !local(path) {
            lock().trust.remove(path);
            continue;
        }
        // Before the file is read: a change meanwhile then shows next time.
        let now = stamp(path);
        if now.is_some() && lock().trust.get(path).is_some_and(|(at, _)| *at == now) {
            continue;
        }
        if !lock().mark_programs {
            return;
        }
        let found = trust(path);
        lock().trust.insert(path.clone(), (now, found));
    }
}

/// What is known about a row; for an app, about any of its processes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Marks {
    pub x86: bool,
    pub unsigned: bool,
    pub altered: bool,
    pub untrusted: bool,
}

impl Marks {
    pub fn or(self, other: Self) -> Self {
        Self {
            x86: self.x86 || other.x86,
            unsigned: self.unsigned || other.unsigned,
            altered: self.altered || other.altered,
            untrusted: self.untrusted || other.untrusted,
        }
    }

    fn texts(self) -> impl Iterator<Item = &'static str> {
        let signature = if self.altered {
            Some("Changed after signing")
        } else if self.untrusted {
            Some("Untrusted signature")
        } else {
            self.unsigned.then_some("Unsigned")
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
        }
        if self.x86 {
            ui.label(RichText::new(crate::i18n::tr("32-bit")).weak().small());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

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

    #[test]
    fn each_program_is_queued_when_it_starts_and_only_then() {
        let mut checker = Checker::default();
        let mut data = running(&["a.exe", "a.exe", "b.exe", ""]);
        assert_eq!(checker.pending(&mut data), ["a.exe", "b.exe"]);
        assert!(checker.pending(&mut data).is_empty());
        // Another copy of a.exe: its file may have been replaced meanwhile.
        data.image_paths.insert((9, 9), "a.exe".into());
        assert_eq!(checker.pending(&mut data), ["a.exe"]);
        // All but the first process end and start again: their files may be
        // new, a.exe's too.
        let mut without = running(&["a.exe"]);
        assert!(checker.pending(&mut without).is_empty());
        assert_eq!(checker.pending(&mut data), ["a.exe", "b.exe"]);
        // Off: nothing is read. On again: everything is.
        data.mark_programs = false;
        assert!(checker.pending(&mut data).is_empty());
        data.mark_programs = true;
        assert_eq!(checker.pending(&mut data).len(), 2);
    }

    #[test]
    fn a_file_is_read_again_only_after_it_changed() {
        let data = Mutex::new(running(&["a.exe"]));
        let reads = RefCell::new(0);
        let run = |usn: Option<i64>, result: FileTrust| {
            check(
                &["a.exe".to_owned()],
                &data,
                |_| true,
                |_| {
                    usn.map(|usn| FileStamp {
                        usn,
                        ..Default::default()
                    })
                },
                |_| {
                    *reads.borrow_mut() += 1;
                    result
                },
            );
            data.lock().unwrap().trust.get("a.exe").map(|t| t.1)
        };
        let (signed, unsigned) = (FileTrust::Signed, FileTrust::Unsigned);
        assert_eq!(run(Some(1), unsigned), Some(unsigned));
        assert_eq!(run(Some(1), signed), Some(unsigned));
        assert_eq!(*reads.borrow(), 1);
        assert_eq!(run(Some(2), signed), Some(signed));
        assert_eq!(*reads.borrow(), 2);
        // Nothing tells whether it is the same file: read every time.
        assert_eq!(run(None, unsigned), Some(unsigned));
        assert_eq!(run(None, signed), Some(signed));
        assert_eq!(*reads.borrow(), 4);
    }

    #[test]
    fn a_file_on_a_network_or_removable_drive_is_never_opened() {
        let path = r"\\server\share\a.exe".to_owned();
        let mut running = running(&[&path]);
        running
            .trust
            .insert(path.clone(), (None, FileTrust::Unsigned));
        let data = Mutex::new(running);
        check(
            std::slice::from_ref(&path),
            &data,
            |_| false,
            |_| panic!("opened for its stamp"),
            |_| panic!("opened for its signature"),
        );
        assert!(
            data.lock().unwrap().trust.is_empty(),
            "no old result either"
        );
    }
}
