//! Silences this computer's own speakers while another speaker plays, and always gives them back.
//!
//! Every output we mute is first written to a small file and only struck off once its sound is back.
//! So an output that was unplugged, or a program that was killed, is put right the next time.
use crate::log;

const FILE: &str = "orbeam-muted.txt";

fn owed() -> Vec<String> {
    std::fs::read_to_string(FILE).unwrap_or_default().lines().filter(|l| !l.is_empty()).map(Into::into).collect()
}

fn owe(ids: &[String]) -> std::io::Result<()> {
    if ids.is_empty() { return std::fs::remove_file(FILE).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }); }
    std::fs::write(FILE, ids.join("\n"))
}

/// Reads and changes the mute switch of an output, by its id.
pub trait Switch {
    fn muted(&self, id: &str) -> Result<bool, String>;
    fn set(&self, id: &str, muted: bool) -> Result<(), String>;
}

/// Gives back the sound of every output we muted. Those that are missing now stay on the list.
pub fn restore(s: &impl Switch) {
    let ids = owed();
    if ids.is_empty() { return; }
    let left: Vec<String> = ids.into_iter().filter(|id| match s.set(id, false) {
        Ok(()) => { log("this computer's speakers are back on"); false }
        Err(e) => { log(&format!("could not turn an output back on yet: {e}")); true }
    }).collect();
    if let Err(e) = owe(&left) { log(&format!("could not update {FILE}: {e}")); }
}

/// Keeps the output in use silent while it exists.
pub struct Muter<S: Switch> { switch: S, last: Option<(String, bool)> }

impl<S: Switch> Muter<S> {
    pub fn new(switch: S) -> Self { restore(&switch); Muter { switch, last: None } }

    /// Call often. Acts only when the output or the wish changes, so the person can still unmute by hand.
    pub fn follow(&mut self, id: &str, silent: bool) {
        if self.last.as_ref().is_some_and(|(i, s)| i == id && *s == silent) { return; }
        self.last = Some((id.into(), silent));
        restore(&self.switch);
        if !silent { return; }
        let res = match self.switch.muted(id) {
            Ok(true) => return log("this computer was already muted, leaving that alone"),
            Ok(false) => {
                let mut ids = owed();
                ids.push(id.into());
                // Written first: if we die right after muting, the next start can still undo it.
                owe(&ids).map_err(|e| e.to_string()).and_then(|()| self.switch.set(id, true))
            }
            Err(e) => Err(e),
        };
        log(&match res { Ok(()) => "this computer's speakers are silent".into(), Err(e) => format!("could not silence this computer: {e}") });
    }
}

impl<S: Switch> Drop for Muter<S> { fn drop(&mut self) { restore(&self.switch); } }

#[cfg(windows)]
pub struct Outputs;

#[cfg(windows)]
impl Outputs {
    fn open(&self, id: &str) -> windows::core::Result<windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume> {
        use windows::{core::HSTRING, Win32::Media::Audio::*, Win32::System::Com::*};
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED); // harmless if this thread already did
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            all.GetDevice(&HSTRING::from(id))?.Activate(CLSCTX_ALL, None)
        }
    }
}

#[cfg(windows)]
impl Switch for Outputs {
    fn muted(&self, id: &str) -> Result<bool, String> {
        self.open(id).and_then(|v| unsafe { v.GetMute() }).map(|b| b.as_bool()).map_err(|e| e.to_string())
    }
    fn set(&self, id: &str, muted: bool) -> Result<(), String> {
        self.open(id).and_then(|v| unsafe { v.SetMute(muted, std::ptr::null()) }).map_err(|e| e.to_string())
    }
}

/// Starts a helper that outlives this program just long enough to give the sound back, even if we are killed.
/// It waits for its input to close, which happens however we end. Keep the returned child alive.
#[cfg(windows)]
pub fn guard() -> std::io::Result<std::process::Child> {
    restore(&Outputs);
    std::process::Command::new(std::env::current_exe()?).arg("--give-back").stdin(std::process::Stdio::piped()).spawn()
}

/// The helper's whole job. Returns true if this process is the helper.
#[cfg(windows)]
pub fn is_guard() -> bool {
    if std::env::args().nth(1).as_deref() != Some("--give-back") { return false; }
    let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
    restore(&Outputs);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::HashMap, rc::Rc};

    #[derive(Clone, Default)]
    struct Fake(Rc<RefCell<HashMap<String, bool>>>);
    impl Switch for Fake {
        fn muted(&self, id: &str) -> Result<bool, String> { self.0.borrow().get(id).copied().ok_or("gone".into()) }
        fn set(&self, id: &str, m: bool) -> Result<(), String> { self.0.borrow_mut().get_mut(id).map(|v| *v = m).ok_or("gone".into()) }
    }

    // One test, because they would share the file.
    #[test]
    fn always_gives_the_sound_back() {
        let dir = std::env::temp_dir().join(format!("orbeam-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_current_dir(&dir).unwrap();
        let f = Fake::default();
        for id in ["speakers", "headphones"] { f.0.borrow_mut().insert(id.into(), false); }
        let is = |id: &str| f.0.borrow().get(id).copied();

        let mut m = Muter::new(f.clone());
        m.follow("speakers", true);
        assert_eq!(is("speakers"), Some(true));
        f.0.borrow_mut().insert("speakers".into(), false); // unmuted by hand: respected
        m.follow("speakers", true);
        assert_eq!(is("speakers"), Some(false));
        m.follow("headphones", true); // switched output
        assert_eq!((is("speakers"), is("headphones")), (Some(false), Some(true)));
        m.follow("headphones", false); // "also play on this PC"
        assert_eq!(is("headphones"), Some(false));
        m.follow("headphones", true);
        f.0.borrow_mut().remove("headphones"); // unplugged while muted
        drop(m);
        f.0.borrow_mut().insert("headphones".into(), true); // back again, still muted
        restore(&f);
        assert_eq!(is("headphones"), Some(false));

        f.0.borrow_mut().insert("speakers".into(), true); // muted by the person before we came
        let mut m = Muter::new(f.clone());
        m.follow("speakers", true);
        drop(m);
        assert_eq!(is("speakers"), Some(true));

        f.0.borrow_mut().insert("speakers".into(), false);
        let mut m = Muter::new(f.clone());
        m.follow("speakers", true);
        std::mem::forget(m); // killed
        drop(Muter::new(f.clone()));
        assert_eq!(is("speakers"), Some(false));
        assert!(!std::path::Path::new(FILE).exists());
    }
}
