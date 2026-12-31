//! Live sound: a queue between the sound capture and the sender.
//! The two run on different clocks, so the queue slightly stretches or squeezes the sound to stay level.
use crate::{FRAMES, RATE};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Mutex;

/// Frames kept in hand. Windows hands over sound about every 10 ms, Android 23 ms at a time.
const TARGET: usize = RATE as usize * if cfg!(target_os = "android") { 70 } else { 25 } / 1000;
const SLACK: f64 = RATE as f64 * 0.003;
const LIMIT: usize = TARGET + RATE as usize / 10;

pub struct Queue {
    q: VecDeque<[i16; 2]>,
    level: f64,
    filling: bool,
    /// Times the sound ran out. Also counts every time the PC goes quiet.
    pub ran_out: u32,
    /// Times it ran out and was back within half a second: a listener hears these as skips.
    pub gaps: u32,
    empty: usize,
    /// Frames thrown away because they piled up.
    pub dropped: usize,
    pub stretched: u32,
    pub peak: u16,
}

impl Queue {
    pub fn new() -> Self {
        Queue { q: VecDeque::new(), level: TARGET as f64, filling: true, ran_out: 0, gaps: 0, empty: usize::MAX, dropped: 0, stretched: 0, peak: 0 }
    }

    pub fn push(&mut self, frames: impl Iterator<Item = [i16; 2]>) {
        self.q.extend(frames);
        if self.q.len() > LIMIT {
            let extra = self.q.len() - TARGET;
            self.q.drain(..extra);
            self.dropped += extra;
            self.level = TARGET as f64;
        }
    }

    /// The next packet of sound: always full, with silence when there is nothing to play.
    pub fn take(&mut self) -> Vec<i16> {
        if self.filling && self.q.len() < TARGET {
            self.empty = self.empty.saturating_add(1);
            return vec![0; FRAMES * 2];
        }
        if self.filling {
            (self.filling, self.level) = (false, self.q.len() as f64);
            if self.empty < RATE as usize / 2 / FRAMES { self.gaps += 1; }
        }
        self.level += (self.q.len() as f64 - self.level) / 256.0; // about two seconds
        let need = match self.level - TARGET as f64 {
            d if d > SLACK => FRAMES + 1,
            d if d < -SLACK => FRAMES - 1,
            _ => FRAMES,
        };
        if self.q.len() < need {
            self.ran_out += 1;
            (self.filling, self.empty) = (true, 0);
            let mut out: Vec<i16> = self.q.drain(..).flatten().collect();
            out.resize(FRAMES * 2, 0);
            return out;
        }
        let input: Vec<[i16; 2]> = self.q.drain(..need).collect();
        if need != FRAMES { self.stretched += 1; }
        let out: Vec<i16> = (0..FRAMES).flat_map(|i| {
            let x = i as f64 * (need - 1) as f64 / (FRAMES - 1) as f64;
            let (a, f) = (input[x as usize], x.fract());
            let b = input[(x as usize + 1).min(need - 1)];
            [0, 1].map(|c| (a[c] as f64 + (b[c] as f64 - a[c] as f64) * f).round() as i16)
        }).collect();
        self.peak = out.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0).max(self.peak);
        out
    }

    pub fn report(&self) -> String {
        format!("live sound: {} gaps, ran out {}, dropped {} frames, adjusted {} packets, peak {}", self.gaps, self.ran_out, self.dropped, self.stretched, self.peak)
    }
}

fn frames(b: &[u8]) -> impl Iterator<Item = [i16; 2]> + '_ {
    b.chunks_exact(4).map(|f| [i16::from_le_bytes([f[0], f[1]]), i16::from_le_bytes([f[2], f[3]])])
}

/// Runs `session` again whenever it ends, until `stop`. Windows ends a capture when its output changes.
/// `session` sets its flag once sound is open; failing before that ever happened is a real error.
#[cfg(any(windows, test))]
fn keep_open(stop: &AtomicBool, wait: std::time::Duration, mut session: impl FnMut(&mut bool) -> Result<(), String>) -> Result<(), String> {
    let mut opened = false;
    while !stop.load(Relaxed) {
        match session(&mut opened) {
            Err(e) if !opened => return Err(e),
            Err(e) => crate::log(&format!("sound output changed, opening it again: {e}")),
            Ok(()) => {}
        }
        if !stop.load(Relaxed) { std::thread::sleep(wait); }
    }
    Ok(())
}

/// Captures everything playing on the default output until `stop`, following changes of output.
#[cfg(windows)]
pub fn capture(queue: &Mutex<Queue>, stop: &AtomicBool, mute_pc: &AtomicBool) -> Result<(), String> {
    use std::time::Duration;
    use wasapi::*;
    #[allow(deprecated)]
    let _ = initialize_mta();
    // Set once sound is open, and whenever another output is chosen.
    let (open, moved) = (AtomicBool::new(false), AtomicBool::new(false));
    let default_id = || DeviceEnumerator::new()?.get_default_device(Direction::Render)?.get_id();
    let session = |opened: &mut bool| -> Result<(), Box<dyn std::error::Error>> {
        moved.store(false, Relaxed);
        let outputs = DeviceEnumerator::new()?;
        let device = outputs.get_default_device(Direction::Render)?;
        crate::log(&format!("capturing {}", device.get_friendlyname().unwrap_or_default()));
        // Wine cannot record what is playing, so tests there use a virtual microphone.
        #[cfg(debug_assertions)]
        let device = if std::env::var("APP_MICROPHONE").is_ok() { outputs.get_default_device(Direction::Capture)? } else { device };
        let mut client = device.get_iaudioclient()?;
        let format = WaveFormat::new(16, 16, SampleType::Int, RATE as usize, 2, None);
        let mode = StreamMode::PollingShared { autoconvert: true, buffer_duration_hns: 2_000_000 };
        client.initialize_client(&format, Direction::Capture, mode, None)?;
        let reader = client.get_audiocaptureclient()?;
        client.start_stream()?;
        *opened = true;
        open.store(true, Relaxed);
        let mut bytes = VecDeque::new();
        while !stop.load(Relaxed) {
            loop {
                reader.read_from_device_to_deque(&mut bytes)?;
                if bytes.is_empty() { break; }
                queue.lock().unwrap().push(frames(bytes.make_contiguous()));
                bytes.clear();
            }
            if moved.load(Relaxed) { return Err("another output was chosen".into()); }
            std::thread::sleep(Duration::from_millis(4));
        }
        client.stop_stream()?;
        Ok(())
    };
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        // Separate from the capture, because asking Windows about outputs can take long enough to cause a gap.
        s.spawn(|| {
            #[allow(deprecated)]
            let _ = initialize_mta();
            let mut muter = crate::mute::Muter::new(crate::mute::Outputs); // gives the sound back when this thread ends
            let mut current = None;
            while !done.load(Relaxed) {
                if let (true, Ok(id)) = (open.load(Relaxed), default_id()) {
                    if current.as_ref().is_some_and(|c| *c != id) { moved.store(true, Relaxed); }
                    muter.follow(&id, mute_pc.load(Relaxed));
                    current = Some(id);
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        let res = keep_open(stop, Duration::from_millis(200), |o| session(o).map_err(|e| e.to_string()));
        done.store(true, Relaxed);
        res
    }).map_err(|e| format!("could not capture this computer's sound: {e}"))
}

/// Sound handed over by the Android app, which can only record it from Java.
#[cfg(target_os = "android")]
static FED: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// Takes 16-bit stereo 44.1 kHz sound. Whatever arrives while nothing plays is thrown away.
#[cfg(target_os = "android")]
pub fn feed(sound: &[u8]) {
    let mut fed = FED.lock().unwrap();
    if fed.len() > RATE as usize { fed.clear(); } // a quarter of a second
    fed.extend(sound);
}

#[cfg(target_os = "android")]
pub fn capture(queue: &Mutex<Queue>, stop: &AtomicBool, _: &AtomicBool) -> Result<(), String> {
    FED.lock().unwrap().clear();
    while !stop.load(Relaxed) {
        let sound = std::mem::take(&mut *FED.lock().unwrap());
        queue.lock().unwrap().push(frames(&sound));
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    Ok(())
}

/// Elsewhere, reads 16-bit stereo 44.1 kHz sound from standard input, which is enough for testing.
#[cfg(not(any(windows, target_os = "android")))]
pub fn capture(queue: &Mutex<Queue>, stop: &AtomicBool, _: &AtomicBool) -> Result<(), String> {
    use std::io::Read;
    let mut b = [0; 1764]; // 10 ms
    while !stop.load(Relaxed) && std::io::stdin().read_exact(&mut b).is_ok() {
        queue.lock().unwrap().push(frames(&b));
    }
    stop.store(true, Relaxed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds 10 ms lumps from a clock that is `ppm` fast for two minutes.
    fn run(ppm: f64) -> (Queue, Vec<i16>) {
        let (mut q, mut out, mut fed) = (Queue::new(), vec![], 0u64);
        for i in 0..(RATE as usize * 120 / FRAMES) {
            let due = (i * FRAMES) as f64 * (1.0 + ppm / 1e6);
            while (fed as f64) <= due {
                q.push((fed..fed + 441).map(|n| { let v = ((n as f64 * 0.05).sin() * 10000.0) as i16; [v, v] }));
                fed += 441;
            }
            out.extend(q.take());
        }
        (q, out)
    }

    #[test]
    fn clock_drift_never_empties_or_overfills_the_queue() {
        for ppm in [-300.0, 0.0, 300.0] {
            let (q, out) = run(ppm);
            assert_eq!((q.ran_out, q.dropped), (0, 0), "{ppm} ppm");
            // No clicks: a 10000-high sine moves at most 500 per frame. Skip the silent start.
            let left: Vec<i32> = out.iter().step_by(2).map(|s| *s as i32).skip(FRAMES * 10).collect();
            assert!(left.windows(2).all(|w| (w[1] - w[0]).abs() < 1000), "{ppm} ppm");
        }
    }

    #[test]
    fn capture_reopens_after_a_change_but_reports_a_failed_start() {
        let (stop, mut calls) = (AtomicBool::new(false), 0);
        let res = keep_open(&stop, Default::default(), |opened| {
            calls += 1;
            match calls {
                1 => { *opened = true; Err("changed".into()) }
                2 => Err("not back yet".into()),
                _ => { stop.store(true, Relaxed); Ok(()) }
            }
        });
        assert_eq!((res, calls), (Ok(()), 3));
        let stop = AtomicBool::new(false);
        assert_eq!(keep_open(&stop, Default::default(), |_| Err("no output".into())), Err("no output".into()));
    }

    #[test]
    fn a_short_break_is_a_gap_but_a_pause_is_not() {
        for (packets, gaps) in [(3, 1), (200, 0)] {
            let mut q = Queue::new();
            for _ in 0..packets { q.take(); } // waiting for the first sound is not a gap
            q.push(std::iter::repeat([7, 7]).take(TARGET));
            q.take();
            while !q.filling { q.take(); }
            for _ in 0..packets { q.take(); }
            q.push(std::iter::repeat([7, 7]).take(TARGET));
            q.take();
            assert_eq!((q.gaps, q.ran_out), (gaps, 1), "{packets} packets");
        }
    }

    #[test]
    fn silence_when_empty_and_catches_up_after_a_pile_up() {
        let mut q = Queue::new();
        assert_eq!(q.take(), vec![0; FRAMES * 2]);
        q.push(std::iter::repeat([7, 7]).take(RATE as usize));
        assert_eq!(q.q.len(), TARGET);
        assert_eq!(q.take()[0], 7);
    }
}
