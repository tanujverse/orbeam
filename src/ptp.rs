//! The shared clock. A HomePod on software 27 insists on being the clock master, so we follow
//! its clock. Other speakers may only follow, and for those we can be the master instead.
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Nanoseconds on our clock: starts at wall time, then only ever moves forward.
pub fn now_ns() -> u64 {
    static START: OnceLock<(Instant, u64)> = OnceLock::new();
    let (i, base) = START
        .get_or_init(|| (Instant::now(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as u64));
    base + i.elapsed().as_nanos() as u64
}

fn stamp(ns: u64) -> [u8; 10] {
    let mut b = [0; 10];
    b[..6].copy_from_slice(&(ns / 1_000_000_000).to_be_bytes()[2..]);
    b[6..].copy_from_slice(&((ns % 1_000_000_000) as u32).to_be_bytes());
    b
}

fn unstamp(b: &[u8]) -> i64 {
    let s = b[..6].iter().fold(0i64, |a, x| a << 8 | *x as i64);
    s.wrapping_mul(1_000_000_000).wrapping_add(u32::from_be_bytes([b[6], b[7], b[8], b[9]]) as i64)
}

fn message(kind: u8, flags: u16, id: u64, seq: u16, control: u8, interval: i8, body: &[u8]) -> Vec<u8> {
    let mut m = vec![0x10 | kind, 2];
    m.extend((34 + body.len() as u16).to_be_bytes());
    m.extend([0, 0]);
    m.extend(flags.to_be_bytes());
    m.extend([0; 12]);
    m.extend(id.to_be_bytes());
    m.extend(1u16.to_be_bytes());
    m.extend(seq.to_be_bytes());
    m.extend([control, interval as u8]);
    m.extend(body);
    m
}

const WINDOW_NS: u64 = 4_000_000_000;
const STALE_NS: u64 = 3_000_000_000;
/// Typical shortest trip over Wi-Fi, which one-way messages cannot reveal.
const PATH_NS: i64 = 1_000_000;

/// What we know about the speaker's clock, built from its Sync and Follow_Up messages.
#[derive(Default)]
pub struct Follower {
    master: Option<u64>,
    pending: HashMap<u16, (u64, i64)>,
    samples: VecDeque<(u64, i64)>,
    pub counts: [u32; 16],
}

impl Follower {
    fn message(&mut self, m: &[u8], at: u64) {
        if m.len() < 34 || m[1] & 15 != 2 { return; }
        let kind = m[0] & 15;
        self.counts[kind as usize] += 1;
        if m.len() < 44 || kind != 0 && kind != 8 { return; }
        let id = u64::from_be_bytes(m[20..28].try_into().unwrap());
        if *self.master.get_or_insert(id) != id { return; }
        let seq = u16::from_be_bytes([m[30], m[31]]);
        let correction = i64::from_be_bytes(m[8..16].try_into().unwrap()) >> 16;
        let two_step = m[6] & 2 != 0;
        if kind == 0 && two_step {
            if self.pending.len() > 64 { self.pending.clear(); }
            self.pending.insert(seq, (at, correction));
            return;
        }
        let (at, extra) = if kind == 0 { (at, 0) } else {
            let Some(p) = self.pending.remove(&seq) else { return };
            p
        };
        let offset = unstamp(&m[34..44]).wrapping_add(correction).wrapping_add(extra).wrapping_sub(at as i64);
        self.samples.push_back((at, offset));
        while self.samples.front().is_some_and(|s| s.0 + WINDOW_NS < at) { self.samples.pop_front(); }
    }

    /// (clock id, their time minus ours). The largest sample had the least network delay.
    fn offset(&self, now: u64) -> Option<(u64, i64)> {
        if self.samples.len() < 4 || self.samples.back()?.0 + STALE_NS < now { return None; }
        Some((self.master?, self.samples.iter().map(|s| s.1).max()? + PATH_NS))
    }

    pub fn spread_ms(&self) -> f64 {
        let v = self.samples.iter().map(|s| s.1);
        (v.clone().max().unwrap_or(0) - v.min().unwrap_or(0)) as f64 / 1e6
    }
}

pub struct Clock {
    id: u64,
    lead: AtomicBool,
    stop: AtomicBool,
    pub follower: Mutex<Follower>,
}

impl Drop for Running { fn drop(&mut self) { self.0.stop.store(true, Ordering::Relaxed); } }
pub struct Running(pub Arc<Clock>);

impl Clock {
    /// The clock both sides use now: (its id, its time minus ours).
    pub fn shared(&self) -> Option<(u64, i64)> {
        if self.lead.load(Ordering::Relaxed) { return Some((self.id, 0)); }
        self.follower.lock().unwrap().offset(now_ns())
    }
    pub fn wait(&self, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        while self.shared().is_none() {
            if Instant::now() > end { return false; }
            thread::sleep(Duration::from_millis(50));
        }
        true
    }
    pub fn take_lead(&self) { self.lead.store(true, Ordering::Relaxed); }
}

pub fn start(peer: IpAddr, id: u64) -> io::Result<Running> {
    let bind = |p| {
        // A previous session in this process may still be letting go of the port.
        let any = if peer.is_ipv4() { "0.0.0.0" } else { "::" };
        let mut denied = false;
        let s = (0..20).find_map(|_| UdpSocket::bind((any, p)).map_err(|e| {
            denied = e.kind() == io::ErrorKind::PermissionDenied;
            thread::sleep(Duration::from_millis(50));
        }).ok());
        let s = s.ok_or_else(|| io::Error::other(if cfg!(target_os = "android") && denied {
            "This phone does not let apps keep time with an AirPlay speaker. It needs Android 13 or newer and the latest Google Play system update.".into()
        } else { format!("Another program on this computer is already sending to an AirPlay speaker (port {p}). Close it and try again.") }))?;
        s.set_read_timeout(Some(Duration::from_millis(100)))?;
        Ok::<_, io::Error>(s)
    };
    let (event, general) = (bind(319)?, bind(320)?);
    let (event_to, general_to) = (SocketAddr::new(peer, 319), SocketAddr::new(peer, 320));
    let clock = Arc::new(Clock { id, lead: false.into(), stop: false.into(), follower: Default::default() });

    for s in [event.try_clone()?, general.try_clone()?] {
        let (c, reply) = (clock.clone(), general.try_clone()?);
        thread::spawn(move || {
            let mut b = [0; 512];
            while !c.stop.load(Ordering::Relaxed) {
                let Ok((n, from)) = s.recv_from(&mut b) else { continue };
                let t = now_ns();
                if from.ip() != peer { continue; }
                c.follower.lock().unwrap().message(&b[..n], t);
                if c.lead.load(Ordering::Relaxed) && n >= 44 && b[0] & 15 == 1 {
                    let mut body = stamp(t).to_vec();
                    body.extend(&b[20..30]);
                    let seq = u16::from_be_bytes([b[30], b[31]]);
                    let _ = reply.send_to(&message(9, 0x0408, id, seq, 3, -3, &body), general_to);
                }
            }
        });
    }

    let c = clock.clone();
    thread::spawn(move || {
        let mut announce = vec![0; 13];
        announce.push(128); // priority1: below the 248 speakers use, so we win the election
        announce.extend(0xF8FE_436Au32.to_be_bytes());
        announce.push(248);
        announce.extend(id.to_be_bytes());
        announce.extend([0, 0, 0xA0, 0, 8, 0, 8]);
        announce.extend(id.to_be_bytes());
        let mut rate_info = vec![0, 3, 0, 28, 0, 0x80, 0xC2, 0, 0, 1];
        rate_info.extend([0; 22]);
        let mut seq = 0u16;
        while !c.stop.load(Ordering::Relaxed) {
            if c.lead.load(Ordering::Relaxed) {
                if seq % 4 == 0 {
                    let _ = general.send_to(&message(11, 0x0408, id, seq / 4, 5, -1, &announce), general_to);
                }
                let t = now_ns();
                let _ = event.send_to(&message(0, 0x0608, id, seq, 0, -3, &[0; 10]), event_to);
                let mut body = stamp(t).to_vec();
                body.extend(&rate_info);
                let _ = general.send_to(&message(8, 0x0408, id, seq, 2, -3, &body), general_to);
            } else if seq % 8 == 0 {
                // Sending first lets the speaker's clock messages back in through the PC's firewall.
                let _ = event.send_to(&message(1, 0x0408, id, seq, 1, 0, &[0; 10]), event_to);
                let _ = general.send_to(&message(12, 0x0408, id, seq, 5, 0x7F, &[0xFF; 10]), general_to);
            }
            thread::sleep(Duration::from_millis(125));
            seq = seq.wrapping_add(1);
        }
    });
    Ok(Running(clock))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stamps_round_trip() {
        assert_eq!(stamp(2_000_000_005), [0, 0, 0, 0, 0, 2, 0, 0, 0, 5]);
        assert_eq!(unstamp(&stamp(2_000_000_005)), 2_000_000_005);
    }
    #[test]
    fn follows_least_delayed_sample_and_ignores_other_clocks() {
        let mut f = Follower::default();
        let base = 1_800_000_000_000_000_000u64;
        for i in 0..8u16 {
            let sent = 5_000_000_000 + i as u64 * 125_000_000; // speaker uptime
            let delay = if i == 3 { 0 } else { 7_000_000 };
            let at = base + i as u64 * 125_000_000 + delay;
            f.message(&message(0, 0x0608, 42, i, 0, -3, &[0; 10]), at);
            f.message(&message(8, 0x0408, 42, i, 2, -3, &stamp(sent)), at + 1);
            f.message(&message(0, 0x0408, 99, i, 0, -3, &stamp(1)), at);
        }
        let now = base + 1_000_000_000;
        assert_eq!(f.offset(now), Some((42, 5_000_000_000 - base as i64 + PATH_NS)));
        assert_eq!(f.offset(now + 10 * STALE_NS), None);
    }
}
