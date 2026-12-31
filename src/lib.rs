//! Sends sound to an AirPlay 2 speaker.
mod crypto;
pub mod live;
pub mod mute;
mod ptp;

use crypto::*;
use mdns_sd::{ServiceDaemon, ServiceEvent};
use plist::{Dictionary, Value};
use rand::Rng;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

const FRAMES: usize = 352;
const RATE: u64 = 44100;

/// What the person sees.
#[derive(Clone, Debug, PartialEq)]
pub enum Status { Idle, Connecting, Playing, Reconnecting, Yielded, Failed(String) }

/// Shared between the sender and whatever controls it: a window or the command line.
pub struct Control {
    pub stop: AtomicBool,
    /// Take the speaker back from the device that took it.
    pub resume: AtomicBool,
    /// In decibels, -30 to 0, or -144 for silent. None until the speaker has told us.
    pub volume: Mutex<Option<f32>>,
    /// Keep this computer's own speakers silent while playing.
    pub mute_pc: AtomicBool,
    /// How loud the bass and the rest are right now, 0 to 1, as `f32` bits.
    pub heard: [AtomicU32; 2],
    status: Mutex<Status>,
    changed: Box<dyn Fn() + Send + Sync>,
}

impl Control {
    pub fn new(changed: impl Fn() + Send + Sync + 'static) -> Self {
        Control { stop: false.into(), resume: false.into(), volume: Mutex::new(None), mute_pc: false.into(), heard: Default::default(), status: Mutex::new(Status::Idle), changed: Box::new(changed) }
    }
    pub fn status(&self) -> Status { self.status.lock().unwrap().clone() }
    fn set(&self, s: Status) {
        log(&format!("status {s:?}"));
        *self.status.lock().unwrap() = s;
        (self.changed)();
    }
    /// Waits, but returns early with true if the person wants something.
    fn wait(&self, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        loop {
            if self.stop.load(Relaxed) || self.resume.load(Relaxed) { return true; }
            if Instant::now() >= end { return false; }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

pub enum Source { Live, Pcm(Vec<i16>) }

pub struct Options {
    /// Skips looking for the speaker on the network.
    pub ip: Option<IpAddr>,
    /// None takes the first HomePod found.
    pub name: Option<String>,
    pub latency_ms: u64,
    pub source: Source,
    /// Test option: leaves out every Nth packet to check that the speaker can recover it.
    pub drop_every: Option<usize>,
    pub own_clock: bool,
    pub peers: bool,
}

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;

struct Keys { write: [u8; 32], read: [u8; 32], sent: u64, got: u64 }

struct Rtsp { tcp: TcpStream, buf: Vec<u8>, keys: Option<Keys>, cseq: u32, uri: String }

impl Rtsp {
    fn fill(&mut self) -> io::Result<()> {
        if let Some(k) = &mut self.keys {
            let mut len = [0; 2];
            self.tcp.read_exact(&mut len)?;
            let mut b = vec![0; u16::from_le_bytes(len) as usize + 16];
            self.tcp.read_exact(&mut b)?;
            self.buf.extend(open(&k.read, k.got, &len, &b)?);
            k.got += 1;
        } else {
            let mut b = [0; 4096];
            let n = self.tcp.read(&mut b)?;
            if n == 0 { return Err(io::ErrorKind::UnexpectedEof.into()); }
            self.buf.extend(&b[..n]);
        }
        Ok(())
    }

    fn send(&mut self, method: &str, uri: &str, kind: &str, extra: &str, body: &[u8]) -> Res<Vec<u8>> {
        self.cseq += 1;
        let mut msg = format!("{method} {uri} RTSP/1.0\r\nCSeq: {}\r\nUser-Agent: AirPlay/745.83\r\n{extra}", self.cseq);
        if !body.is_empty() { msg += &format!("Content-Type: {kind}\r\nContent-Length: {}\r\n", body.len()); }
        let mut msg = (msg + "\r\n").into_bytes();
        msg.extend(body);
        match &mut self.keys {
            None => self.tcp.write_all(&msg)?,
            Some(k) => for c in msg.chunks(1024) {
                let len = (c.len() as u16).to_le_bytes();
                let mut f = len.to_vec();
                f.extend(seal(&k.write, k.sent, &len, c));
                k.sent += 1;
                self.tcp.write_all(&f)?;
            },
        }
        let head = loop {
            if let Some(p) = self.buf.windows(4).position(|w| w == b"\r\n\r\n") { break p + 4; }
            self.fill()?;
        };
        let text = String::from_utf8_lossy(&self.buf[..head]).to_string();
        let len = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:")?.trim().parse().ok()).unwrap_or(0);
        while self.buf.len() < head + len { self.fill()?; }
        let rest = self.buf.split_off(head + len);
        let body = std::mem::replace(&mut self.buf, rest).split_off(head);
        let status = text.lines().next().unwrap_or("").to_string();
        if status.split(' ').nth(1) != Some("200") { return Err(format!("speaker refused {method}: {status}").into()); }
        Ok(body)
    }

    fn setup(&mut self, d: Dictionary) -> Res<Dictionary> {
        let body = to_plist(Value::Dictionary(d))?;
        let r = self.send("SETUP", &self.uri.clone(), "application/x-apple-binary-plist", "", &body)?;
        Ok(Value::from_reader(io::Cursor::new(r))?.into_dictionary().ok_or("unexpected SETUP answer")?)
    }

    fn pair(&mut self) -> Res<Vec<u8>> {
        let post = |s: &mut Self, b: &[u8]| s.send("POST", "/pair-setup", "application/octet-stream", "X-Apple-HKP: 4\r\n", b);
        let m2 = post(self, &tlv_encode(&[(0, &[0]), (6, &[1]), (0x13, &[0x10])]))?;
        let (Some(salt), Some(b)) = (tlv_get(&m2, 2), tlv_get(&m2, 3)) else { return Err("speaker refused pairing".into()) };
        let (a, proof, key, expect) = srp_client(&salt, &b)?;
        let m4 = post(self, &tlv_encode(&[(6, &[3]), (3, &a), (4, &proof)]))?;
        if tlv_get(&m4, 4).as_deref() != Some(&expect[..]) { return Err("pairing proof did not match".into()); }
        self.keys = Some(Keys {
            write: derive(&key, "Control-Salt", "Control-Write-Encryption-Key"),
            read: derive(&key, "Control-Salt", "Control-Read-Encryption-Key"),
            sent: 0, got: 0,
        });
        Ok(key)
    }
}

fn to_plist(v: Value) -> Res<Vec<u8>> {
    let mut b = vec![];
    v.to_writer_binary(&mut b)?;
    Ok(b)
}

macro_rules! dict { ($($k:literal: $v:expr),* $(,)?) => {{ let mut d = Dictionary::new(); $(d.insert($k.into(), Value::from($v));)* d }}; }

fn uuid() -> String {
    let b: [u8; 16] = rand::random();
    let h: String = b.iter().map(|x| format!("{x:02X}")).collect();
    format!("{}-{}-4{}-A{}-{}", &h[..8], &h[8..12], &h[13..16], &h[17..20], &h[20..])
}

/// ALAC "uncompressed" stereo frame: valid ALAC without needing an encoder.
fn alac(pcm: &[i16]) -> Vec<u8> {
    let (mut out, mut acc, mut bits) = (Vec::with_capacity(pcm.len() * 2 + 4), 0u64, 0);
    let mut put = |v: u64, n: u32| {
        acc = acc << n | v;
        bits += n;
        while bits >= 8 { bits -= 8; out.push((acc >> bits) as u8); }
        acc &= (1 << bits) - 1;
    };
    put(1, 3); // stereo pair element
    put(0, 19);
    put(1, 1); // not compressed
    pcm.iter().for_each(|s| put(*s as u16 as u64, 16));
    put(7, 3); // end
    put(0, 7);
    out
}

/// Answers the speaker's own requests on the event channel; it hangs up if nobody does.
fn events(mut tcp: TcpStream, secret: &[u8]) {
    let k = ["Events-Write-Encryption-Key", "Events-Read-Encryption-Key"].map(|i| derive(secret, "Events-Salt", i));
    thread::spawn(move || {
        let (mut n, mut swap) = (0, false);
        loop {
            let mut len = [0; 2];
            if tcp.read_exact(&mut len).is_err() { return; }
            let mut b = vec![0; u16::from_le_bytes(len) as usize + 16];
            if tcp.read_exact(&mut b).is_err() { return; }
            if n == 0 { swap = open(&k[0], 0, &len, &b).is_err(); }
            let Ok(req) = open(&k[swap as usize], n, &len, &b) else { return };
            // shortcut: one reply per block, parse Content-Length if a speaker sends requests over 1 KB
            let text = String::from_utf8_lossy(&req);
            let cseq = text.lines().find_map(|l| l.strip_prefix("CSeq:")).unwrap_or("0").trim().to_string();
            let r = format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nContent-Length: 0\r\n\r\n");
            let l = (r.len() as u16).to_le_bytes();
            let mut f = l.to_vec();
            f.extend(seal(&k[!swap as usize], n, &l, r.as_bytes()));
            if tcp.write_all(&f).is_err() { return; }
            n += 1;
        }
    });
}

/// Reports every HomePod on the network until `each` returns false or time runs out.
pub fn browse(limit: Duration, mut each: impl FnMut(String, SocketAddr) -> bool) -> Res<()> {
    browse_models(limit, |name, addr, _| each(name, addr))
}

/// Tells the tall HomePods, first and second generation, from the mini.
fn is_tall(model: &str) -> bool { ["AudioAccessory1,", "AudioAccessory6,"].iter().any(|m| model.starts_with(m)) }

/// As `browse`, and also says whether each speaker is a tall HomePod.
pub fn browse_models(limit: Duration, mut each: impl FnMut(String, SocketAddr, bool) -> bool) -> Res<()> {
    let mdns = ServiceDaemon::new()?;
    let rx = mdns.browse("_airplay._tcp.local.")?;
    let end = Instant::now() + limit;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        let Ok(ServiceEvent::ServiceResolved(i)) = rx.recv_timeout(left) else { continue };
        let model = i.get_property_val_str("model").unwrap_or("");
        if !model.starts_with("AudioAccessory") { continue; }
        let label = i.get_fullname().split("._airplay").next().unwrap_or("").to_string();
        let Some(ip) = i.get_addresses_v4().into_iter().next() else { continue };
        if !each(label, (*ip, i.get_port()).into(), is_tall(model)) { break; }
    }
    let _ = mdns.shutdown();
    Ok(())
}

fn find(name: Option<&str>) -> Res<SocketAddr> {
    let mut found = None;
    browse(Duration::from_secs(8), |label, addr| {
        if name.is_none_or(|n| label.eq_ignore_ascii_case(n)) { found = Some(addr); }
        found.is_none()
    })?;
    Ok(found.ok_or("The speaker was not found on this network.")?)
}

/// `beeps` short notes every two seconds, so a listener can tell tests apart by counting.
pub fn chime(seconds: u64, beeps: u64) -> Vec<i16> {
    (0..RATE * seconds).flat_map(|i| {
        let t = (i % (RATE * 2)) as f64 / RATE as f64;
        let (n, t) = ((t / 0.3) as u64, t % 0.3);
        let v = if n < beeps { ((t * 880.0 * std::f64::consts::TAU).sin() * (-8.0 * t).exp() * 16000.0) as i16 } else { 0 };
        [v, v]
    }).collect()
}

/// Loudness of the sound below about 200 Hz and above it. `bass` carries the filter on to the next packet.
fn loudness(pcm: &[i16], bass: &mut f32) -> [f32; 2] {
    let mut sum = [0.0f32; 2];
    for f in pcm.chunks_exact(2) {
        let x = (f[0] as f32 + f[1] as f32) / 65536.0;
        *bass += (x - *bass) * 0.028;
        sum[0] += *bass * *bass;
        sum[1] += (x - *bass) * (x - *bass);
    }
    sum.map(|s| (s / (pcm.len() / 2).max(1) as f32).sqrt().min(1.0))
}

/// Adds a line to the log file next to the program.
pub fn log(line: &str) {
    static FILE: std::sync::OnceLock<Option<Mutex<std::fs::File>>> = std::sync::OnceLock::new();
    let file = FILE.get_or_init(|| std::fs::OpenOptions::new().create(true).append(true).open("orbeam-log.txt").ok().map(Mutex::new));
    if let Some(f) = file { let _ = writeln!(f.lock().unwrap(), "{} {line}", ptp::now_ns() / 1_000_000); }
}

fn log_plist(what: &str, b: &[u8]) {
    match Value::from_reader(io::Cursor::new(b)) {
        Ok(v) => log(&format!("{what}: {v:?}")),
        Err(_) => log(&format!("{what}: {} bytes, not a plist", b.len())),
    }
}

pub fn read_wav(path: &str) -> Res<Vec<i16>> {
    let b = std::fs::read(path)?;
    let (mut i, mut ok) = (12, false);
    while b.starts_with(b"RIFF") && i + 8 <= b.len() {
        let end = (i + 8).saturating_add(u32::from_le_bytes(b[i + 4..i + 8].try_into()?) as usize).min(b.len());
        let c = &b[i + 8..end];
        match &b[i..i + 4] {
            b"fmt " => ok = c.len() >= 16 && c[..8] == [1, 0, 2, 0, 0x44, 0xAC, 0, 0] && c[14] == 16,
            b"data" if ok => return Ok(c.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]])).collect()),
            _ => {}
        }
        i = end + (end & 1);
    }
    Err("the file must be a 16-bit stereo 44.1 kHz WAV".into())
}

fn set_volume(r: &mut Rtsp, db: f32) -> Res<()> {
    let uri = r.uri.clone();
    r.send("SET_PARAMETER", &uri, "text/parameters", "", format!("volume: {db:.6}\r\n").as_bytes())?;
    Ok(())
}

fn parse_volume(b: &[u8]) -> Option<f32> {
    let v = std::str::from_utf8(b).ok()?.trim().strip_prefix("volume:")?.trim().parse::<f32>().ok()?;
    (-144.0..=0.0).contains(&v).then_some(v)
}

/// How a session that had started came to an end.
enum End { Finished, Taken(SocketAddr), Lost(String) }

/// True when the speaker itself ended things: it closed the connection or refused us, rather than going quiet.
fn ended_by_speaker(e: &(dyn std::error::Error + 'static)) -> bool {
    use io::ErrorKind::*;
    match e.downcast_ref::<io::Error>() {
        Some(e) => matches!(e.kind(), UnexpectedEof | ConnectionReset | BrokenPipe),
        None => true,
    }
}

/// One detail from what the speaker says about itself, without disturbing what it plays.
fn ask(addr: SocketAddr, key: &str) -> Res<Value> {
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(3))?;
    tcp.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut r = Rtsp { tcp, buf: vec![], keys: None, cseq: 0, uri: String::new() };
    let info = Value::from_reader(io::Cursor::new(r.send("GET", "/info", "", "", b"")?))?;
    Ok(info.as_dictionary().and_then(|d| d.get(key)).cloned().ok_or(format!("no {key}"))?)
}

/// The number the speaker gives for its colour. None if it does not answer or says none.
pub fn colour_code(addr: SocketAddr) -> Option<u32> {
    let code = ask(addr, "deviceEnclosureColor");
    log(&format!("speaker colour {code:?}"));
    code.ok()?.as_string()?.parse().ok()
}

/// Asks the speaker whether any device is playing to it. None if it does not answer.
fn in_use(addr: SocketAddr) -> Option<bool> {
    match ask(addr, "statusFlags").and_then(|v| Ok(v.as_unsigned_integer().ok_or("no status")?)) {
        Ok(flags) => { log(&format!("speaker status {flags:#x}")); Some(flags & 1 << 17 != 0) }
        Err(e) => { log(&format!("speaker status unknown: {e}")); None }
    }
}

/// Decides when a speaker that another device took is free again: only after it was seen in use,
/// then free twice in a row. If it was simply stopped, it stays stopped.
#[derive(Default)]
struct Handover { seen: bool, free: u32 }

impl Handover {
    fn is_free(&mut self, in_use: Option<bool>) -> bool {
        match in_use {
            Some(true) => (self.seen, self.free) = (true, 0),
            Some(false) if self.seen => self.free += 1,
            _ => self.free = 0,
        }
        self.free >= 2
    }
}

/// Plays until the sound ends or `ctl.stop` is set, reconnecting and making way as needed.
pub fn run(o: &Options, ctl: &Control) -> Res<()> {
    let res = keep_playing(o, ctl);
    ctl.set(match &res { Ok(()) => Status::Idle, Err(e) => Status::Failed(e.to_string()) });
    res
}

fn keep_playing(o: &Options, ctl: &Control) -> Res<()> {
    log(&format!("=== {}", env!("CARGO_PKG_VERSION")));
    ctl.set(Status::Connecting);
    let live = matches!(o.source, Source::Live);
    let (mut started, mut pause) = (false, 1);
    loop {
        let begun = Instant::now();
        let end = match session(o, ctl, &mut started) {
            _ if ctl.stop.load(Relaxed) => return Ok(()),
            Err(e) if !started || !live => return Err(e),
            Err(e) => End::Lost(e.to_string()),
            Ok(End::Lost(e)) if !live => return Err(e.into()),
            Ok(end) => end,
        };
        match end {
            End::Finished => return Ok(()),
            End::Taken(_) if !live => return Err("Another device took over the speaker.".into()),
            End::Taken(addr) => {
                ctl.resume.store(false, Relaxed);
                ctl.set(Status::Yielded);
                let mut handover = Handover::default();
                while !handover.is_free(in_use(addr)) && !ctl.wait(Duration::from_secs(2)) {}
                if ctl.stop.load(Relaxed) { return Ok(()); }
                ctl.resume.store(false, Relaxed);
                ctl.set(Status::Connecting);
                pause = 1;
            }
            End::Lost(e) => {
                log(&format!("lost: {e}"));
                if begun.elapsed() > Duration::from_secs(60) { pause = 1; }
                ctl.set(Status::Reconnecting);
                if ctl.wait(Duration::from_secs(pause)) && ctl.stop.load(Relaxed) { return Ok(()); }
                pause = (pause * 2).min(10);
            }
        }
    }
}

/// Connects and plays until the sound ends, the person stops it, or the speaker is gone.
/// Sets `started` once everything on this computer and the speaker has worked.
fn session(o: &Options, ctl: &Control, started: &mut bool) -> Res<End> {
    let live = matches!(o.source, Source::Live);
    let pcm: &[i16] = match &o.source { Source::Pcm(p) => p, Source::Live => &[] };
    let latency_ms = o.latency_ms;
    let addr = match o.ip { Some(ip) => SocketAddr::new(ip, 7000), None => find(o.name.as_deref())? };

    let connect = || -> Res<(TcpStream, IpAddr)> {
        let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
            .map_err(|e| { log(&format!("connect: {e}")); "The speaker did not answer. Check that it is on and on the same network." })?;
        tcp.set_read_timeout(Some(Duration::from_secs(10)))?;
        tcp.set_nodelay(true)?;
        let me = tcp.local_addr()?.ip();
        Ok((tcp, me))
    };
    let (tcp, me) = connect()?;
    log(&format!("speaker {addr}, this computer {me}"));
    let mut rng = rand::thread_rng();
    let mac: [u8; 6] = { let mut m: [u8; 6] = rng.gen(); m[0] = m[0] & 0xFC | 2; m };
    let mac_text = mac.map(|b| format!("{b:02X}")).join(":");
    let clock_id = u64::from_be_bytes([mac[0], mac[1], mac[2], 0xFF, 0xFE, mac[3], mac[4], mac[5]]);
    let mut r = Rtsp { tcp, buf: vec![], keys: None, cseq: 0, uri: format!("rtsp://{me}/{}", rng.gen::<u32>()) };

    let info = r.send("GET", "/info", "", "", b"")?;
    log_plist("info", &info);
    let info = Value::from_reader(io::Cursor::new(&info)).ok();
    let usual = info.as_ref().and_then(Value::as_dictionary).and_then(|d| d.get("initialVolume")).and_then(Value::as_real);
    // Speakers disagree on leading zeros in the pairing numbers, so about 1 try in 64 can fail.
    let mut tries = 1;
    let secret = loop {
        match r.pair() {
            Ok(k) => break k,
            Err(e) if tries < 4 => log(&format!("pairing try {tries} failed: {e}")),
            Err(e) => return Err(e),
        }
        tries += 1;
        thread::sleep(Duration::from_millis(300));
        (r.tcp, r.buf, r.cseq) = (connect()?.0, vec![], 0);
    };
    let running = ptp::start(addr.ip(), clock_id)?;
    let clock = &running.0;
    let own_clock = o.own_clock;
    if own_clock { clock.take_lead(); }
    let peer_id = uuid();
    let mut peer = dict! { "Addresses": vec![Value::from(me.to_string())], "ID": peer_id.clone(), "SupportsClockPortMatchingOverride": true };
    if own_clock { peer.insert("ClockID".into(), (clock_id as i64).into()); }
    let mut setup = dict! {
        "deviceID": mac_text.clone(), "macAddress": mac_text, "sessionUUID": uuid(),
        "groupContainsGroupLeader": false, "isMultiSelectAirPlay": true, "senderSupportsRelay": false,
        "timingProtocol": "PTP", "timingPeerInfo": Value::Dictionary(peer.clone()), "name": if cfg!(target_os = "android") { "Android phone" } else { "Windows PC" }, "model": "Windows",
        "osName": "Windows", "osVersion": "10.0", "sourceVersion": "745.83", "statsCollectionEnabled": false,
    };
    if own_clock { setup.insert("timingPeerList".into(), vec![Value::Dictionary(peer.clone())].into()); }
    let answer = r.setup(setup)?;
    log(&format!("session: {answer:?}"));
    let port = |d: &Dictionary, k: &str| d.get(k).and_then(Value::as_unsigned_integer).and_then(|p| u16::try_from(p).ok()).filter(|p| *p != 0);
    if let Some(p) = port(&answer, "eventPort") {
        events(TcpStream::connect_timeout(&SocketAddr::new(addr.ip(), p), Duration::from_secs(5))?, &secret);
    }
    let their_peer = answer.get("timingPeerInfo").cloned();
    let uri = r.uri.clone();

    let any = if me.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
    let (audio, control) = (UdpSocket::bind(any)?, UdpSocket::bind(any)?);
    let key: [u8; 32] = rng.gen();
    let latency = latency_ms * RATE / 1000;
    let answer = r.setup(dict! { "streams": vec![Value::Dictionary(dict! {
        "type": 96i64, "ct": 2i64, "audioFormat": 0x40000i64, "sr": RATE as i64, "spf": FRAMES as i64,
        "audioMode": "default", "isMedia": true, "controlPort": control.local_addr()?.port() as i64,
        "latencyMin": latency.min(11025) as i64, "latencyMax": latency.max(88200) as i64, "shk": Value::Data(key.to_vec()),
        "supportsDynamicStreamID": false, "streamConnectionID": rng.gen::<u32>() as i64,
    })] })?;
    log(&format!("stream: {answer:?}"));
    let stream = answer.get("streams").and_then(Value::as_array).and_then(|a| a.first()).and_then(Value::as_dictionary).ok_or("speaker gave no stream")?;
    let audio_to = SocketAddr::new(addr.ip(), port(stream, "dataPort").ok_or("speaker gave no audio port")?);
    let control_to = SocketAddr::new(addr.ip(), port(stream, "controlPort").ok_or("speaker gave no control port")?);

    // Newer speakers may only send their clock once told who takes part, so ask if it is missing.
    let mut locked = !o.peers && clock.wait(Duration::from_secs(4));
    if !locked && !own_clock {
        let list = Value::Array(their_peer.into_iter().chain([Value::Dictionary(peer)]).collect());
        let res = r.send("SETPEERSX", &uri, "/peer-list-changed-x", "", &to_plist(list)?);
        log(&format!("SETPEERSX: {:?}", res.map(|b| b.len()).map_err(|e| e.to_string())));
        locked = clock.wait(Duration::from_secs(4));
    }
    let clock_report = || {
        let f = clock.follower.lock().unwrap();
        format!("clock messages from speaker: sync {}, follow-up {}, announce {}, delay-request {}, spread {:.2} ms",
            f.counts[0], f.counts[8], f.counts[11], f.counts[1], f.spread_ms())
    };
    log(&clock_report());
    if own_clock {
        log("Using this computer's clock");
        thread::sleep(Duration::from_secs(2));
    } else if locked {
        log("Following the speaker's clock");
    } else {
        log("No clock messages arrived from the speaker (a firewall may be blocking them). Using this computer's clock instead");
        clock.take_lead();
        thread::sleep(Duration::from_secs(2));
    }
    log(&format!("shared clock {:x?}", clock.shared()));

    let (first_seq, base, ssrc): (u16, u32, u32) = (rng.gen(), rng.gen(), rng.gen());
    r.send("RECORD", &uri, "", "", b"")?;
    let from = format!("RTP-Info: seq={first_seq};rtptime={base}\r\n");
    let flushed = r.send("FLUSH", &uri, "", &from, b"");
    log(&format!("FLUSH: {:?}", flushed.map(|b| b.len()).map_err(|e| e.to_string())));
    let start_volume = *ctl.volume.lock().unwrap().get_or_insert(usual.unwrap_or(-15.0) as f32);
    set_volume(&mut r, start_volume)?;
    if ctl.stop.load(Relaxed) {
        let _ = r.send("TEARDOWN", &uri, "", "", b"");
        return Ok(End::Finished);
    }

    // Recent packets, so lost ones can be sent again when the speaker asks.
    let recent = Mutex::new(VecDeque::<(u16, Vec<u8>)>::new());
    let resent = AtomicU32::new(0);
    let stop = AtomicBool::new(false);
    control.set_read_timeout(Some(Duration::from_millis(100)))?;
    log(&format!("playing with {latency_ms} ms delay"));
    ctl.set(Status::Playing);
    let queue = Mutex::new(live::Queue::new());

    let end = thread::scope(|s| -> Res<Result<Rtsp, End>> {
        let resend = || {
            let mut b = [0; 256];
            while !stop.load(Relaxed) {
                let Ok((n, from)) = control.recv_from(&mut b) else { continue };
                if from.ip() != addr.ip() || n < 8 { continue; }
                if b[1] & 0x7F != 0x55 { log(&format!("control message {:02x?}", &b[..n.min(32)])); continue; }
                let (first, count) = (u16::from_be_bytes([b[4], b[5]]), u16::from_be_bytes([b[6], b[7]]));
                for (s, p) in recent.lock().unwrap().iter().filter(|(s, _)| s.wrapping_sub(first) < count) {
                    let mut m = vec![0x80, 0xD6];
                    m.extend(s.to_be_bytes());
                    m.extend(p);
                    let _ = control.send_to(&m, control_to);
                    resent.fetch_add(1, Relaxed);
                }
            }
        };
        s.spawn(resend);
        // The speaker drops us without regular feedback; a slow answer must not hold up the sound.
        let (rtsp, stopped) = (r, &stop);
        let feedback = s.spawn(move || -> Result<Rtsp, (bool, String)> {
            let mut r = rtsp;
            let (mut volume, mut last) = (start_volume, vec![]);
            let ask = |r: &mut Rtsp, volume: &mut f32, last: &mut Vec<u8>| -> Res<()> {
                let answer = r.send("POST", "/feedback", "", "", b"")?;
                if answer != *last { log_plist("feedback", &answer); *last = answer; }
                // The volume can also be changed on the speaker itself.
                if let Ok(Some(v)) = r.send("GET_PARAMETER", &r.uri.clone(), "text/parameters", "", b"volume\r\n").map(|b| parse_volume(&b)) {
                    let mut wanted = ctl.volume.lock().unwrap();
                    if *wanted == Some(*volume) && (v - *volume).abs() > 0.01 {
                        log(&format!("volume changed on the speaker: {v}"));
                        (*volume, *wanted) = (v, Some(v));
                        drop(wanted);
                        (ctl.changed)();
                    }
                }
                Ok(())
            };
            let mut step = || -> Res<bool> {
                ask(&mut r, &mut volume, &mut last)?;
                // Checked after asking, so a computer that slept still learns that it was replaced.
                if stopped.load(Relaxed) { return Ok(false); }
                for _ in 0..20 {
                    if stopped.load(Relaxed) { break; }
                    let wanted = ctl.volume.lock().unwrap().unwrap_or(volume);
                    if wanted != volume { set_volume(&mut r, wanted)?; volume = wanted; }
                    thread::sleep(Duration::from_millis(100));
                }
                Ok(true)
            };
            loop {
                match step() {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(e) => { log(&format!("feedback failed: {e}")); stopped.store(true, Relaxed); return Err((ended_by_speaker(&*e), e.to_string())); }
                }
            }
            Ok(r)
        });

        let capture = live.then(|| s.spawn(|| {
            let res = live::capture(&queue, &stop, &ctl.mute_pc);
            stop.store(true, Relaxed);
            res
        }));
        let play = || -> io::Result<()> {
            let start = ptp::now_ns();
            let (mut anchored, mut reported) = (false, String::new());
            let mut bass = 0.0;
            for i in 0.. {
                if stop.load(Relaxed) || ctl.stop.load(Relaxed) { break; }
                if !live && i * FRAMES * 2 >= pcm.len() { break; }
                let frame = (i * FRAMES) as u64;
                let due = start + frame * 1_000_000_000 / RATE;
                let now = ptp::now_ns();
                if now > due + 2_000_000_000 { return Err(io::Error::other("this computer paused")); }
                if let Some(w) = due.checked_sub(now) { thread::sleep(Duration::from_nanos(w)); }
                let (seq, ts) = (first_seq.wrapping_add(i as u16), base.wrapping_add(frame as u32));
                // More often at first: the speaker stays silent until one of these arrives.
                if i % 125 == 0 || i < 125 && i % 25 == 0 {
                    if let Some((id, offset)) = clock.shared() {
                        // "The frame `latency` before this one plays now, on the shared clock."
                        let mut m = vec![if anchored { 0x80 } else { 0x90 }, 0xD7, 0, 6];
                        m.extend(ts.wrapping_sub(latency as u32).to_be_bytes());
                        m.extend((due as i64).wrapping_add(offset).to_be_bytes());
                        m.extend(ts.to_be_bytes());
                        m.extend(id.to_be_bytes());
                        let _ = control.send_to(&m, control_to);
                        if !anchored { log(&format!("first anchor {m:02x?}")); }
                        anchored = true;
                    } else { log("no shared clock, timing message skipped"); }
                }
                let full = if live { queue.lock().unwrap().take() } else {
                    let mut c: Vec<i16> = pcm[i * FRAMES * 2..].iter().take(FRAMES * 2).copied().collect();
                    c.resize(FRAMES * 2, 0);
                    c
                };
                if live && i % 1250 == 1249 {
                    let report = queue.lock().unwrap().report();
                    if report != reported { log(&report); reported = report; }
                }
                for (to, v) in ctl.heard.iter().zip(loudness(&full, &mut bass)) { to.store(v.to_bits(), Relaxed); }
                let mut p = vec![0x80, if i == 0 { 0xE0 } else { 0x60 }];
                p.extend(seq.to_be_bytes());
                p.extend(ts.to_be_bytes());
                p.extend(ssrc.to_be_bytes());
                let body = seal(&key, i as u64, &p[4..12], &alac(&full));
                p.extend(body);
                p.extend((i as u64).to_le_bytes());
                if o.drop_every.is_none_or(|n| i % n != n - 1) {
                    // A short network drop heals by itself; the feedback thread notices a long one.
                    let _ = audio.send_to(&p, audio_to);
                }
                let mut q = recent.lock().unwrap();
                q.push_back((seq, p));
                if q.len() > 1000 { q.pop_front(); }
            }
            thread::sleep(Duration::from_millis(latency_ms + 300));
            Ok(())
        };
        let played = play();
        stop.store(true, Relaxed); // before any early return, or the other threads never end
        if live { log(&queue.lock().unwrap().report()); }
        if let Some(c) = capture { c.join().unwrap()?; }
        *started = true;
        Ok(match (feedback.join().unwrap(), played) {
            (Err((true, _)), _) => Err(End::Taken(addr)),
            (Err((false, e)), _) => Err(End::Lost(e)),
            (_, Err(e)) => Err(End::Lost(e.to_string())),
            (Ok(r), Ok(())) => Ok(r),
        })
    })?;
    log(&clock_report());
    let mut r = match end {
        Ok(r) => r,
        Err(End::Taken(_)) => {
            // A speaker that restarts closes the connection too, but then it does not answer for a while.
            thread::sleep(Duration::from_secs(3));
            return Ok(if connect().is_ok() { End::Taken(addr) } else { End::Lost("the speaker closed the connection and does not answer".into()) });
        }
        Err(e) => return Ok(e),
    };
    r.send("TEARDOWN", &uri, "", "", b"")?;
    log(&format!("done, packets sent again after loss: {}", resent.load(Relaxed)));
    Ok(End::Finished)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_speaker_tells_its_colour() {
        for (key, code, want) in [("deviceEnclosureColor", "1", Some(1)), ("deviceEnclosureColor", "plaid", None), ("name", "1", None)] {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let t = std::thread::spawn(move || {
                let mut c = l.accept().unwrap().0;
                let _ = c.read(&mut [0; 2048]).unwrap();
                let mut body = vec![];
                Value::Dictionary([(key.to_string(), Value::String(code.into()))].into_iter().collect()).to_writer_binary(&mut body).unwrap();
                c.write_all(format!("RTSP/1.0 200 OK\r\nContent-Length: {}\r\nCSeq: 1\r\n\r\n", body.len()).as_bytes()).unwrap();
                c.write_all(&body).unwrap();
            });
            assert_eq!(colour_code(addr), want);
            t.join().unwrap();
        }
    }
    #[test]
    fn models_are_told_apart() {
        assert_eq!(["AudioAccessory1,1", "AudioAccessory1,2", "AudioAccessory5,1", "AudioAccessory6,1"].map(is_tall), [true, true, false, true]);
    }

    #[test]
    fn bass_and_treble_are_told_apart() {
        for (hz, louder) in [(60.0, 0), (3000.0, 1)] {
            let pcm: Vec<i16> = (0..4410).flat_map(|n| { let v = ((n as f32 * hz / 44100.0 * std::f32::consts::TAU).sin() * 20000.0) as i16; [v, v] }).collect();
            let v = loudness(&pcm, &mut 0.0);
            assert!(v[louder] > 3.0 * v[1 - louder] && v[louder] < 0.7, "{hz} Hz: {v:?}");
        }
        assert_eq!(loudness(&[0; 100], &mut 0.0), [0.0, 0.0]);
    }

    #[test]
    fn reads_volume_answers_and_ignores_nonsense() {
        assert_eq!(parse_volume(b"volume: -15.000000\r\n"), Some(-15.0));
        assert_eq!([&b"volume: nan"[..], b"volume: 7", b"", b"\xff"].map(parse_volume), [None; 4]);
    }

    #[test]
    fn resumes_only_after_another_device_has_let_go() {
        let run = |seen: &[Option<bool>]| { let mut h = Handover::default(); seen.iter().map(|s| h.is_free(*s)).collect::<Vec<_>>() };
        let (busy, free) = (Some(true), Some(false));
        assert_eq!(run(&[free, busy, free, free]), [false, false, false, true]);
        assert_eq!(run(&[busy, free, busy, free, None, free]), [false; 6]);
        assert_eq!(run(&[free; 5]), [false; 5]); // stopped, never taken
    }

    #[test]
    fn reads_the_in_use_flag_from_the_speaker() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let t = thread::spawn(move || for flags in [0x1a0404i64, 0x98404] {
            let (mut c, _) = server.accept().unwrap();
            let _ = c.read(&mut [0; 1024]).unwrap();
            let body = to_plist(Value::Dictionary(dict! { "statusFlags": flags })).unwrap();
            c.write_all(format!("RTSP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes()).unwrap();
            c.write_all(&body).unwrap();
        });
        assert_eq!((in_use(addr), in_use(addr)), (Some(true), Some(false)));
        t.join().unwrap();
        assert_eq!(in_use(addr), None);
    }
    #[test]
    fn a_closed_connection_is_a_takeover_but_silence_is_not() {
        let e = |k: io::ErrorKind| -> Box<dyn std::error::Error> { Box::new(io::Error::from(k)) };
        assert!(ended_by_speaker(&*e(io::ErrorKind::UnexpectedEof)));
        assert!(!ended_by_speaker(&*e(io::ErrorKind::WouldBlock)));
        assert!(!ended_by_speaker(&*e(io::ErrorKind::TimedOut)));
        assert!(!ended_by_speaker(&*e(io::ErrorKind::ConnectionAborted)));
        assert!(ended_by_speaker(&*Box::<dyn std::error::Error>::from("speaker refused POST: 455")));
    }
    #[test]
    fn alac_frame_has_expected_size_and_header() {
        let f = alac(&vec![-1; FRAMES * 2]);
        // 23 header bits + samples + 3 end bits, rounded up
        assert_eq!(f.len(), (23 + FRAMES * 32 + 3 + 7) / 8);
        assert_eq!(f[..3], [0x20, 0, 0x03]);
    }
}
