//! Applies core placement: the rescue core, which keeps a core free for
//! RustWTM and Windows while the machine is overloaded, and the `[[pin]]`,
//! `[[separate]]` and `[[reserve_cores]]` entries. One plan
//! ([`wtm_policy::Placer`]) says where each process runs; this writes it
//! with CPU Sets (hard affinity for `strict` entries), gives processes every
//! core back when the plan lets them go, and records each write so that a
//! crashed service's confinements are undone when it starts again.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use wtm_core::control::{self, Placed, ProcessRef};
use wtm_core::cpu::{RescueSplit, Topology};
use wtm_core::{ProcessInfo, Snapshot};
use wtm_ipc::{PlacedProcess, PlacementStatus, RescueStatus};
use wtm_policy::{
    Detail, Inputs, Placement, PlacementConfig, Placer, RescueCore, RescueStep, Reservation,
    ReserveConfig, Split, Why,
};

use crate::events::EventLog;

/// Processes placed per tick, so a huge process count cannot stall the
/// engine; the rest follow on the next ticks.
const PER_TICK: usize = 500;

/// How often the record is written whole while placements keep changing. In
/// between, what is about to be placed is added to its journal.
const WHOLE_EVERY: Duration = Duration::from_secs(30);

type Key = (u32, i64);

/// What the service gave a process, to compare and to undo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Written {
    pub target: ProcessRef,
    /// CPU Set ids, ascending.
    pub cpus: Vec<u32>,
    /// Hard affinity: the mask written and the one to put back.
    pub affinity: Option<(u64, u64)>,
    /// Hard affinity was asked for; the masks are known once written.
    pub strict: bool,
    /// Moved off the rescue core (among other reasons, perhaps).
    pub rescue: bool,
    /// Placed for a reason besides the rescue core.
    pub entries: bool,
    /// The entries that placed it, highest priority first.
    #[serde(default)]
    pub why: Vec<String>,
}

/// How a placement is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    CpuSets,
    /// Hard affinity in one processor group.
    Affinity {
        group: u16,
        mask: u64,
    },
}

/// Writes placements; tests pass one that records instead.
pub trait CpuWriter: Send {
    /// Confines `target` to `cpus`; `ours` is what was last written to it.
    fn place(
        &mut self,
        target: &ProcessRef,
        cpus: &[u32],
        how: How,
        ours: Option<&Written>,
    ) -> Result<Placed, String>;
    /// Gives `target` back what `written` took, unless it has changed
    /// its processors itself since or is gone.
    fn release(&mut self, written: &Written) -> Result<(), String>;
}

/// The real thing.
struct System;

impl CpuWriter for System {
    fn place(
        &mut self,
        target: &ProcessRef,
        cpus: &[u32],
        how: How,
        ours: Option<&Written>,
    ) -> Result<Placed, String> {
        match how {
            How::CpuSets => control::place_cpu_sets(
                target,
                cpus,
                ours.filter(|w| !w.strict).map(|w| w.cpus.as_slice()),
            ),
            How::Affinity { group, mask } => {
                control::place_affinity(target, group, mask, ours.and_then(|w| w.affinity))
            }
        }
        .map_err(|e| e.to_string())
    }

    fn release(&mut self, written: &Written) -> Result<(), String> {
        let result = match (written.strict, written.affinity) {
            (true, Some((ours, original))) => {
                control::release_affinity(&written.target, ours, original)
            }
            // Recorded before a write that never completed.
            (true, None) => Ok(()),
            (false, _) => control::release_cpu_sets(&written.target, &written.cpus),
        };
        match result {
            Ok(())
            | Err(control::ControlError::NotFound { .. } | control::ControlError::Stale { .. }) => {
                Ok(())
            }
            Err(e) => Err(e.to_string()),
        }
    }
}

/// What was last said about the plan, so each change is said once.
#[derive(Debug, Default)]
struct Reported {
    splits: Vec<Split>,
    reservations: Vec<Reservation>,
    notes: Vec<String>,
}

/// The writes a crash must not leave behind: the whole of them at `path`, as
/// of the last time it was written, and in the journal beside it one line for
/// each write since. While the machine is overloaded new processes are placed
/// every second or two, and the whole record is hundreds of kilobytes. What
/// was released meanwhile stays recorded until the next whole write; giving
/// it back again does nothing.
struct Record {
    path: PathBuf,
    /// The record holds something else than what is placed now.
    outdated: bool,
    /// The last whole write failed: not tried again at once.
    failed: bool,
    /// When a tick last wrote it whole.
    whole_at: Option<Instant>,
    #[cfg(test)]
    wholes: usize,
    #[cfg(test)]
    additions: usize,
}

impl Record {
    fn new(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            outdated: false,
            failed: false,
            whole_at: None,
            #[cfg(test)]
            wholes: 0,
            #[cfg(test)]
            additions: 0,
        }
    }

    fn journal(path: &Path) -> PathBuf {
        path.with_extension("jsonl")
    }

    /// Everything recorded, oldest first, each write once. A line cut short
    /// by a crash was not followed by its write.
    fn read(path: &Path) -> Vec<Written> {
        let mut all: Vec<Written> = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let added = std::fs::read(Self::journal(path)).unwrap_or_default();
        all.extend(
            added
                .split(|b| *b == b'\n')
                .filter_map(|line| serde_json::from_slice::<Written>(line).ok()),
        );
        let mut seen = HashSet::new();
        all.retain(|w| {
            seen.insert((
                w.target.pid,
                w.target.create_time,
                w.cpus.clone(),
                w.affinity,
                w.strict,
            ))
        });
        all
    }

    /// Writes the whole record, `written` and `replaced`, which empties the
    /// journal.
    fn write(&mut self, written: &HashMap<Key, Written>, replaced: &[&Written]) {
        #[cfg(test)]
        {
            self.wholes += 1;
        }
        let written: Vec<&Written> = written.values().chain(replaced.iter().copied()).collect();
        let result = serde_json::to_vec(&written)
            .map_err(std::io::Error::other)
            .and_then(|bytes| {
                let temp = self.path.with_extension("json.tmp");
                std::fs::write(&temp, bytes)?;
                std::fs::rename(&temp, &self.path)?;
                match std::fs::remove_file(Self::journal(&self.path)) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                    _ => Ok(()),
                }
            });
        self.failed = result.is_err();
        self.outdated = self.failed || !replaced.is_empty();
        if let Err(e) = result {
            tracing::warn!(error = %e, "placement record not written");
        }
    }

    /// Adds `new` to the journal.
    fn add<'a>(&mut self, new: impl IntoIterator<Item = &'a Written>) -> std::io::Result<()> {
        #[cfg(test)]
        {
            self.additions += 1;
        }
        self.outdated = true;
        // The line break comes first: after a line cut short, the next one
        // is still read.
        let mut lines = Vec::new();
        for w in new {
            lines.push(b'\n');
            serde_json::to_writer(&mut lines, w)?;
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(Self::journal(&self.path))?
            .write_all(&lines)
    }
}

pub struct Rescue {
    policy: RescueCore,
    topology: Option<Topology>,
    split: Option<RescueSplit>,
    placer: Placer,
    dry_run: bool,
    events: EventLog,
    writer: Box<dyn CpuWriter>,
    written: HashMap<Key, Written>,
    /// Refused, or confined by their own choice: left alone, and why.
    own: HashMap<Key, (ProcessRef, String)>,
    /// Where writes are recorded; `None` in tests that need no record.
    record: Option<Record>,
    reported: Reported,
}

impl Rescue {
    pub fn new(cfg: ReserveConfig, dry_run: bool, events: EventLog) -> Self {
        Self::with(
            cfg,
            dry_run,
            events,
            wtm_core::cpu::topology().ok(),
            Box::new(System),
        )
    }

    fn with(
        cfg: ReserveConfig,
        dry_run: bool,
        events: EventLog,
        topology: Option<Topology>,
        writer: Box<dyn CpuWriter>,
    ) -> Self {
        let split = topology.as_ref().and_then(Topology::rescue_split);
        if split.is_none() && cfg.rescue_core {
            events.warn(None, "rescue core unavailable on this processor layout");
        }
        Self {
            policy: RescueCore::new(cfg),
            topology,
            split,
            placer: Placer::default(),
            dry_run,
            events,
            writer,
            written: HashMap::new(),
            own: HashMap::new(),
            record: None,
            reported: Reported::default(),
        }
    }

    /// Gives back what a previous run recorded and did not undo (it
    /// crashed or was killed), then records this run's writes at `path`.
    pub fn recover(&mut self, path: &Path) {
        let mut given_back = HashSet::new();
        for w in Record::read(path) {
            // The creation time in `target` makes a reused PID fail.
            match self.writer.release(&w) {
                Ok(()) => {
                    given_back.insert((w.target.pid, w.target.create_time));
                }
                Err(error) => {
                    let key = (w.target.pid, w.target.create_time);
                    tracing::warn!(pid = key.0, %error, "placement recovery deferred");
                    self.written.insert(key, w);
                }
            }
        }
        let given_back = given_back.len();
        if given_back > 0 {
            self.events.info(
                None,
                format!("every core given back to {given_back} apps placed before a restart"),
            );
        }
        self.record = Some(Record::new(path));
        self.save();
    }

    /// Writes the whole record of what is placed now.
    fn save(&mut self) {
        if let Some(record) = &mut self.record {
            record.write(&self.written, &[]);
        }
    }

    /// Records the writes for `keys` that are about to be made, beside what
    /// they replace: whichever of the two a crash leaves on a process is given
    /// back.
    fn save_added(&mut self, keys: &[Key], replaced: &[&Written]) {
        let Some(record) = &mut self.record else {
            return;
        };
        let new = keys.iter().filter_map(|k| self.written.get(k));
        if let Err(e) = record.add(new) {
            tracing::warn!(error = %e, "placement journal not written");
            record.write(&self.written, replaced);
        }
    }

    /// Writes the whole record when it is outdated and was not written for a
    /// while, or nothing is placed any more.
    fn save_if_due(&mut self, now: Instant) {
        if let Some(record) = &mut self.record
            && record.outdated
            && ((self.written.is_empty() && !record.failed)
                || record
                    .whole_at
                    .is_none_or(|at| now.saturating_duration_since(at) >= WHOLE_EVERY))
        {
            record.whole_at = Some(now);
            record.write(&self.written, &[]);
        }
    }

    /// Keep ownership and the rollback record until the writer resolves it.
    fn release_written(&mut self, key: Key) -> Option<Written> {
        let written = self.written.get(&key)?;
        if let Err(error) = self.writer.release(written) {
            tracing::debug!(pid = key.0, %error, "placement release deferred");
            return None;
        }
        self.written.remove(&key)
    }

    pub fn configure(&mut self, cfg: ReserveConfig, dry_run: bool) {
        if dry_run != self.dry_run {
            if self.policy.engaged() {
                // Hand the core back under the old mode, engage afresh under the new.
                self.policy.set_config(ReserveConfig {
                    rescue_core: false,
                    ..cfg.clone()
                });
                self.policy.tick(Instant::now(), 0.0);
            }
            self.release_all("configuration changed");
        }
        self.dry_run = dry_run;
        self.policy.set_config(cfg);
        // Programs the new settings leave alone (newly exempt) get every
        // core back now, not when the load recovers.
        let cfg = self.policy.config().clone();
        let freed: Vec<Key> = self
            .written
            .iter()
            .filter(|(_, w)| w.rescue && !w.entries && !cfg.confines(w.target.pid, &w.target.name))
            .map(|(k, _)| *k)
            .collect();
        for key in freed {
            self.release_written(key);
        }
        self.save();
    }

    /// Replaces the `[[pin]]`, `[[separate]]` and `[[reserve_cores]]`
    /// entries; the next tick applies them.
    pub fn set_placement(&mut self, config: PlacementConfig) {
        if config != *self.placer.config() {
            self.own.clear();
            self.placer.set_config(config);
        }
    }

    /// The processors and where each placed process runs, for clients.
    pub fn placement_status(&self) -> Option<PlacementStatus> {
        let topology = self.topology.clone()?;
        let mut placed: Vec<PlacedProcess> = self
            .written
            .values()
            .map(|w| PlacedProcess {
                target: w.target.clone(),
                cpus: w.cpus.clone(),
                strict: w.strict,
                why: w.why.clone(),
            })
            .collect();
        placed.sort_by_key(|p| (p.target.pid, p.target.create_time));
        let mut left_alone: Vec<(ProcessRef, String)> = self.own.values().cloned().collect();
        left_alone.sort_by_key(|(t, _)| (t.pid, t.create_time));
        Some(PlacementStatus {
            topology,
            placed,
            splits: self.reported.splits.clone(),
            reservations: self.reported.reservations.clone(),
            notes: self.reported.notes.clone(),
            left_alone,
            dry_run: self.dry_run,
        })
    }

    /// What clients show while the rescue core is engaged.
    pub fn summary(&self) -> Option<RescueStatus> {
        let split = self.split.as_ref().filter(|_| self.policy.engaged())?;
        Some(RescueStatus {
            cpus: split.reserved_indices.clone(),
            moved: self.written.values().filter(|w| w.rescue).count(),
        })
    }

    /// `live` holds the processes running in `snap`.
    #[cfg(test)]
    pub fn tick(&mut self, now: Instant, snap: &Snapshot, live: &HashSet<Key>) {
        self.tick_with(now, snap, live, &mut |_, _| None);
    }

    /// Updates placement for the live processes in the snapshot.
    /// `lookup` resolves image paths and command lines for matching pins.
    pub fn tick_with(
        &mut self,
        now: Instant,
        snap: &Snapshot,
        live: &HashSet<Key>,
        lookup: &mut dyn FnMut(&ProcessInfo, Detail) -> Option<String>,
    ) {
        let Some(topology) = self.topology.clone() else {
            return;
        };
        let step = match &self.split {
            Some(split) => {
                let step = self.policy.tick(now, snap.system.cpu_percent);
                if step == Some(RescueStep::Engage) {
                    self.events
                        .alert(None, overload_alert(&cpu_list(split), self.dry_run));
                }
                step
            }
            None => None,
        };
        // Exits alone do not rewrite the record: giving back a process that is
        // gone does nothing, and the next change leaves it out.
        self.written.retain(|k, _| live.contains(k));
        self.own.retain(|k, _| live.contains(k));
        let mut changed = false;

        let engaged = self.policy.engaged() && !self.dry_run;
        let rescue: Option<Vec<u32>> = self
            .split
            .as_ref()
            .filter(|_| engaged)
            .map(|s| s.reserved.clone());
        let cfg = self.policy.config().clone();
        let untouchable = |p: &ProcessInfo| ReserveConfig::untouchable(p.pid, &p.name);
        let keeps_all = |p: &ProcessInfo| cfg.exempts(&p.name);
        let own: HashSet<Key> = self.own.keys().copied().collect();
        let inputs = Inputs {
            now,
            topology: &topology,
            processes: &snap.processes,
            own_choice: &own,
            rescue: rescue.as_deref(),
            untouchable: &untouchable,
            keeps_all: &keeps_all,
        };
        let plan = self.placer.plan(&inputs, lookup);
        self.report(&topology, &plan.splits, &plan.reservations, &plan.notes);
        if self.dry_run {
            self.release_all("dry run");
            return;
        }

        // Let go of what the plan no longer places.
        let mut handed_back = 0;
        let gone: Vec<Key> = self
            .written
            .keys()
            .filter(|k| !plan.placements.contains_key(k))
            .copied()
            .collect();
        for key in gone {
            if let Some(w) = self.release_written(key) {
                handed_back += usize::from(w.rescue);
                changed = true;
            }
        }

        let by_key: HashMap<Key, &ProcessInfo> = snap
            .processes
            .iter()
            .map(|p| ((p.pid, p.create_time), p))
            .collect();
        let mut keys: Vec<&Key> = plan.placements.keys().collect();
        keys.sort_unstable();
        let mut writes = 0;
        let mut batch: Vec<(Key, Written, How, Option<Written>)> = Vec::new();
        for key in keys {
            let placement = &plan.placements[key];
            if self.own.contains_key(key) {
                continue;
            }
            let how = how(&topology, placement);
            let wanted = written(by_key[key], placement, how);
            // The same processors for other reasons: only the record changes.
            if let Some(w) = self.written.get_mut(key)
                && w.cpus == wanted.cpus
                && w.strict == wanted.strict
            {
                if (w.rescue, w.entries, &w.why) != (wanted.rescue, wanted.entries, &wanted.why) {
                    (w.rescue, w.entries) = (wanted.rescue, wanted.entries);
                    w.why = wanted.why;
                    changed = true;
                }
                continue;
            }
            if writes >= PER_TICK {
                break;
            }
            writes += 1;
            // Switching between CPU Sets and affinity: undo the other first.
            let mut ours = self.written.get(key).cloned();
            if ours.as_ref().is_some_and(|w| w.strict != wanted.strict) {
                if self.release_written(*key).is_none() {
                    continue;
                }
                ours = None;
            }
            batch.push((*key, wanted, how, ours));
        }

        // Recorded before anything is written, so a crash in between still
        // gives it back. Once for the whole batch: the rescue core moves every
        // process at the moment the machine is overloaded, and a record per
        // process would add hundreds of file writes to that load.
        if !batch.is_empty() {
            changed = true;
            for (key, wanted, how, ours) in &batch {
                let affinity = match (*how, ours.as_ref().and_then(|w| w.affinity)) {
                    (How::Affinity { mask, .. }, Some((_, original))) => {
                        Some((mask & original, original))
                    }
                    (_, affinity) => affinity,
                };
                self.written.insert(
                    *key,
                    Written {
                        affinity,
                        ..wanted.clone()
                    },
                );
            }
            let keys: Vec<Key> = batch.iter().map(|b| b.0).collect();
            let replaced: Vec<&Written> = batch.iter().filter_map(|b| b.3.as_ref()).collect();
            self.save_added(&keys, &replaced);
        }
        for i in 0..batch.len() {
            let (key, wanted, how, ours) = batch[i].clone();
            match self
                .writer
                .place(&wanted.target, &wanted.cpus, how, ours.as_ref())
            {
                Ok(Placed::Done { affinity }) => {
                    self.written.insert(key, Written { affinity, ..wanted });
                    // The mask to put back is known only now.
                    if affinity.is_some() {
                        let remaining: Vec<&Written> =
                            batch[i + 1..].iter().filter_map(|b| b.3.as_ref()).collect();
                        self.save_added(&[key], &remaining);
                    }
                }
                Ok(Placed::OwnChoice) => {
                    self.written.remove(&key);
                    let why = "chose its own processors".to_owned();
                    self.own.insert(key, (wanted.target, why));
                }
                Err(e) => {
                    // A failed update can leave the previous placement in force.
                    match ours {
                        Some(previous) => {
                            self.written.insert(key, previous);
                        }
                        None => {
                            self.written.remove(&key);
                        }
                    }
                    self.own.insert(key, (wanted.target, e));
                }
            }
        }
        if changed && let Some(record) = &mut self.record {
            record.outdated = true;
        }
        self.save_if_due(now);
        if step == Some(RescueStep::Release)
            && let Some(split) = &self.split
        {
            self.events.info(
                None,
                format!(
                    "load recovered: CPUs {} handed back to {handed_back} apps",
                    cpu_list(split)
                ),
            );
        }
    }

    /// Says what changed in the plan: splits and reservations that start,
    /// change or end, and entries that cannot be met.
    fn report(
        &mut self,
        topology: &Topology,
        splits: &[Split],
        reservations: &[Reservation],
        notes: &[String],
    ) {
        let would = if self.dry_run { " (dry run)" } else { "" };
        for s in splits {
            if !self.reported.splits.contains(s) {
                // Which processors each got is on the Cores page.
                let apps: Vec<&str> = s.parts.iter().map(|(app, _)| app.as_str()).collect();
                self.events.info(
                    None,
                    format!(
                        "keep apart '{}'{would}: cores split between {}",
                        s.entry,
                        apps.join(", ")
                    ),
                );
            }
        }
        for s in &self.reported.splits {
            if !splits.iter().any(|n| n.entry == s.entry) {
                self.events
                    .info(None, format!("keep apart '{}' ended", s.entry));
            }
        }
        for r in reservations {
            if !self.reported.reservations.contains(r) {
                self.events.info(
                    None,
                    format!(
                        "reserve cores '{}'{would}: CPUs {} kept for its app",
                        r.entry,
                        wtm_policy::processor_numbers(topology, &r.cpus)
                    ),
                );
            }
        }
        for r in &self.reported.reservations {
            if !reservations.iter().any(|n| n.entry == r.entry) {
                self.events
                    .info(None, format!("reserve cores '{}' released", r.entry));
            }
        }
        for note in notes {
            if !self.reported.notes.contains(note) {
                self.events.warn(None, note.clone());
            }
        }
        self.reported = Reported {
            splits: splits.to_vec(),
            reservations: reservations.to_vec(),
            notes: notes.to_vec(),
        };
    }

    /// Gives every placed process every core back.
    pub fn release_all(&mut self, reason: &str) {
        self.own.clear();
        let keys: Vec<Key> = self.written.keys().copied().collect();
        let mut rescued = 0;
        let mut count = 0;
        for key in keys {
            if let Some(w) = self.release_written(key) {
                rescued += usize::from(w.rescue);
                count += 1;
            }
        }
        if count == 0 {
            return;
        }
        self.save();
        match &self.split {
            Some(split) if rescued == count => self.events.info(
                None,
                format!(
                    "{reason}: CPUs {} handed back to {count} apps",
                    cpu_list(split)
                ),
            ),
            _ => self.events.info(
                None,
                format!("{reason}: every core given back to {count} apps"),
            ),
        }
    }
}

/// How `placement` is written: hard affinity when it asks for it and its
/// processors share a group, CPU Sets otherwise.
fn how(topology: &Topology, placement: &Placement) -> How {
    if !placement.strict {
        return How::CpuSets;
    }
    let cpus: Vec<_> = topology
        .cpus
        .iter()
        .filter(|c| placement.cpus.contains(&c.id) && c.index < 64)
        .collect();
    match cpus.first() {
        Some(first) if cpus.iter().all(|c| c.group == first.group) => How::Affinity {
            group: first.group,
            mask: cpus.iter().fold(0u64, |m, c| m | (1u64 << c.index)),
        },
        _ => How::CpuSets,
    }
}

/// What writing `placement` to `p` records.
fn written(p: &ProcessInfo, placement: &Placement, how: How) -> Written {
    Written {
        target: ProcessRef::from(p),
        cpus: placement.cpus.clone(),
        affinity: None,
        strict: matches!(how, How::Affinity { .. }),
        rescue: placement.why.contains(&Why::Rescue),
        entries: placement.why.iter().any(|w| *w != Why::Rescue),
        why: placement.why.iter().map(Why::to_string).collect(),
    }
}

/// The reserved processors by number, "14, 15": the message around it names
/// them, so every language can translate the sentence whole.
fn cpu_list(split: &RescueSplit) -> String {
    let list: Vec<_> = split.reserved_indices.iter().map(u8::to_string).collect();
    list.join(", ")
}

/// The alert when the CPU is overloaded. These are fixed sentences with only
/// the CPU list as a value, so the GUI finds them in the language catalogs
/// (`CPU overloaded: CPUs {0} kept free for RustWTM and Windows`).
fn overload_alert(cpus: &str, dry_run: bool) -> String {
    if dry_run {
        format!("CPU overloaded (dry run): CPUs {cpus} would be kept free for RustWTM and Windows")
    } else {
        format!("CPU overloaded: CPUs {cpus} kept free for RustWTM and Windows")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn tick(r: &mut Rescue, now: Instant, snap: &Snapshot) {
        let live = snap
            .processes
            .iter()
            .map(|p| (p.pid, p.create_time))
            .collect();
        r.tick(now, snap, &live);
    }

    fn snapshot(cpu: f32, procs: Vec<wtm_core::ProcessInfo>) -> Snapshot {
        let mut s = wtm_core::Sampler::new().sample().unwrap();
        s.system.cpu_percent = cpu;
        s.processes = procs;
        s
    }

    /// The GUI translates these two sentences from its catalogs, so their
    /// wording has to stay as the catalogs have it.
    #[test]
    fn the_overload_alert_is_one_of_two_fixed_sentences() {
        assert_eq!(
            overload_alert("14, 15", false),
            "CPU overloaded: CPUs 14, 15 kept free for RustWTM and Windows"
        );
        assert_eq!(
            overload_alert("7", true),
            "CPU overloaded (dry run): CPUs 7 would be kept free for RustWTM and Windows"
        );
    }

    #[test]
    fn engages_confines_new_processes_and_releases() {
        // An installed RustWTM service runs its own rescue core and can give
        // the new `ping` its processors at any poll, between this test's
        // release and its checks. Only a machine without it is deterministic.
        if wtm_sys::services::service_pid(wtm_ipc::SERVICE_NAME).is_some() {
            eprintln!("skipped: the installed RustWTM service would compete for ping");
            return;
        }
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let live = wtm_core::Sampler::new().sample().unwrap();
        let ping = live
            .processes
            .iter()
            .find(|p| p.pid == pid)
            .unwrap()
            .clone();
        let events = EventLog::default();
        let cfg = ReserveConfig {
            sustain_secs: 0,
            release_secs: 0,
            ..ReserveConfig::default()
        };
        let mut r = Rescue::new(cfg.clone(), false, events.clone());
        if r.split.is_none() {
            let _ = child.kill();
            let _ = child.wait();
            return; // single-processor runner
        }
        let others = r.split.clone().unwrap().others;
        let sets = |pid| {
            let h = wtm_sys::control::ProcessHandle::open(pid, wtm_sys::control::Access::QUERY)
                .unwrap();
            h.default_cpu_sets().unwrap()
        };
        let t = Instant::now();
        tick(&mut r, t, &snapshot(99.0, vec![ping.clone()]));
        // On a busy developer machine the installed RustWTM service may
        // place the new ping first; this rescue then rightly leaves it be.
        if r.own.contains_key(&(pid, ping.create_time)) {
            eprintln!("skipped: another placer gave ping its processors first");
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        assert_eq!(sets(pid).len(), others.len());
        assert_eq!(r.summary().unwrap().moved, 1);

        tick(
            &mut r,
            t + Duration::from_secs(1),
            &snapshot(10.0, vec![ping.clone()]),
        );
        assert!(sets(pid).is_empty());
        assert!(r.summary().is_none());

        // Dry run only reports.
        r.configure(cfg, true);
        tick(
            &mut r,
            t + Duration::from_secs(2),
            &snapshot(99.0, vec![ping]),
        );
        assert!(sets(pid).is_empty());
        assert_eq!(r.summary().unwrap().moved, 0);
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn names_reserved_processors() {
        let one = RescueSplit {
            reserved: vec![7],
            others: vec![],
            reserved_indices: vec![7],
        };
        assert_eq!(cpu_list(&one), "7");
        let two = RescueSplit {
            reserved_indices: vec![14, 15],
            ..one
        };
        assert_eq!(cpu_list(&two), "14, 15");
    }

    #[test]
    fn a_program_exempted_while_engaged_gets_every_core_back_at_once() {
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let ping = crate::test_util::wait_for("ping sampled", || {
            wtm_core::Sampler::new()
                .sample()
                .unwrap()
                .processes
                .into_iter()
                .find(|p| p.pid == pid)
        });
        let cfg = |exempt: &[&str]| ReserveConfig {
            sustain_secs: 0,
            release_secs: 0,
            exempt: exempt.iter().map(|s| (*s).to_owned()).collect(),
            ..ReserveConfig::default()
        };
        let mut r = Rescue::new(cfg(&[]), false, EventLog::default());
        if r.split.is_some() {
            let sets = || {
                wtm_sys::control::ProcessHandle::open(pid, wtm_sys::control::Access::QUERY)
                    .unwrap()
                    .default_cpu_sets()
                    .unwrap()
                    .len()
            };
            let t = Instant::now();
            tick(&mut r, t, &snapshot(99.0, vec![ping.clone()]));
            assert!(sets() > 0);
            r.configure(cfg(&["PING.EXE"]), false);
            assert_eq!(sets(), 0);
            tick(
                &mut r,
                t + Duration::from_secs(1),
                &snapshot(99.0, vec![ping]),
            );
            assert_eq!(sets(), 0);
            assert_eq!(r.summary().unwrap().moved, 0);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(test)]
mod placement_tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use wtm_core::cpu::LogicalCpu;

    /// Records what would be written; refuses the PIDs in `own`.
    #[derive(Clone, Default)]
    struct Fake {
        log: Arc<Mutex<Vec<String>>>,
        own: Arc<Mutex<HashSet<u32>>>,
        fail_place: Arc<Mutex<HashSet<u32>>>,
        fail_release: Arc<Mutex<HashSet<u32>>>,
    }

    impl Fake {
        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.log.lock().unwrap())
        }
    }

    impl CpuWriter for Fake {
        fn place(
            &mut self,
            target: &ProcessRef,
            cpus: &[u32],
            how: How,
            ours: Option<&Written>,
        ) -> Result<Placed, String> {
            if self.own.lock().unwrap().contains(&target.pid) {
                return Ok(Placed::OwnChoice);
            }
            let again = if ours.is_some() { " again" } else { "" };
            self.log
                .lock()
                .unwrap()
                .push(format!("place {}{again} {cpus:?} {how:?}", target.pid));
            if self.fail_place.lock().unwrap().contains(&target.pid) {
                return Err("placement refused".into());
            }
            Ok(Placed::Done {
                affinity: match how {
                    How::Affinity { mask, .. } => Some((mask, 0xfff)),
                    How::CpuSets => None,
                },
            })
        }

        fn release(&mut self, written: &Written) -> Result<(), String> {
            self.log
                .lock()
                .unwrap()
                .push(format!("release {}", written.target.pid));
            if self
                .fail_release
                .lock()
                .unwrap()
                .contains(&written.target.pid)
            {
                Err("release refused".into())
            } else {
                Ok(())
            }
        }
    }

    /// Four P-cores with two threads each (ids 256-263), four E-cores
    /// (ids 264-267).
    fn hybrid() -> Topology {
        let cpu = |i: u8, core: u8, class: u8| LogicalCpu {
            id: 256 + u32::from(i),
            group: 0,
            index: i,
            core,
            efficiency_class: class,
            parked: false,
            reserved_elsewhere: false,
        };
        let mut cpus: Vec<_> = (0..8).map(|i| cpu(i, i / 2, 1)).collect();
        cpus.extend((8..12).map(|i| cpu(i, i - 4, 0)));
        Topology { cpus }
    }

    fn proc(pid: u32, name: &str) -> ProcessInfo {
        ProcessInfo {
            io: Default::default(),
            cycle_percent: 0.0,
            pid,
            parent_pid: 1,
            name: name.into(),
            cpu_percent: 0.0,
            cpu_time: Duration::ZERO,
            working_set: 0,
            private_working_set: 0,
            private_bytes: 0,
            thread_count: 1,
            handle_count: 1,
            session_id: 1,
            base_priority: 8,
            gpu_percent: 0.0,
            gpu_memory: 0,
            io_read_rate: 0.0,
            io_write_rate: 0.0,
            net_rx_rate: 0.0,
            net_tx_rate: 0.0,
            suspended: false,
            create_time: i64::from(pid),
            memory: Default::default(),
            gpu_detail: Default::default(),
        }
    }

    fn snapshot(cpu: f32, procs: Vec<ProcessInfo>) -> Snapshot {
        Snapshot {
            interval: None,
            system: wtm_core::SystemStats {
                cpu_percent: cpu,
                ..Default::default()
            },
            processes: procs,
            net_traced: false,
            taken_at_ms: 0,
        }
    }

    fn tick(r: &mut Rescue, now: Instant, snap: &Snapshot) {
        let live = snap
            .processes
            .iter()
            .map(|p| (p.pid, p.create_time))
            .collect();
        r.tick(now, snap, &live);
    }

    fn placement(toml: &str) -> PlacementConfig {
        wtm_policy::Config::from_toml(toml).unwrap().placement()
    }

    const SEPARATE: &str = r#"
        [[separate]]
        name = "Game and stream"
        apps = ["game.exe", "obs64.exe"]
        hold_secs = 0
    "#;

    const PIN: &str = r#"
        [[pin]]
        name = "Pinned"
        match = { name = "a.exe" }
        cores = "0-1"
    "#;

    fn rescue(fake: &Fake, events: &EventLog) -> Rescue {
        let cfg = ReserveConfig {
            rescue_core: false,
            ..ReserveConfig::default()
        };
        Rescue::with(
            cfg,
            false,
            events.clone(),
            Some(hybrid()),
            Box::new(fake.clone()),
        )
    }

    fn messages(events: &EventLog) -> Vec<String> {
        events.after(0).into_iter().map(|e| e.message).collect()
    }

    fn record_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "rustwtm-placement-{}-{name}.json",
            std::process::id()
        ))
    }

    fn recorded(path: &Path) -> Vec<Written> {
        Record::read(path)
    }

    #[test]
    fn audit_placement_keeps_a_failed_restart_restore_for_the_next_tick() {
        let fake = Fake::default();
        let path = record_path("restart-retry");
        let t = Instant::now();
        let snap = snapshot(10.0, vec![proc(10, "a.exe")]);
        let events = EventLog::default();
        let mut first = rescue(&fake, &events);
        first.recover(&path);
        first.set_placement(placement(PIN));
        tick(&mut first, t, &snap);
        let original = recorded(&path);
        assert_eq!(original.len(), 1);
        drop(first);

        fake.take();
        fake.fail_release.lock().unwrap().insert(10);
        let mut next = rescue(&fake, &events);
        next.recover(&path);
        assert_eq!(fake.take(), ["release 10"]);
        assert_eq!(recorded(&path), original);
        fake.fail_release.lock().unwrap().clear();
        tick(&mut next, t + Duration::from_secs(1), &snap);
        assert_eq!(fake.take(), ["release 10"]);
        assert!(recorded(&path).is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn audit_placement_waits_for_release_before_switching_methods() {
        let fake = Fake::default();
        let mut r = rescue(&fake, &EventLog::default());
        let t = Instant::now();
        let snap = snapshot(10.0, vec![proc(10, "a.exe")]);
        r.set_placement(placement(PIN));
        tick(&mut r, t, &snap);
        fake.take();

        fake.fail_release.lock().unwrap().insert(10);
        r.set_placement(placement(&format!("{PIN}\nstrict = true")));
        tick(&mut r, t + Duration::from_secs(1), &snap);
        assert_eq!(fake.take(), ["release 10"]);
        assert!(!r.placement_status().unwrap().placed[0].strict);

        fake.fail_release.lock().unwrap().clear();
        tick(&mut r, t + Duration::from_secs(2), &snap);
        assert_eq!(
            fake.take(),
            [
                "release 10",
                "place 10 [256, 257] Affinity { group: 0, mask: 3 }"
            ]
        );
        assert!(r.placement_status().unwrap().placed[0].strict);
    }

    #[test]
    fn audit_placement_restores_the_last_successful_placement_after_a_failed_update() {
        let fake = Fake::default();
        let mut r = rescue(&fake, &EventLog::default());
        let t = Instant::now();
        let snap = snapshot(10.0, vec![proc(10, "a.exe")]);
        r.set_placement(placement(PIN));
        tick(&mut r, t, &snap);
        let original = r.placement_status().unwrap().placed[0].cpus.clone();

        fake.fail_place.lock().unwrap().insert(10);
        r.set_placement(placement(&PIN.replace("0-1", "8-9")));
        tick(&mut r, t + Duration::from_secs(1), &snap);
        let status = r.placement_status().unwrap();
        assert_eq!(
            status.placed.first().map(|p| p.cpus.as_slice()),
            Some(original.as_slice())
        );
        fake.take();
        tick(&mut r, t + Duration::from_secs(2), &snap);
        assert_eq!(fake.take(), ["release 10"]);
        assert!(r.placement_status().unwrap().placed.is_empty());
    }

    #[test]
    fn a_split_is_written_once_and_undone_when_it_ends() {
        let fake = Fake::default();
        let events = EventLog::default();
        let mut r = rescue(&fake, &events);
        r.set_placement(placement(SEPARATE));
        let both = snapshot(10.0, vec![proc(10, "game.exe"), proc(20, "obs64.exe")]);
        let t = Instant::now();
        tick(&mut r, t, &both);
        assert_eq!(
            fake.take(),
            [
                "place 10 [256, 257, 258, 259, 260, 261, 262, 263] CpuSets",
                "place 20 [264, 265, 266, 267] CpuSets",
            ]
        );
        assert!(
            messages(&events)
                .iter()
                .any(|m| m
                    == "keep apart 'Game and stream': cores split between game.exe, obs64.exe"),
            "{:?}",
            messages(&events)
        );
        // Nothing changed: nothing written.
        tick(&mut r, t + Duration::from_secs(1), &both);
        assert!(fake.take().is_empty());

        // The stream exits: the game gets every core back.
        tick(
            &mut r,
            t + Duration::from_secs(2),
            &snapshot(10.0, vec![proc(10, "game.exe")]),
        );
        assert_eq!(fake.take(), ["release 10"]);
        assert!(
            messages(&events)
                .iter()
                .any(|m| m.contains("keep apart 'Game and stream' ended")),
        );
        assert!(r.written.is_empty());
    }

    #[test]
    fn a_process_that_chose_its_own_cores_is_not_asked_again() {
        let fake = Fake::default();
        fake.own.lock().unwrap().insert(20);
        let mut r = rescue(&fake, &EventLog::default());
        r.set_placement(placement(SEPARATE));
        let both = snapshot(10.0, vec![proc(10, "game.exe"), proc(20, "obs64.exe")]);
        let t = Instant::now();
        tick(&mut r, t, &both);
        assert_eq!(fake.take().len(), 1, "the game placed, the stream refused");
        // Next tick the stream is left out of the split: the game alone
        // keeps every core.
        tick(&mut r, t + Duration::from_secs(1), &both);
        assert_eq!(fake.take(), ["release 10"]);
    }

    #[test]
    fn the_status_says_where_each_process_runs_and_why() {
        let fake = Fake::default();
        fake.own.lock().unwrap().insert(30);
        let mut r = rescue(&fake, &EventLog::default());
        r.set_placement(placement(&format!(
            "{SEPARATE}
[[pin]]
name = \"Other\"
match = {{ name = \"other.exe\" }}
cores = 1"
        )));
        tick(
            &mut r,
            Instant::now(),
            &snapshot(
                10.0,
                vec![
                    proc(10, "game.exe"),
                    proc(20, "obs64.exe"),
                    proc(30, "other.exe"),
                ],
            ),
        );
        let status = r.placement_status().unwrap();
        assert_eq!(status.topology, hybrid());
        let game = &status.placed[0];
        assert_eq!(
            (game.target.pid, game.why.clone(), game.cpus.len()),
            (10, vec!["keep apart 'Game and stream'".to_owned()], 8)
        );
        assert_eq!(status.splits.len(), 1);
        assert_eq!(
            status.left_alone,
            [(
                ProcessRef::from(&proc(30, "other.exe")),
                "chose its own processors".to_owned()
            )]
        );
        assert!(!status.dry_run);
    }

    #[test]
    fn strict_entries_write_hard_affinity_in_one_group() {
        let fake = Fake::default();
        let mut r = rescue(&fake, &EventLog::default());
        r.set_placement(placement(
            "[[pin]]\nname = \"Hard\"\nmatch = { name = \"a.exe\" }\ncores = \"8-9\"\nstrict = true",
        ));
        tick(
            &mut r,
            Instant::now(),
            &snapshot(10.0, vec![proc(10, "a.exe")]),
        );
        assert_eq!(
            fake.take(),
            ["place 10 [264, 265] Affinity { group: 0, mask: 768 }"]
        );
        assert_eq!(r.written[&(10, 10)].affinity, Some((768, 0xfff)));
    }

    #[test]
    fn dry_run_writes_nothing_and_says_what_it_would_do() {
        let fake = Fake::default();
        let events = EventLog::default();
        let mut r = rescue(&fake, &events);
        r.configure(
            ReserveConfig {
                rescue_core: false,
                ..ReserveConfig::default()
            },
            true,
        );
        r.set_placement(placement(SEPARATE));
        tick(
            &mut r,
            Instant::now(),
            &snapshot(10.0, vec![proc(10, "game.exe"), proc(20, "obs64.exe")]),
        );
        assert!(fake.take().is_empty());
        assert!(
            messages(&events).iter().any(|m| m
                == "keep apart 'Game and stream' (dry run): cores split between game.exe, obs64.exe"),
            "{:?}",
            messages(&events)
        );
    }

    #[test]
    fn a_huge_process_count_is_placed_over_several_ticks() {
        let fake = Fake::default();
        let mut r = rescue(&fake, &EventLog::default());
        r.set_placement(placement(
            "[[reserve_cores]]\nname = \"Audio\"\napp = \"reaper.exe\"\ncores = 1\nhold_secs = 0",
        ));
        const ELIGIBLE: usize = 700;
        let self_pid = std::process::id();
        let mut pids = (1000..=1700).filter(|pid| *pid != self_pid);
        // Include the protected test process alongside 700 eligible fixtures.
        let mut procs = vec![
            proc(pids.next().unwrap(), "reaper.exe"),
            proc(self_pid, "worker.exe"),
        ];
        procs.extend(pids.take(ELIGIBLE - 1).map(|pid| proc(pid, "worker.exe")));
        let snap = snapshot(10.0, procs);
        let t = Instant::now();
        tick(&mut r, t, &snap);
        assert_eq!(fake.take().len(), PER_TICK);
        tick(&mut r, t + Duration::from_secs(1), &snap);
        assert_eq!(fake.take().len(), ELIGIBLE - PER_TICK);
    }

    #[test]
    fn a_batch_is_recorded_as_a_whole_and_exits_write_nothing() {
        let dir = std::env::temp_dir().join(format!("rustwtm-batch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("placement.json");
        let _ = std::fs::remove_file(&path);
        let fake = Fake::default();
        let mut r = rescue(&fake, &EventLog::default());
        r.recover(&path);
        r.set_placement(placement(
            "[[reserve_cores]]\nname = \"Audio\"\napp = \"reaper.exe\"\ncores = 1\nhold_secs = 0",
        ));
        let mut procs = vec![proc(1_000_000, "reaper.exe")];
        procs.extend((1_000_001..1_000_200).map(|pid| proc(pid, "worker.exe")));
        let t = Instant::now();
        let saved = |r: &Rescue| {
            let record = r.record.as_ref().unwrap();
            (record.additions, record.wholes)
        };
        assert_eq!(saved(&r), (0, 1), "an empty record at the start");
        tick(&mut r, t, &snapshot(10.0, procs.clone()));
        assert!(fake.take().len() >= 199);
        assert_eq!(saved(&r), (1, 2), "the plan, then the outcome");

        // Some exit; the record keeps them until something else changes.
        procs.truncate(100);
        tick(&mut r, t + Duration::from_secs(1), &snapshot(10.0, procs));
        assert!(fake.take().is_empty());
        assert_eq!(saved(&r), (1, 2));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn entry(pid: u32, cpus: Vec<u32>) -> Written {
        Written {
            target: ProcessRef::from(&proc(pid, "game.exe")),
            cpus,
            affinity: None,
            strict: false,
            rescue: true,
            entries: false,
            why: Vec::new(),
        }
    }

    #[test]
    fn new_processes_are_added_to_the_record_without_writing_it_whole() {
        let dir = std::env::temp_dir().join(format!("rustwtm-journal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("placement.json");
        let fake = Fake::default();
        let mut r = rescue(&fake, &EventLog::default());
        r.recover(&path);
        r.set_placement(placement(
            "[[reserve_cores]]\nname = \"Audio\"\napp = \"reaper.exe\"\ncores = 1\nhold_secs = 0",
        ));
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        let mut procs = vec![proc(1_000_000, "reaper.exe")];
        procs.extend((1_000_001..1_000_400).map(|pid| proc(pid, "worker.exe")));
        tick(&mut r, t, &snapshot(10.0, procs.clone()));
        let whole = std::fs::read(&path).unwrap();
        // A new process every second, as under overload.
        for s in 1..30 {
            procs.push(proc(1_001_000 + s as u32, "worker.exe"));
            tick(&mut r, at(s), &snapshot(10.0, procs.clone()));
        }
        assert_eq!(std::fs::read(&path).unwrap(), whole);
        let journal = std::fs::metadata(Record::journal(&path)).unwrap().len();
        assert!(journal < whole.len() as u64 / 5, "{journal}");
        let pids =
            |all: Vec<Written>| -> HashSet<u32> { all.iter().map(|w| w.target.pid).collect() };
        let placed: HashSet<u32> = r.written.keys().map(|k| k.0).collect();
        assert_eq!(pids(recorded(&path)), placed);

        // Every half minute it is written whole again.
        tick(&mut r, at(30), &snapshot(10.0, procs.clone()));
        assert!(!Record::journal(&path).exists());
        assert_eq!(pids(recorded(&path)), placed);
        let wholes = r.record.as_ref().unwrap().wholes;

        // Nothing placed any more: the record is emptied at once.
        r.set_placement(PlacementConfig::default());
        tick(&mut r, at(31), &snapshot(10.0, procs));
        assert!(r.written.is_empty());
        assert_eq!(r.record.as_ref().unwrap().wholes, wholes + 1);
        assert!(recorded(&path).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_change_is_recorded_beside_what_it_replaces() {
        let dir = std::env::temp_dir().join(format!("rustwtm-replaced-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("placement.json");
        let fake = Fake::default();
        let mut r = rescue(&fake, &EventLog::default());
        let (old, new) = (entry(10, vec![256]), entry(10, vec![257]));
        r.recover(&path);
        r.written.insert((10, 10), old.clone());
        r.save();
        r.written.insert((10, 10), new.clone());
        r.save_added(&[(10, 10)], &[&old]);
        let both = [old.clone(), new.clone()];
        assert_eq!(recorded(&path), both, "a crash can leave either on it");

        // A journal that cannot be written: the whole record holds both.
        std::fs::remove_file(Record::journal(&path)).unwrap();
        std::fs::create_dir(Record::journal(&path)).unwrap();
        r.save_added(&[(10, 10)], &[&old]);
        assert_eq!(recorded(&path), [new, old]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_line_cut_short_by_a_crash_hides_no_other() {
        let dir = std::env::temp_dir().join(format!("rustwtm-torn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("placement.json");
        let mut record = Record::new(&path);
        record.add([&entry(10, vec![1])]).unwrap();
        let mut journal = std::fs::OpenOptions::new()
            .append(true)
            .open(Record::journal(&path))
            .unwrap();
        journal.write_all(b"\n{\"target\":{\"pid\":11,").unwrap();
        drop(journal);
        record.add([&entry(12, vec![1])]).unwrap();
        assert_eq!(recorded(&path), [entry(10, vec![1]), entry(12, vec![1])]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn writes_are_recorded_and_given_back_after_a_crash() {
        let dir = std::env::temp_dir().join(format!("rustwtm-placement-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("placement.json");
        let _ = std::fs::remove_file(&path);

        let fake = Fake::default();
        let mut r = rescue(&fake, &EventLog::default());
        r.recover(&path);
        r.set_placement(placement(SEPARATE));
        tick(
            &mut r,
            Instant::now(),
            &snapshot(10.0, vec![proc(10, "game.exe"), proc(20, "obs64.exe")]),
        );
        fake.take();
        // The service dies without giving anything back.
        drop(r);

        let events = EventLog::default();
        let mut next = rescue(&fake, &events);
        next.recover(&path);
        let mut given: Vec<String> = fake.take();
        given.sort();
        assert_eq!(given, ["release 10", "release 20"]);
        assert!(
            messages(&events)
                .iter()
                .any(|m| m == "every core given back to 2 apps placed before a restart")
        );
        // And the record is empty again.
        assert!(recorded(&path).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pin_confines_a_real_process_and_lets_it_go() {
        // On a busy PC an installed RustWTM service confines `ping` first, and
        // a process with processors of its own is rightly left alone.
        if wtm_sys::services::service_pid(wtm_ipc::SERVICE_NAME).is_some() {
            eprintln!("skipped: the installed RustWTM service would compete for ping");
            return;
        }
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let ping = crate::test_util::wait_for("ping sampled", || {
            wtm_core::Sampler::new()
                .sample()
                .unwrap()
                .processes
                .into_iter()
                .find(|p| p.pid == pid)
        });
        let sets = || {
            wtm_sys::control::ProcessHandle::open(pid, wtm_sys::control::Access::QUERY)
                .unwrap()
                .default_cpu_sets()
                .unwrap()
        };
        let cfg = ReserveConfig {
            rescue_core: false,
            ..ReserveConfig::default()
        };
        let mut r = Rescue::new(cfg, false, EventLog::default());
        let usable = r.topology.as_ref().map_or(0, |t| {
            t.cpus.iter().filter(|c| !c.reserved_elsewhere).count()
        });
        if usable >= 2 {
            r.set_placement(placement(&format!(
                "[[pin]]
name = \"Ping\"
match = {{ name = \"{}\" }}
cores = 1",
                ping.name
            )));
            let snap = snapshot(10.0, vec![ping.clone()]);
            let t = Instant::now();
            tick(&mut r, t, &snap);
            let pinned = sets();
            assert!(!pinned.is_empty() && pinned.len() < usable, "{pinned:?}");
            assert_eq!(pinned, r.written[&(pid, ping.create_time)].cpus);

            r.set_placement(PlacementConfig::default());
            tick(&mut r, t + Duration::from_secs(1), &snap);
            assert!(sets().is_empty());
            assert!(r.written.is_empty());
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn the_rescue_core_and_entries_share_one_plan() {
        let fake = Fake::default();
        let cfg = ReserveConfig {
            sustain_secs: 0,
            release_secs: 0,
            ..ReserveConfig::default()
        };
        let mut r = Rescue::with(
            cfg,
            false,
            EventLog::default(),
            Some(hybrid()),
            Box::new(fake.clone()),
        );
        r.set_placement(placement(SEPARATE));
        let procs = vec![
            proc(10, "game.exe"),
            proc(20, "obs64.exe"),
            proc(30, "other.exe"),
        ];
        let t = Instant::now();
        tick(&mut r, t, &snapshot(99.0, procs.clone()));
        let reserved = r.split.clone().unwrap().reserved;
        for w in r.written.values() {
            assert!(
                !w.cpus.iter().any(|id| reserved.contains(id)),
                "{w:?} kept off the rescue core"
            );
        }
        assert_eq!(r.summary().unwrap().moved, 3);
        // Load recovers: the split stays, the rescue core is handed back.
        fake.take();
        tick(&mut r, t + Duration::from_secs(1), &snapshot(10.0, procs));
        let log = fake.take();
        assert!(
            log.iter().any(|l| l.starts_with("place 10 again")),
            "{log:?}"
        );
        assert!(log.contains(&"release 30".to_owned()), "{log:?}");
        assert!(r.summary().is_none());
    }

    #[test]
    fn strict_affinity_update_records_new_mask_before_place() {
        type Seen = Arc<Mutex<Vec<Option<(u64, u64)>>>>;
        struct CaptureWriter {
            path: std::path::PathBuf,
            seen_during_place: Seen,
        }
        impl CpuWriter for CaptureWriter {
            fn place(
                &mut self,
                _target: &ProcessRef,
                _cpus: &[u32],
                how: How,
                ours: Option<&Written>,
            ) -> Result<Placed, String> {
                if ours.is_some() {
                    let entries = Record::read(&self.path);
                    self.seen_during_place
                        .lock()
                        .unwrap()
                        .extend(entries.into_iter().map(|w| w.affinity));
                }
                Ok(Placed::Done {
                    affinity: match how {
                        How::Affinity { mask, .. } => Some((mask, 0xfff)),
                        How::CpuSets => None,
                    },
                })
            }
            fn release(&mut self, _written: &Written) -> Result<(), String> {
                Ok(())
            }
        }

        let dir = std::env::temp_dir().join(format!("wtm-rescue-f015-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("placement.json");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut r = Rescue::with(
            ReserveConfig::default(),
            false,
            EventLog::default(),
            Some(hybrid()),
            Box::new(CaptureWriter {
                path: path.clone(),
                seen_during_place: seen.clone(),
            }),
        );
        r.recover(&path);
        let pin1 = placement(
            "[[pin]]\nname = \"p1\"\nmatch = [\"a.exe\"]\ncores = \"0-1\"\nstrict = true\n",
        );
        let pin2 = placement(
            "[[pin]]\nname = \"p2\"\nmatch = [\"a.exe\"]\ncores = \"8-9\"\nstrict = true\n",
        );
        let t = Instant::now();
        r.set_placement(pin1);
        tick(&mut r, t, &snapshot(10.0, vec![proc(10, "a.exe")]));
        r.set_placement(pin2);
        tick(
            &mut r,
            t + Duration::from_secs(1),
            &snapshot(10.0, vec![proc(10, "a.exe")]),
        );
        let _ = std::fs::remove_dir_all(&dir);

        let recorded = seen.lock().unwrap().clone();
        assert!(
            recorded.contains(&Some((0b11, 0xfff))),
            "old mask must remain recorded during update: {recorded:?}"
        );
        assert!(
            recorded.contains(&Some((0b11_0000_0000, 0xfff))),
            "new mask must be recorded BEFORE place runs: {recorded:?}"
        );
    }

    #[test]
    fn set_placement_retries_previously_failed_process_after_config_change() {
        let fake = Fake::default();
        let mut r = Rescue::with(
            ReserveConfig::default(),
            false,
            EventLog::default(),
            Some(hybrid()),
            Box::new(fake.clone()),
        );
        let p = vec![proc(10, "a.exe")];
        let t = Instant::now();
        // First config fails placement.
        fake.fail_place.lock().unwrap().insert(10);
        r.set_placement(placement(
            "[[pin]]\nname = \"p1\"\nmatch = [\"a.exe\"]\ncores = \"0-1\"\nstrict = true\n",
        ));
        tick(&mut r, t, &snapshot(10.0, p.clone()));
        assert!(r.written.is_empty());

        // User fixes the config; next tick must retry PID 10.
        fake.fail_place.lock().unwrap().remove(&10);
        fake.take();
        r.set_placement(placement(
            "[[pin]]\nname = \"p1\"\nmatch = [\"a.exe\"]\ncores = \"0-1\"\n",
        ));
        tick(&mut r, t + Duration::from_secs(1), &snapshot(10.0, p));
        assert!(
            r.written.contains_key(&(10, 10)),
            "process must be retried after placement config changes: {:?}",
            fake.take()
        );
    }

    #[test]
    fn strict_batch_post_write_fallback_keeps_remaining_replaced_entries() {
        let dir = std::env::temp_dir().join(format!("wtm-rescue-f027-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("placement.json");
        let fake = Fake::default();
        let mut r = Rescue::with(
            ReserveConfig::default(),
            false,
            EventLog::default(),
            Some(hybrid()),
            Box::new(fake.clone()),
        );
        r.recover(&path);
        let t = Instant::now();

        // Pin b.exe (PID 20) to cores 0-1 ([256, 257]) so placement.json holds its live state.
        r.set_placement(placement(
            "[[pin]]\nname = \"b\"\nmatch = [\"b.exe\"]\ncores = \"0-1\"\n",
        ));
        tick(&mut r, t, &snapshot(10.0, vec![proc(20, "b.exe")]));

        // Block journal creation so save_added falls back to rewriting placement.json.
        std::fs::create_dir_all(Record::journal(&path)).unwrap();

        // Batch places strict a.exe (PID 10) first, then attempts to update b.exe (PID 20)
        // which fails place() and keeps [256, 257] live in memory.
        fake.fail_place.lock().unwrap().insert(20);
        r.set_placement(placement(
            "[[pin]]\nname = \"a\"\nmatch = [\"a.exe\"]\ncores = \"0-1\"\nstrict = true\n\
             [[pin]]\nname = \"b\"\nmatch = [\"b.exe\"]\ncores = \"8-9\"\n",
        ));
        tick(
            &mut r,
            t + Duration::from_secs(1),
            &snapshot(10.0, vec![proc(10, "a.exe"), proc(20, "b.exe")]),
        );

        let recorded = Record::read(&path);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(r.written[&(20, 20)].cpus, vec![256, 257]);
        assert!(
            recorded
                .iter()
                .any(|w| w.target.pid == 20 && w.cpus == vec![256, 257]),
            "live placement [256, 257] for PID 20 must remain recorded on disk: {recorded:?}"
        );
    }
}
