//! System monitor: load, memory, network and processes, sampled every second.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::{size_text, Key, Reply, WindowApp};
use crate::gfx::widgets::{self, Look};
use crate::gfx::{font, tokens, Rect, Surface};
use crate::{process, sched, smp, users};

const SAMPLES: usize = 60;
const INTERVAL_MS: u64 = 1000;
const ROW: i32 = 28;

pub struct Monitor {
    cpu: Vec<u8>,
    memory: Vec<u8>,
    /// Load of each online CPU in percent.
    cores: Vec<u8>,
    ticks: Vec<(u64, u64)>,
    packets: (u64, u64),
    rate: (u64, u64),
    processes: Vec<process::Info>,
    /// Process id of the chosen row.
    chosen: Option<u32>,
    first: usize,
    armed: bool,
    next: u64,
    size: (i32, i32),
}

const NO_PROCESS: process::Info = process::Info { pid: 0, parent: 0, state: 0, uid: 0, gid: 0, name: [0; 16], threads: 0 };

fn state_text(state: u32) -> &'static str {
    match state as u8 {
        process::RUNNING => "Running",
        process::ZOMBIE => "Finished",
        process::STOPPED => "Stopped",
        _ => "Starting",
    }
}

fn traffic() -> (u64, u64) {
    let now = crate::net::counters();
    (now.rx_frames, now.arp_sent + now.icmp_sent + now.udp_sent + now.nd_ns_sent + now.nd_na_sent + now.udp6_sent)
}

impl Monitor {
    pub fn new() -> Self {
        let mut monitor = Self { cpu: Vec::new(), memory: Vec::new(), cores: Vec::new(), ticks: Vec::new(),
            packets: traffic(), rate: (0, 0), processes: Vec::new(), chosen: None, first: 0, armed: false, next: 0, size: (0, 0) };
        monitor.sample();
        monitor
    }

    fn sample(&mut self) {
        let online = smp::online_cpus().max(1);
        let ticks: Vec<(u64, u64)> = (0..smp::MAX_CPUS).filter(|index| sched::load_ticks(*index).0 > 0)
            .take(online).map(sched::load_ticks).collect();
        self.cores = ticks.iter().enumerate().map(|(index, now)| {
            let before = self.ticks.get(index).copied().unwrap_or(*now);
            let total = now.0.saturating_sub(before.0);
            if total == 0 { 0 } else { (now.1.saturating_sub(before.1) * 100 / total).min(100) as u8 }
        }).collect();
        if !self.ticks.is_empty() {
            let sum: usize = self.cores.iter().map(|load| *load as usize).sum();
            self.cpu.push((sum / self.cores.len().max(1)) as u8);
        }
        self.ticks = ticks;
        let memory = crate::memmap::stats();
        self.memory.push((memory.frame_used * 100 / memory.frame_total.max(1)) as u8);
        for samples in [&mut self.cpu, &mut self.memory] { if samples.len() > SAMPLES { samples.remove(0); } }
        let packets = traffic();
        self.rate = (packets.0 - self.packets.0, packets.1 - self.packets.1);
        self.packets = packets;
        let mut rows = [NO_PROCESS; process::MAX_PROCESSES];
        let count = process::snapshot(&mut rows);
        self.processes = rows[..count].to_vec();
        if !self.processes.iter().any(|row| Some(row.pid) == self.chosen) { self.chosen = None; self.armed = false; }
    }

    fn list(&self) -> Rect { Rect::new(16, 324, self.size.0 - 32, self.size.1 - 340) }
    fn rows(&self) -> usize { ((self.list().height - 32) / ROW).max(1) as usize }
    fn end_rect(&self) -> Rect { Rect::new(self.size.0 - 156, 284, 140, 32) }

    fn end_process(&mut self) -> Reply {
        let Some(pid) = self.chosen else { return Reply::Idle; };
        if !self.armed { self.armed = true; return Reply::Redraw; }
        self.armed = false;
        let user = users::shell_credentials();
        let target = (0..process::MAX_PROCESSES)
            .find(|index| process::state(*index) == process::RUNNING && process::pid(*index) == pid);
        if let Some(index) = target {
            let owner = process::effective_credentials(index).map(|creds| creds.uid);
            if user.uid == 0 || owner == Some(user.uid) {
                sched::kill_process(index, 143);
                crate::notifications::post("Process ended");
            } else {
                crate::notifications::post("This process belongs to another user");
            }
        }
        self.sample();
        Reply::Redraw
    }
}

impl WindowApp for Monitor {
    fn title(&self) -> String { String::from("System monitor") }

    fn paint(&mut self, surface: &mut Surface, _focused: bool) {
        self.size = (surface.width, surface.height);
        let (ui, small) = (font::ui(), font::small());
        let half = (surface.width - 48) / 2;
        let memory = crate::memmap::stats();
        let used = memory.frame_used as u64 * 4096;
        let total = memory.frame_total as u64 * 4096;
        let load = self.cpu.last().copied().unwrap_or(0);
        let share = self.memory.last().copied().unwrap_or(0);
        let detail = format!("{} of {}", size_text(used), size_text(total));
        let cores = format!("{} cores", self.cores.len());
        for (index, (name, value, detail, samples)) in [("Processor", load, &cores, &self.cpu), ("Memory", share, &detail, &self.memory)]
            .into_iter().enumerate() {
            let card = Rect::new(16 + index as i32 * (half + 16), 16, half, 176);
            widgets::card(surface, card, Look::Normal);
            font::draw(surface, ui, card.x + 14, card.y + 8, name, tokens::PRIMARY);
            font::draw(surface, small, card.x + 14, card.y + 32, detail, tokens::SECONDARY);
            font::draw_right(surface, font::title(), card.right() - 14, card.y + 14, &format!("{}%", value), tokens::PRIMARY);
            widgets::graph(surface, Rect::new(card.x + 12, card.y + 58, card.width - 24, card.height - 70), samples, SAMPLES);
        }
        // Third row: each core, and the network.
        let left = Rect::new(16, 204, half, 68);
        widgets::card(surface, left, Look::Normal);
        let shown = self.cores.len().clamp(1, 8) as i32;
        let slot = (left.width - 28 + 10) / shown;
        for (index, load) in self.cores.iter().take(8).enumerate() {
            let x = left.x + 14 + index as i32 * slot;
            font::draw(surface, small, x, left.y + 12, &format!("CPU {}", index), tokens::SECONDARY);
            if slot > 90 { font::draw_right(surface, small, x + slot - 12, left.y + 12, &format!("{}%", load), tokens::PRIMARY); }
            widgets::meter(surface, Rect::new(x, left.y + 42, slot - 12, 6), *load as u64, 100);
        }
        let right = Rect::new(32 + half, 204, half, 68);
        widgets::card(surface, right, Look::Normal);
        let link = crate::net::link();
        font::draw(surface, ui, right.x + 14, right.y + 8, "Network", tokens::PRIMARY);
        let address = if link { crate::net::ip_text(crate::net::configuration().address) } else { String::from("No link") };
        font::draw(surface, small, right.x + 14, right.y + 36, &address, tokens::SECONDARY);
        font::draw_right(surface, small, right.right() - 14, right.y + 14, &format!("{} packets/s in", self.rate.0), tokens::PRIMARY);
        font::draw_right(surface, small, right.right() - 14, right.y + 36, &format!("{} packets/s out", self.rate.1), tokens::SECONDARY);

        font::draw(surface, ui, 20, 288, &format!("Processes ({})", self.processes.len()), tokens::PRIMARY);
        if self.chosen.is_some() {
            widgets::button(surface, self.end_rect(), if self.armed { "Really end?" } else { "End process" },
                if self.armed { Look::Armed } else { Look::Normal });
        }
        let list = self.list();
        surface.fill_round_rect(list, tokens::CARD_RADIUS, tokens::FIELD);
        let columns = [list.x + 16, list.x + 76, list.right() - 330, list.right() - 200, list.right() - 90];
        for (x, name) in columns.into_iter().zip(["PID", "Name", "User", "State", "Threads"]) {
            font::draw(surface, small, x, list.y + 8, name, tokens::DISABLED);
        }
        let rows = self.rows();
        for (offset, row) in self.processes.iter().skip(self.first).take(rows).enumerate() {
            let rect = Rect::new(list.x + 6, list.y + 32 + offset as i32 * ROW, list.width - 12, ROW - 2);
            if self.chosen == Some(row.pid) { surface.fill_round_rect(rect, 6, tokens::SELECTION); }
            let end = row.name.iter().position(|byte| *byte == 0).unwrap_or(row.name.len());
            let name = core::str::from_utf8(&row.name[..end]).unwrap_or("?");
            let user = users::lookup_uid(row.uid).map_or_else(|| format!("{}", row.uid), |account| String::from(account.name()));
            let cells = [format!("{}", row.pid), String::from(name), user, String::from(state_text(row.state)), format!("{}", row.threads)];
            for (index, (x, text)) in columns.into_iter().zip(&cells).enumerate() {
                font::draw(surface, small, x, rect.y + 4, text, if index == 1 { tokens::PRIMARY } else { tokens::SECONDARY });
            }
        }
        if self.processes.is_empty() {
            widgets::label(surface, small, Rect::new(list.x, list.y + 20, list.width, list.height - 20), "No user process is running", tokens::DISABLED);
        }
        widgets::scrollbar(surface, Rect::new(list.x, list.y + 32, list.width, list.height - 38), self.first, rows, self.processes.len());
    }

    fn key(&mut self, key: Key) -> Reply {
        let at = self.processes.iter().position(|row| Some(row.pid) == self.chosen);
        let next = match key {
            Key::Down => at.map_or(0, |at| at + 1),
            Key::Up => at.map_or(0, |at| at.saturating_sub(1)),
            Key::Delete => return self.end_process(),
            _ => return Reply::Idle,
        };
        let Some(row) = self.processes.get(next) else { return Reply::Idle; };
        self.chosen = Some(row.pid);
        self.armed = false;
        self.first = self.first.clamp((next + 1).saturating_sub(self.rows()), next);
        Reply::Redraw
    }

    fn press(&mut self, x: i32, y: i32, _double: bool) -> Reply {
        if self.chosen.is_some() && self.end_rect().contains(x, y) { return self.end_process(); }
        let list = self.list();
        if !list.contains(x, y) || y < list.y + 32 { return Reply::Idle; }
        self.chosen = self.processes.get(self.first + ((y - list.y - 32) / ROW) as usize).map(|row| row.pid);
        self.armed = false;
        Reply::Redraw
    }

    fn wheel(&mut self, delta: i32) -> Reply {
        let limit = self.processes.len().saturating_sub(self.rows()) as i32;
        let next = (self.first as i32 - delta).clamp(0, limit) as usize;
        Reply::redraw(core::mem::replace(&mut self.first, next) != next)
    }

    fn tick(&mut self, now_ms: u64) -> Reply {
        if now_ms < self.next { return Reply::Idle; }
        self.next = now_ms + INTERVAL_MS;
        self.sample();
        Reply::Redraw
    }
}
