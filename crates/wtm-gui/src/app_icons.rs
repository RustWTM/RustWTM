//! Icons for a list of applications, read on a thread of their own and shown
//! as they arrive: the shell can take some tenths of a second for each Store
//! app.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};

use eframe::egui;
use wtm_core::IconImage;

/// The icons found so far, by a key that also changes with the version: an
/// update may bring a new icon.
#[derive(Default)]
pub struct Icons {
    found: HashMap<String, IconImage>,
    results: Option<Receiver<(String, IconImage)>>,
}

impl Icons {
    /// Reads the icons of `apps` (each with its key) that are not known yet,
    /// also those that could not be read before. A run that is under way ends.
    pub fn load<T: Send + 'static>(
        &mut self,
        ctx: &egui::Context,
        apps: Vec<(String, T)>,
        icon: fn(&T) -> Option<IconImage>,
    ) {
        self.poll();
        self.results = None;
        let listed: HashSet<&str> = apps.iter().map(|(key, _)| key.as_str()).collect();
        self.found.retain(|key, _| listed.contains(key.as_str()));
        let missing: Vec<_> = apps
            .into_iter()
            .filter(|(key, _)| !self.found.contains_key(key))
            .collect();
        if missing.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let started = std::thread::Builder::new()
            .name("app-icons".into())
            .spawn(move || read(missing, icon, &tx, || ctx.request_repaint()));
        // Without a thread the list stays without icons until the next time.
        self.results = started.is_ok().then_some(rx);
    }

    /// Takes over the icons that are ready. Call before drawing.
    pub fn poll(&mut self) {
        if let Some(results) = &self.results {
            self.found.extend(results.try_iter());
        }
    }

    #[cfg(test)]
    pub fn fixture(icons: impl IntoIterator<Item = (String, IconImage)>) -> Self {
        Self {
            found: icons.into_iter().collect(),
            results: None,
        }
    }

    /// As [`crate::processes::app_icon`] takes it.
    pub fn get(&self, key: &str) -> Option<(&str, &IconImage)> {
        let (key, icon) = self.found.get_key_value(key)?;
        Some((key, icon))
    }
}

fn read<T>(
    apps: Vec<(String, T)>,
    icon: impl Fn(&T) -> Option<IconImage>,
    results: &Sender<(String, IconImage)>,
    arrived: impl Fn(),
) {
    for (key, app) in apps {
        if let Some(icon) = icon(&app) {
            if results.send((key, icon)).is_err() {
                return; // The list was read again, or its page is gone.
            }
            arrived();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(shade: u8) -> IconImage {
        IconImage {
            size: 1,
            rgba: vec![shade; 4],
        }
    }

    /// An "application" whose icon is its number; 0 has none.
    fn icon(app: &u8) -> Option<IconImage> {
        (*app > 0).then(|| image(*app))
    }

    fn apps(list: &[(&str, u8)]) -> Vec<(String, u8)> {
        list.iter().map(|(k, n)| ((*k).to_owned(), *n)).collect()
    }

    /// Waits for the thread, which hangs up when it is done.
    fn finish(icons: &mut Icons) {
        let results = icons.results.take().expect("a run under way");
        icons.found.extend(results.iter());
    }

    #[test]
    fn icons_are_read_once_and_forgotten_with_their_app() {
        let ctx = egui::Context::default();
        let mut icons = Icons::default();
        icons.load(&ctx, Vec::new(), icon);
        assert!(icons.results.is_none(), "nothing to read");
        icons.load(&ctx, apps(&[("a 1", 1), ("b 1", 2), ("none", 0)]), icon);
        finish(&mut icons);
        assert_eq!(icons.get("a 1"), Some(("a 1", &image(1))));
        assert!(icons.get("none").is_none());
        // The list again: a is known, b was updated, the third is tried again.
        icons.load(&ctx, apps(&[("a 1", 9), ("b 2", 3), ("none", 4)]), icon);
        finish(&mut icons);
        assert_eq!(icons.get("a 1"), Some(("a 1", &image(1))));
        assert!(icons.get("b 1").is_none());
        assert_eq!(icons.get("b 2"), Some(("b 2", &image(3))));
        assert_eq!(icons.get("none"), Some(("none", &image(4))));
        icons.load(&ctx, apps(&[("a 1", 1)]), icon);
        assert!(icons.results.is_none() && icons.get("b 2").is_none());
    }

    #[test]
    fn a_run_ends_when_nobody_waits_for_it() {
        let (tx, rx) = mpsc::channel();
        drop(rx);
        let asked = std::cell::Cell::new(0);
        let count = |_: &u8| {
            asked.set(asked.get() + 1);
            Some(image(1))
        };
        read(apps(&[("a", 1), ("b", 1)]), count, &tx, || {
            panic!("nobody is there")
        });
        assert_eq!(asked.get(), 1);
    }
}
