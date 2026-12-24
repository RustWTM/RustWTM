//! The running apps as orbs around the processor: size is memory, nearness,
//! colour and speed are CPU, dashes are disk and I/O, dots are network
//! traffic. Everything that moves follows a measured reading.
//!
//! This is the only page that draws continuously, and only while it is open
//! and may move (see [`crate::motion`]); otherwise it shows the same map
//! standing still and draws once per sample.

use std::collections::HashMap;
use std::f32::consts::TAU;
use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke, Ui, Vec2,
};
use wtm_core::control::ProcessRef;

use crate::backend::Data;
use crate::i18n::bytes as format_bytes;
use crate::processes::Intent;

/// Apps shown; the quieter rest is counted below the map.
const SHOWN: usize = 36;
/// An app on the map stays until it is this far down the list, so apps near
/// the limit do not flicker in and out.
const KEPT: usize = 44;
const SMALLEST: f32 = 12.0;
/// Traffic below this is background chatter, not worth a mark.
const QUIET_RATE: f64 = 1024.0;
/// Most dots or dashes for one app and direction.
const MOST_DOTS: usize = 6;
/// About 30 frames a second in use, 15 beside another window.
const FRAME: Duration = Duration::from_millis(33);
const BACKGROUND_FRAME: Duration = Duration::from_millis(66);
/// Seconds an app takes to appear or fade away.
const FADE: f32 = 0.45;

/// What one app (all processes of the same name) uses.
#[derive(Clone, Debug)]
struct Usage {
    name: String,
    cpu: f32,
    memory: u64,
    io: f64,
    received: f64,
    sent: f64,
    first: ProcessRef,
    processes: usize,
}

#[derive(Debug)]
struct Orb {
    usage: Usage,
    /// From the centre of the map, in points.
    at: Vec2,
    radius: f32,
    angle: f32,
    /// 0 (gone) ..= 1 (fully there).
    shown: f32,
    leaving: bool,
}

#[derive(Default)]
pub struct View {
    orbs: HashMap<String, Orb>,
    quieter: usize,
    sample: Option<u64>,
    size: Vec2,
    last: f64,
    /// Runs only while the map moves, so a pause does not make it jump.
    clock: f64,
    paused: bool,
}

/// Zero for anything that is not a usable reading.
fn sound(v: f64) -> f64 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

fn usages(data: &Data) -> HashMap<String, Usage> {
    let mut apps: HashMap<String, Usage> = HashMap::new();
    for p in data.snapshot.iter().flat_map(|s| &s.processes) {
        // As the Overview's list: the programs, not Windows' own core.
        if p.pid == 0 || wtm_core::protection_reason(p.pid, &p.name).is_some() {
            continue;
        }
        let a = apps.entry(p.name.to_lowercase()).or_insert_with(|| Usage {
            name: p.name.clone(),
            cpu: 0.0,
            memory: 0,
            io: 0.0,
            received: 0.0,
            sent: 0.0,
            first: ProcessRef::from(p),
            processes: 0,
        });
        a.cpu += sound(f64::from(p.cpu_percent)) as f32;
        a.memory = a.memory.saturating_add(p.private_working_set);
        a.io += sound(p.io_read_rate) + sound(p.io_write_rate);
        a.received += sound(p.net_rx_rate);
        a.sent += sound(p.net_tx_rate);
        a.processes += 1;
    }
    apps
}

/// How busy an app is, 0..=1: a quarter of the machine is already full on,
/// and the root keeps small differences between quiet apps visible.
fn activity(cpu: f32) -> f32 {
    (cpu / 25.0).clamp(0.0, 1.0).sqrt()
}

/// Marks for a rate: one from 1 KiB/s, one more for every factor of ten.
fn dots(rate: f64) -> usize {
    if rate < QUIET_RATE {
        0
    } else {
        ((rate / QUIET_RATE).log10().floor() as usize + 1).min(MOST_DOTS)
    }
}

/// The same place for the same name every time.
fn start_angle(name: &str) -> f32 {
    let hash = name.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    (hash % 3600) as f32 / 3600.0 * TAU
}

impl View {
    /// Takes over a new sample: who is on the map and what they use.
    fn sample(&mut self, data: &Data) {
        let mut apps = usages(data);
        let total: f64 = apps.values().map(|a| a.memory as f64).sum::<f64>().max(1.0);
        let mut order: Vec<(String, f64)> = apps
            .iter()
            .map(|(key, a)| {
                let share = a.memory as f64 / total * 100.0;
                (key.clone(), f64::from(a.cpu) * 2.0 + share)
            })
            .collect();
        order.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut seats = SHOWN;
        let mut chosen = Vec::new();
        let known = |key: &str| self.orbs.get(key).is_some_and(|o| !o.leaving);
        for (key, _) in order.iter().take(KEPT).filter(|(key, _)| known(key)) {
            if seats == 0 {
                break;
            }
            seats -= 1;
            chosen.push(key.clone());
        }
        for (key, _) in order.iter().take(KEPT).filter(|(key, _)| !known(key)) {
            if seats == 0 {
                break;
            }
            seats -= 1;
            chosen.push(key.clone());
        }
        self.quieter = apps.len() - chosen.len();
        for orb in self.orbs.values_mut() {
            orb.leaving = true;
        }
        for key in chosen {
            let Some(usage) = apps.remove(&key) else {
                continue;
            };
            match self.orbs.get_mut(&key) {
                Some(orb) => {
                    orb.usage = usage;
                    orb.leaving = false;
                }
                None => {
                    let angle = start_angle(&key);
                    let orb = Orb {
                        at: Vec2::angled(angle) * self.size * 0.45,
                        radius: SMALLEST,
                        angle,
                        shown: 0.0,
                        leaving: false,
                        usage,
                    };
                    self.orbs.insert(key, orb);
                }
            }
        }
    }

    /// Radius for an app's memory: all orbs together cover a fixed part of
    /// the map, so it is neither empty nor crowded.
    fn radius(&self, memory: u64, total: f64) -> f32 {
        let area = f64::from(self.size.x * self.size.y) * 0.15;
        let r = (area * memory as f64 / total / std::f64::consts::PI).sqrt() as f32;
        let largest = (self.size.min_elem() * 0.13).max(SMALLEST);
        r.clamp(SMALLEST, largest)
    }

    fn core_radius(&self) -> f32 {
        (self.size.min_elem() * 0.13).clamp(34.0, 78.0)
    }

    /// Moves everything on by `dt` seconds. `drift` lets apps circle.
    fn step(&mut self, dt: f32, drift: bool) {
        let total = self
            .orbs
            .values()
            .map(|o| o.usage.memory as f64)
            .sum::<f64>()
            .max(1.0);
        let half = self.size / 2.0;
        let core = self.core_radius();
        let mut keys: Vec<String> = self.orbs.keys().cloned().collect();
        keys.sort_unstable();
        let mut bodies: Vec<(Vec2, f32)> = Vec::with_capacity(keys.len());
        for key in &keys {
            let radius = self.radius(self.orbs[key].usage.memory, total);
            let orb = self.orbs.get_mut(key).unwrap();
            let busy = activity(orb.usage.cpu);
            let settle = 1.0 - (-5.0 * dt).exp();
            orb.radius += (radius - orb.radius) * settle;
            let fade = dt / FADE;
            orb.shown = (orb.shown + if orb.leaving { -fade } else { fade }).clamp(0.0, 1.0);
            if drift {
                orb.angle = (orb.angle + dt * (0.015 + 0.22 * busy * busy)) % TAU;
            }
            // Busy apps are drawn in towards the processor.
            let reach = egui::lerp(0.86..=0.46, busy);
            let room = (half - Vec2::splat(orb.radius + 18.0)).max(Vec2::ZERO);
            let home = Vec2::angled(orb.angle) * room * reach;
            orb.at += (home - orb.at) * (1.0 - (-2.0 * dt).exp());
            bodies.push((orb.at, orb.radius));
        }
        // Push overlapping orbs apart, and all of them off the processor.
        for _ in 0..3 {
            for i in 0..bodies.len() {
                for j in i + 1..bodies.len() {
                    let gap = bodies[j].0 - bodies[i].0;
                    let distance = gap.length();
                    // Names stand below the orbs: more room up and down.
                    let steep = gap.y.abs() / distance.max(0.01);
                    let wanted = bodies[i].1 + bodies[j].1 + 14.0 + 14.0 * steep;
                    if distance < wanted {
                        let way = if distance > 0.01 {
                            gap / distance
                        } else {
                            Vec2::angled(i as f32)
                        };
                        let push = way * (wanted - distance) * 0.5;
                        bodies[i].0 -= push;
                        bodies[j].0 += push;
                    }
                }
                let (at, radius) = &mut bodies[i];
                let clear = core * 1.75 + *radius;
                let distance = at.length();
                if distance < clear {
                    *at = if distance > 0.01 {
                        *at / distance * clear
                    } else {
                        Vec2::angled(i as f32) * clear
                    };
                }
                let room = (half - Vec2::new(*radius + 6.0, *radius + 20.0)).max(Vec2::ZERO);
                *at = at.clamp(-room, room);
            }
        }
        for (key, (at, _)) in keys.iter().zip(bodies) {
            self.orbs.get_mut(key).unwrap().at = at;
        }
        self.orbs.retain(|_, o| !(o.leaving && o.shown <= 0.0));
    }

    /// The map at rest, without anything having to move on screen.
    fn settle(&mut self) {
        self.orbs.retain(|_, o| !o.leaving);
        for _ in 0..90 {
            self.step(1.0 / 20.0, false);
        }
        for orb in self.orbs.values_mut() {
            orb.shown = 1.0;
        }
    }

    pub fn show(&mut self, ui: &mut Ui, data: &Data, fresh: bool) -> Vec<Intent> {
        let mut intents = Vec::new();
        let Some(snap) = &data.snapshot else {
            crate::theme::loading(ui, crate::i18n::tr("Collecting data…"));
            return intents;
        };
        let may_move = crate::motion::on(ui.ctx());
        ui.horizontal_wrapped(|ui| {
            // Anyone must be able to stop lasting movement.
            if may_move {
                let label = if self.paused { "Resume" } else { "Pause" };
                if ui.button(crate::i18n::tr(label)).clicked() {
                    self.paused = !self.paused;
                }
            }
            ui.label(
                RichText::new(crate::i18n::tr(
                    "Size is memory. Closer, warmer and faster is more CPU. Dashes are disk and I/O, dots are network traffic.",
                ))
                .weak(),
            );
        });
        ui.add_space(8.0);
        let footer = 22.0;
        let size = Vec2::new(
            ui.available_width().max(0.0),
            (ui.available_height() - footer).max(0.0),
        );
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        if rect.width() < 160.0 || rect.height() < 160.0 {
            return intents;
        }

        let moves = may_move && fresh && !self.paused;
        let now = ui.input(|i| i.time);
        let resized = (self.size - rect.size()).length() > 1.0;
        let first = self.sample.is_none();
        self.size = rect.size();
        let sample = data.history.times.back().copied().unwrap_or_default();
        let new = self.sample != Some(sample);
        if new {
            self.sample = Some(sample);
            self.sample(data);
        }
        // Opened, or left for a while: start from a map in order.
        let away = now - self.last > 2.0;
        if first || resized || (away && moves) || (!moves && new) {
            let entering = first && moves;
            self.settle();
            if entering {
                for orb in self.orbs.values_mut() {
                    orb.shown = 0.0;
                }
            }
        }
        let pointer = ui
            .ctx()
            .pointer_hover_pos()
            .filter(|p| rect.contains(*p) && ui.rect_contains_pointer(rect));
        let pointed = pointer.and_then(|p| {
            self.orbs
                .iter()
                .filter(|(_, o)| !o.leaving)
                .find(|(_, o)| (rect.center() + o.at).distance(p) <= o.radius + 4.0)
                .map(|(key, _)| key.clone())
        });
        if moves {
            let dt = (now - self.last).clamp(0.0, 0.1) as f32;
            self.clock += f64::from(dt);
            // An app under the pointer waits to be clicked.
            self.step(dt, pointed.is_none());
            let focused = ui.input(|i| i.viewport().focused.unwrap_or(true));
            ui.ctx()
                .request_repaint_after(if focused { FRAME } else { BACKGROUND_FRAME });
        }
        self.last = now;

        self.paint_space(ui, rect);
        let cpus = snap.system.logical_cpus;
        let mut keys: Vec<&String> = self.orbs.keys().collect();
        // Smaller ones on top; a fixed order keeps the keyboard's path.
        keys.sort_by(|a, b| {
            let memory = |k: &String| self.orbs[k].usage.memory;
            memory(b).cmp(&memory(a)).then_with(|| a.cmp(b))
        });
        let clock = self.clock;
        for key in &keys {
            let orb = &self.orbs[*key];
            let dim = pointed.as_ref().is_some_and(|p| p != *key);
            paint_links(ui, rect, orb, cpus, self.core_radius(), clock, dim);
        }
        self.paint_core(ui, rect.center(), &snap.system);
        let mut names = Vec::new();
        for key in &keys {
            let orb = &self.orbs[*key];
            let here = pointed.as_ref() == Some(*key);
            let dim = pointed.is_some() && !here;
            let center = rect.center() + orb.at;
            let color = color_of(&orb.usage, cpus);
            let hit = Rect::from_center_size(center, Vec2::splat(orb.radius * 2.0));
            let id = ui.scope_id().with(("live-map", key.as_str()));
            let response = ui
                .interact(hit, id, Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let text = format!(
                "{}: CPU {} · {} {}",
                orb.usage.name,
                crate::i18n::percent(format!("{:.1}", orb.usage.cpu)),
                crate::i18n::tr("Memory"),
                format_bytes(orb.usage.memory as f64),
            );
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &text)
            });
            let lit = here || response.has_focus();
            paint_orb(ui, center, orb, color, clock, dim, lit);
            paint_icon(ui, data, orb, center, if dim { 0.35 } else { 1.0 });
            names.push((*key, lit, dim));
            if response.clicked() {
                intents.push(Intent::Reveal(orb.usage.first.clone()));
            }
            let usage = &orb.usage;
            crate::context_actions::menu(&response, ("live-map", key.as_str()), |ui| {
                crate::context_actions::copy(ui, crate::i18n::tr("Name"), || usage.name.clone());
                if crate::context_actions::action(ui, crate::i18n::tr("Show in Processes")) {
                    intents.push(Intent::Reveal(usage.first.clone()));
                }
                if crate::context_actions::action(ui, crate::i18n::tr("Limit…")) {
                    intents.push(Intent::LimitApp(usage.name.clone()));
                }
            });
            response.on_hover_ui(|ui| details(ui, usage));
        }
        // Above every orb; the one pointed at first, so it always has room.
        names.sort_by_key(|(_, lit, _)| !lit);
        let mut taken: Vec<Rect> = Vec::new();
        for (key, lit, dim) in names {
            let orb = &self.orbs[key];
            paint_label(ui, rect, orb, rect.center() + orb.at, &mut taken, lit, dim);
        }
        if self.quieter > 0 {
            ui.label(
                RichText::new(crate::i18n::format(
                    "{0} quieter apps are not shown",
                    &[self.quieter.to_string()],
                ))
                .small()
                .weak(),
            );
        }
        intents
    }

    /// The backdrop: the orbits apps travel on, lit from the middle.
    fn paint_space(&self, ui: &Ui, rect: Rect) {
        let painter = ui.painter_at(rect);
        let dark = ui.visuals().dark_mode;
        painter.rect_filled(
            rect,
            crate::theme::SURFACE_RADIUS,
            crate::theme::card_fill(ui),
        );
        let accent = crate::theme::cpu();
        painter.add(halo(
            rect.center(),
            0.0,
            rect.size().min_elem() * 0.62,
            accent.gamma_multiply(if dark { 0.13 } else { 0.10 }),
        ));
        let line = accent.gamma_multiply(if dark { 0.10 } else { 0.16 });
        for reach in [0.46, 0.66, 0.86] {
            painter.add(Shape::ellipse_stroke(
                rect.center(),
                rect.size() / 2.0 * reach,
                Stroke::new(1.0, line),
            ));
        }
    }

    /// The processor: a segment per logical CPU, longer and warmer with its
    /// load, around the measured total.
    fn paint_core(&self, ui: &Ui, center: Pos2, system: &wtm_core::SystemStats) {
        let radius = self.core_radius();
        let painter = ui.painter();
        let accent = crate::theme::cpu();
        let load = sound(f64::from(system.cpu_percent)).min(100.0) as f32;
        painter.add(halo(
            center,
            radius * 0.9,
            radius * 2.0,
            crate::theme::load_color(load).gamma_multiply(0.10 + 0.25 * load / 100.0),
        ));
        painter.circle_filled(center, radius * 1.02, crate::theme::card_fill(ui));
        painter.circle_stroke(
            center,
            radius * 0.98,
            Stroke::new(1.0, accent.gamma_multiply(0.45)),
        );
        let cores = &system.core_percent;
        let n = cores.len().max(1);
        let slot = TAU / n as f32;
        for (i, core) in cores.iter().enumerate() {
            let core = sound(f64::from(*core)).min(100.0) as f32;
            let color = if core >= 70.0 {
                crate::theme::load_color(core)
            } else {
                accent
            };
            let from = -TAU / 4.0 + i as f32 * slot + slot * 0.12;
            let to = from + slot * 0.76;
            let inner = radius * 1.08;
            let outer = inner + 2.0 + radius * 0.42 * core / 100.0;
            painter.add(sector(
                center,
                (inner, outer),
                (from, to),
                color.gamma_multiply(0.35 + 0.65 * core / 100.0),
            ));
        }
        painter.text(
            center - Vec2::new(0.0, radius * 0.10),
            Align2::CENTER_CENTER,
            crate::i18n::percent(format!("{load:.0}")),
            FontId::proportional(radius * 0.52),
            ui.visuals().strong_text_color(),
        );
        painter.text(
            center + Vec2::new(0.0, radius * 0.42),
            Align2::CENTER_CENTER,
            "CPU",
            FontId::proportional((radius * 0.22).max(10.0)),
            ui.visuals().weak_text_color(),
        );
    }
}

/// Warmer with load, reaching the Overview's colours at its own limits:
/// orange at one full core, red at half the machine. The way there leads
/// through pink, as blue and orange mixed are only grey.
fn color_of(usage: &Usage, cpus: u32) -> Color32 {
    let core = (100.0 / cpus.max(1) as f32).min(49.0);
    let pink = Color32::from_rgb(205, 92, 170);
    let mix = crate::overview::mix;
    let (cool, warm, hot) = (
        crate::theme::cpu(),
        crate::theme::warn(),
        crate::theme::bad(),
    );
    let share = usage.cpu / core;
    if share < 0.5 {
        mix(cool, pink, share * 2.0)
    } else if share < 1.0 {
        mix(pink, warm, share * 2.0 - 1.0)
    } else {
        mix(warm, hot, (usage.cpu - core) / (50.0 - core))
    }
}

/// A soft ring of light: `color` at `inner`, fading to nothing at `outer`.
pub(crate) fn halo(center: Pos2, inner: f32, outer: f32, color: Color32) -> Shape {
    const N: u32 = 40;
    let mut mesh = egui::epaint::Mesh::default();
    for i in 0..N {
        let way = Vec2::angled(i as f32 / N as f32 * TAU);
        mesh.colored_vertex(center + way * inner, color);
        mesh.colored_vertex(center + way * outer, Color32::TRANSPARENT);
    }
    for i in 0..N {
        let (a, b) = (i * 2, (i + 1) % N * 2);
        mesh.add_triangle(a, a + 1, b);
        mesh.add_triangle(b, a + 1, b + 1);
    }
    Shape::mesh(mesh)
}

/// A filled piece of a ring.
fn sector(center: Pos2, radii: (f32, f32), angles: (f32, f32), color: Color32) -> Shape {
    let steps = ((angles.1 - angles.0) * radii.1 / 4.0)
        .ceil()
        .clamp(2.0, 24.0) as u32;
    let mut mesh = egui::epaint::Mesh::default();
    for i in 0..=steps {
        let way = Vec2::angled(egui::lerp(angles.0..=angles.1, i as f32 / steps as f32));
        mesh.colored_vertex(center + way * radii.0, color);
        mesh.colored_vertex(center + way * radii.1, color);
    }
    for i in 0..steps {
        let a = i * 2;
        mesh.add_triangle(a, a + 1, a + 2);
        mesh.add_triangle(a + 2, a + 1, a + 3);
    }
    Shape::mesh(mesh)
}

/// A lit ball: brighter towards the upper left.
fn ball(center: Pos2, radius: f32, color: Color32, opacity: f32) -> Shape {
    const N: u32 = 36;
    let lit = crate::overview::mix(color, Color32::WHITE, 0.28).gamma_multiply(0.95 * opacity);
    let rim = crate::overview::mix(color, Color32::BLACK, 0.38).gamma_multiply(0.92 * opacity);
    let mut mesh = egui::epaint::Mesh::default();
    mesh.colored_vertex(center - Vec2::splat(radius * 0.30), lit);
    for i in 0..N {
        mesh.colored_vertex(
            center + Vec2::angled(i as f32 / N as f32 * TAU) * radius,
            rim,
        );
    }
    for i in 1..=N {
        mesh.add_triangle(0, i, i % N + 1);
    }
    Shape::mesh(mesh)
}

/// The part of `clock * speed` after the point: where on its way a dot is.
fn phase(clock: f64, speed: f64, i: usize, n: usize) -> f32 {
    (clock * speed + i as f64 / n as f64).fract() as f32
}

/// The app's tie to the processor, and its network traffic to and from the
/// edge of the map.
fn paint_links(ui: &Ui, rect: Rect, orb: &Orb, cpus: u32, core: f32, clock: f64, dim: bool) {
    let painter = ui.painter_at(rect);
    let center = rect.center();
    let at = center + orb.at;
    let distance = orb.at.length();
    if distance < 1.0 {
        return;
    }
    let way = orb.at / distance;
    let strength = orb.shown * if dim { 0.25 } else { 1.0 };
    let busy = activity(orb.usage.cpu);
    let color = color_of(&orb.usage, cpus);
    let inside = center + way * core * 1.55;
    let edge = at - way * orb.radius;
    painter.line_segment(
        [inside, edge],
        Stroke::new(
            0.6 + 1.8 * busy,
            color.gamma_multiply((0.06 + 0.40 * busy) * strength),
        ),
    );
    // Work handed out by the processor: from half a percent up.
    let pulses = if orb.usage.cpu >= 0.5 {
        1 + (busy * 3.0) as usize
    } else {
        0
    };
    for i in 0..pulses {
        let t = phase(clock, 0.25 + 0.55 * f64::from(busy), i, pulses);
        let fade = (t * TAU / 2.0).sin();
        painter.circle_filled(
            inside + (edge - inside) * t,
            1.2 + 1.6 * busy,
            color.gamma_multiply(0.9 * fade * strength),
        );
    }
    // Out to the network and back, on the side away from the processor.
    let side = way.rot90();
    let half = rect.size() / 2.0;
    let reach = [
        half.x / way.x.abs().max(0.001),
        half.y / way.y.abs().max(0.001),
    ]
    .into_iter()
    .fold(f32::MAX, f32::min);
    let rim = center + way * reach;
    for (rate, color, offset, inward) in [
        (orb.usage.received, crate::theme::net_rx(), 3.0, true),
        (orb.usage.sent, crate::theme::net_tx(), -3.0, false),
    ] {
        let n = dots(rate);
        let from = at + way * orb.radius + side * offset;
        let to = rim + side * offset;
        for i in 0..n {
            let t = phase(clock, 0.45, i, n);
            let t = if inward { 1.0 - t } else { t };
            let fade = (t * TAU / 2.0).sin().max(0.15);
            painter.circle_filled(
                from + (to - from) * t,
                1.9,
                color.gamma_multiply(0.95 * fade * strength),
            );
        }
    }
}

fn paint_orb(ui: &Ui, center: Pos2, orb: &Orb, color: Color32, clock: f64, dim: bool, lit: bool) {
    let painter = ui.painter();
    let grown = crate::motion::ease(orb.shown);
    let opacity = grown * if dim { 0.35 } else { 1.0 };
    let radius = orb.radius * (0.4 + 0.6 * grown);
    let busy = activity(orb.usage.cpu);
    // Breathes with its load; an idle app only has a faint rim of light.
    let breath = 0.5 + 0.5 * (clock * (1.0 + 3.0 * f64::from(busy))).sin() as f32;
    painter.add(halo(
        center,
        radius * 0.85,
        radius * (1.25 + busy * (0.45 + 0.25 * breath)) + 3.0,
        color.gamma_multiply((0.14 + 0.45 * busy) * opacity),
    ));
    painter.add(ball(center, radius, color, opacity));
    // Meshes have no soft edge of their own.
    painter.circle_stroke(
        center,
        radius - 0.5,
        Stroke::new(
            1.5,
            crate::overview::mix(color, Color32::BLACK, 0.30).gamma_multiply(0.9 * opacity),
        ),
    );
    let dashes = dots(orb.usage.io);
    if dashes > 0 {
        let turn = (clock * 0.7 % f64::from(TAU)) as f32;
        let slot = TAU / dashes as f32;
        for i in 0..dashes {
            let from = turn + i as f32 * slot;
            painter.add(sector(
                center,
                (radius + 3.5, radius + 5.5),
                (from, from + slot * 0.5),
                crate::theme::disk_read().gamma_multiply(0.9 * opacity),
            ));
        }
    }
    if lit {
        painter.circle_stroke(
            center,
            radius + 8.0,
            Stroke::new(1.5, crate::theme::accent(ui.ctx())),
        );
    }
}

fn paint_icon(ui: &Ui, data: &Data, orb: &Orb, center: Pos2, opacity: f32) {
    let first = &orb.usage.first;
    let Some((path, image)) = data
        .image_paths
        .get(&(first.pid, first.create_time))
        .and_then(|path| Some((path.as_str(), data.icons.get(path)?.as_deref()?)))
    else {
        return;
    };
    let texture = crate::processes::icon_texture(ui.ctx(), path, image);
    let side = (orb.radius * 1.05).clamp(12.0, 32.0);
    ui.painter().image(
        texture.id(),
        Rect::from_center_size(center, Vec2::splat(side)),
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE.gamma_multiply(orb.shown * opacity),
    );
}

/// The name and its CPU share, where there is room for them.
fn paint_label(
    ui: &Ui,
    rect: Rect,
    orb: &Orb,
    center: Pos2,
    taken: &mut Vec<Rect>,
    lit: bool,
    dim: bool,
) {
    let painter = ui.painter_at(rect);
    let name = orb
        .usage
        .name
        .strip_suffix(".exe")
        .unwrap_or(&orb.usage.name);
    let text = if orb.usage.cpu >= 0.05 {
        format!(
            "{name} {}",
            crate::i18n::percent(format!("{:.1}", orb.usage.cpu))
        )
    } else {
        name.to_owned()
    };
    let color = if lit {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().text_color()
    }
    .gamma_multiply(orb.shown * if dim { 0.35 } else { 1.0 });
    let mut job = egui::text::LayoutJob::simple_singleline(text, FontId::proportional(11.5), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(130.0);
    let galley = painter.layout_job(job);
    let place = Rect::from_min_size(
        Pos2::new(
            center.x - galley.size().x / 2.0,
            center.y + orb.radius + 6.0,
        ),
        galley.size(),
    );
    if !lit && taken.iter().any(|t| t.intersects(place)) {
        return;
    }
    taken.push(place);
    painter.galley(place.min, galley, color);
}

fn details(ui: &mut Ui, usage: &Usage) {
    ui.strong(&usage.name);
    egui::Grid::new("live-map-details").show(ui, |ui| {
        let rate = |v: f64| format!("{}/s", format_bytes(v));
        for (label, value) in [
            ("CPU", crate::i18n::percent(format!("{:.1}", usage.cpu))),
            (crate::i18n::tr("Memory"), format_bytes(usage.memory as f64)),
            (crate::i18n::tr("Disk & I/O"), rate(usage.io)),
            (
                crate::i18n::tr("Network"),
                format!("↓ {} · ↑ {}", rate(usage.received), rate(usage.sent)),
            ),
            (crate::i18n::tr("Processes"), usage.processes.to_string()),
        ] {
            ui.weak(label);
            ui.label(value);
            ui.end_row();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable as _};
    use std::sync::Arc;

    use crate::ui_tests::{data, proc};

    /// `apps` programs, the first the busiest, sampled at `at`.
    fn sampled(apps: u32, at: u64) -> Data {
        let mut d = data();
        let mut snap = d.snapshot.as_deref().unwrap().clone();
        snap.processes = (0..apps)
            .map(|i| {
                // Windows numbers processes in fours: never this test's own
                // number, which the map leaves out as RustWTM itself.
                let mut p = proc(1001 + i * 4, 4, &format!("app{i}.exe"), 0.1);
                p.private_working_set = u64::from(apps - i) << 26;
                p
            })
            .collect();
        snap.processes[0].cpu_percent = 30.0;
        snap.processes[0].net_rx_rate = 5e6;
        snap.processes[0].io_read_rate = 5e6;
        d.snapshot = Some(Arc::new(snap));
        d.history.times = [at].into();
        d
    }

    struct Shown {
        view: View,
        data: Data,
        intents: Vec<Intent>,
        fresh: bool,
    }

    fn harness(data: Data, size: Vec2) -> Harness<'static, Shown> {
        let h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(size)
            .with_step_dt(1.0 / 30.0)
            .build_ui_state(
                |ui, s: &mut Shown| {
                    let more = s.view.show(ui, &s.data, s.fresh);
                    s.intents.extend(more);
                },
                Shown {
                    view: View::default(),
                    data,
                    intents: Vec::new(),
                    fresh: true,
                },
            );
        // The test harness starts with motion off.
        h.ctx.all_styles_mut(|s| s.animation_time = 0.1);
        h
    }

    fn places(h: &Harness<'_, Shown>) -> Vec<(String, Vec2)> {
        let mut all: Vec<_> = h
            .state()
            .view
            .orbs
            .iter()
            .map(|(k, o)| (k.clone(), o.at))
            .collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }

    #[test]
    fn the_busy_app_is_nearest_and_every_orb_stays_on_the_map() {
        let mut h = harness(sampled(60, 1), Vec2::new(1000.0, 700.0));
        h.run_steps(90);
        let view = &h.state().view;
        assert_eq!(view.orbs.len(), SHOWN);
        assert_eq!(view.quieter, 60 - SHOWN);
        assert!(
            h.query_by_label("24 quieter apps are not shown").is_some(),
            "nothing is left out silently"
        );
        let half = view.size / 2.0;
        for (name, orb) in &view.orbs {
            assert!(orb.at.is_finite() && orb.radius.is_finite(), "{name}");
            assert!(
                orb.at.x.abs() + orb.radius <= half.x && orb.at.y.abs() + orb.radius <= half.y,
                "{name}: {:?} r {}",
                orb.at,
                orb.radius
            );
        }
        // Distances compared along the ellipse the orbits follow.
        let reach = |o: &Orb| (o.at / half).length();
        let busy = reach(&view.orbs["app0.exe"]);
        let others: f32 = view.orbs.values().map(reach).sum::<f32>() / SHOWN as f32;
        assert!(busy < others, "{busy} {others}");
    }

    #[test]
    fn a_click_shows_the_app_among_the_processes() {
        let mut h = harness(sampled(5, 1), Vec2::new(900.0, 600.0));
        h.run_steps(60);
        h.get_by_label_contains("app3.exe: CPU").click();
        h.run_steps(3);
        assert!(
            matches!(&h.state().intents[..], [Intent::Reveal(p)] if p.name == "app3.exe"),
            "{}",
            h.state().intents.len()
        );
    }

    #[test]
    fn the_map_stands_still_when_paused_stale_or_motion_is_off() {
        let mut h = harness(sampled(12, 1), Vec2::new(900.0, 600.0));
        h.run_steps(60);
        let before = places(&h);
        h.run_steps(30);
        assert_ne!(places(&h), before, "it moves while it may");

        h.get_by_label("Pause").click();
        h.run_steps(3);
        let paused = places(&h);
        h.run_steps(30);
        assert_eq!(places(&h), paused);
        h.get_by_label("Resume").click();
        h.run_steps(3);

        h.state_mut().fresh = false;
        h.run_steps(2);
        let stale = places(&h);
        h.run_steps(30);
        assert_eq!(places(&h), stale);
        h.state_mut().fresh = true;

        h.ctx.all_styles_mut(|s| s.animation_time = 0.0);
        h.run_steps(2);
        let still = places(&h);
        h.run_steps(30);
        assert_eq!(places(&h), still);
        assert!(h.query_by_label("Pause").is_none());
        // `run` fails if the page keeps asking for frames.
        h.run();
        // A new sample still arrives on the map.
        h.state_mut().data = sampled(13, 2);
        h.run();
        assert_eq!(h.state().view.orbs.len(), 13);
        assert!(h.state().view.orbs.values().all(|o| o.shown == 1.0));
    }

    #[test]
    fn ended_apps_leave_and_nothing_is_kept_for_them() {
        let mut h = harness(sampled(30, 1), Vec2::new(900.0, 600.0));
        h.run_steps(30);
        for round in 0..20 {
            let mut d = sampled(10, 2 + round);
            let mut snap = d.snapshot.as_deref().unwrap().clone();
            for p in &mut snap.processes {
                p.name = format!("round{round}-{}", p.name);
            }
            d.snapshot = Some(Arc::new(snap));
            h.state_mut().data = d;
            h.run_steps(30);
        }
        assert_eq!(h.state().view.orbs.len(), 10);
    }

    #[test]
    fn an_app_near_the_limit_keeps_its_place() {
        let mut view = View {
            size: Vec2::new(900.0, 600.0),
            ..View::default()
        };
        view.sample(&sampled(60, 1));
        assert!(view.orbs.contains_key("app35.exe"));
        // Two others overtake it, but it is still among the first 44.
        let mut d = sampled(60, 2);
        let mut snap = d.snapshot.as_deref().unwrap().clone();
        for i in [36, 37] {
            snap.processes[i].private_working_set = 100 << 26;
        }
        d.snapshot = Some(Arc::new(snap));
        view.sample(&d);
        assert!(!view.orbs["app35.exe"].leaving);
        assert_eq!(view.orbs.values().filter(|o| !o.leaving).count(), SHOWN);
    }

    #[test]
    fn unusable_readings_and_no_room_are_survived() {
        for size in [Vec2::ZERO, Vec2::new(200.0, 90.0), Vec2::new(300.0, 330.0)] {
            let mut d = sampled(40, 1);
            let mut snap = d.snapshot.as_deref().unwrap().clone();
            for (i, p) in snap.processes.iter_mut().enumerate() {
                p.cpu_percent = [f32::NAN, f32::INFINITY, -4.0, 900.0][i % 4];
                p.io_read_rate = [f64::NAN, f64::INFINITY, -1.0, 1e300][i % 4];
                p.net_tx_rate = p.io_read_rate;
                p.private_working_set = [0, u64::MAX, 1, 1 << 40][i % 4];
            }
            snap.system.cpu_percent = f32::NAN;
            snap.system.core_percent = vec![f32::NAN; 200];
            d.snapshot = Some(Arc::new(snap));
            let mut h = harness(d, size);
            h.run_steps(20);
            for orb in h.state().view.orbs.values() {
                assert!(orb.at.is_finite() && orb.radius.is_finite());
            }
        }
        let mut d = sampled(3, 1);
        d.snapshot = None;
        let mut h = harness(d, Vec2::new(900.0, 600.0));
        h.run_steps(3);
        assert!(h.query_by_label("Collecting data…").is_some());
    }

    #[test]
    fn warmth_ends_in_the_colours_of_the_overview() {
        let at = |cpu| {
            let mut usage = usages(&sampled(1, 1)).remove("app0.exe").unwrap();
            usage.cpu = cpu;
            color_of(&usage, 8)
        };
        assert_eq!(at(0.0), crate::theme::cpu());
        assert_eq!(at(12.5), crate::theme::warn());
        assert_eq!(at(50.0), crate::theme::bad());
        assert_eq!(at(400.0), crate::theme::bad());
    }

    #[test]
    fn marks_follow_the_measured_rate() {
        assert_eq!([0.0, 1000.0].map(dots), [0, 0]);
        assert_eq!([1024.0, 20_000.0, 200_000.0].map(dots), [1, 2, 3]);
        assert_eq!(dots(1e18), MOST_DOTS);
        assert_eq!(activity(0.0), 0.0);
        assert_eq!(activity(300.0), 1.0);
        assert!(activity(2.0) > 0.25);
    }
}
