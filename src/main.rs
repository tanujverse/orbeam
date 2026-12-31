//! Command line version, for testing the sender without the window.
use airplay_sender::*;
use std::sync::{atomic::Ordering::Relaxed, Arc};

fn main() -> Res<()> {
    let args: Vec<String> = std::env::args().collect();
    let opt = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let flag = |k: &str| args.iter().any(|a| a == k);
    let options = Options {
        ip: opt("--ip").map(|s| s.parse()).transpose()?,
        name: opt("--name"),
        latency_ms: opt("--latency-ms").map_or(Ok(100), |s| s.parse())?,
        source: match opt("--wav") {
            _ if flag("--live") => Source::Live,
            Some(p) => Source::Pcm(read_wav(&p)?),
            None => Source::Pcm(chime(opt("--seconds").map_or(Ok(10), |s| s.parse())?, opt("--beeps").map_or(Ok(1), |s| s.parse())?)),
        },
        drop_every: opt("--drop-every").map(|n| n.parse::<std::num::NonZeroUsize>()).transpose()?.map(|n| n.get()),
        own_clock: flag("--own-clock"),
        peers: flag("--peers"),
    };
    let ctl = Arc::new_cyclic(|me: &std::sync::Weak<Control>| {
        let me = me.clone();
        Control::new(move || if let Some(c) = me.upgrade() { println!("{:?}, volume {:?}", c.status(), c.volume.lock().unwrap()); })
    });
    *ctl.volume.lock().unwrap() = opt("--volume-db").map(|s| s.parse()).transpose()?;
    ctl.mute_pc.store(flag("--mute"), Relaxed);
    if cfg!(windows) {
        let ctl = ctl.clone();
        std::thread::spawn(move || while std::io::stdin().read_line(&mut String::new()).is_ok_and(|n| n > 0) {
            if ctl.status() == Status::Yielded { &ctl.resume } else { &ctl.stop }.store(true, Relaxed);
        });
    }
    run(&options, &ctl)
}
