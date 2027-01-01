//! The window: pick a HomePod, play this computer's sound on it, set the volume.
#![windows_subsystem = "windows"]
use airplay_sender::*;
use eframe::egui::{self, Align2, Color32, FontFamily, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke, Vec2};
use std::collections::BTreeMap;
use std::sync::{atomic::Ordering::Relaxed, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const NAME: &str = "Orbeam";
const LATENCY_MS: u64 = 100;
/// The slider covers the speaker's -30 to 0 dB; fully down is silent.
const FLOOR: f32 = -30.0;
const SILENT: f32 = -144.0;

fn to_percent(db: f32) -> f32 { ((db - FLOOR) / -FLOOR * 100.0).clamp(0.0, 100.0) }
fn to_db(percent: f32) -> f32 { if percent < 0.5 { SILENT } else { FLOOR - FLOOR * percent / 100.0 } }

// One dark look for every PC: the light around the button needs a dark room.
const GROUND: Color32 = Color32::from_rgb(15, 14, 19);
const CARD: Color32 = Color32::from_rgb(28, 26, 34);
const LINE: Color32 = Color32::from_rgb(70, 66, 80);
const INK: Color32 = Color32::from_rgb(248, 245, 242);
const SOFT: Color32 = Color32::from_rgb(176, 171, 184);
const AMBER: Color32 = Color32::from_rgb(255, 178, 66);
const CORAL: Color32 = Color32::from_rgb(255, 98, 72);
const PINK: Color32 = Color32::from_rgb(255, 62, 128);

#[derive(Default)]
struct Found { names: Vec<String>, tall: Vec<String>, colours: BTreeMap<String, Colour>, searched: bool }

/// The colours HomePods are sold in. A tall one comes only in the first two.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Colour { #[default] White, Black, Blue, Yellow, Orange, Green, Pink, Red }

impl Colour {
    const ALL: [Colour; 8] = [Colour::White, Colour::Black, Colour::Blue, Colour::Yellow, Colour::Orange, Colour::Green, Colour::Pink, Colour::Red];
    /// The numbers HomePods give for their colour, from github.com/Eirperuier/AppleDeviceImages (Colors). 1 was also seen on a real black mini.
    // shortcut: 4, 6 and 18 are what Apple's phones and tablets use, unconfirmed for the 2026 HomePod mini until a log shows them.
    fn from_code(code: u32) -> Option<Colour> {
        Some(match code { 1 => Colour::Black, 2 => Colour::White, 7 => Colour::Yellow, 8 => Colour::Orange, 9 => Colour::Blue, 4 => Colour::Pink, 6 => Colour::Red, 18 => Colour::Green, _ => return None })
    }
    fn next(self, tall: bool) -> Colour { Colour::ALL[(self as usize + 1) % if tall { 2 } else { 8 }] }
    /// Laid over the white picture. White and black have pictures of their own.
    fn dye(self) -> Color32 {
        match self {
            Colour::White => Color32::WHITE,
            Colour::Black => Color32::from_gray(205),
            Colour::Blue => Color32::from_rgb(58, 110, 165),
            Colour::Yellow => Color32::from_rgb(242, 185, 29),
            Colour::Orange => Color32::from_rgb(240, 83, 45),
            Colour::Green => Color32::from_rgb(95, 138, 99),
            Colour::Pink => Color32::from_rgb(235, 169, 181),
            Colour::Red => Color32::from_rgb(195, 24, 44),
        }
    }
}

impl Found {
    /// A speaker stays listed even if a later search misses it, as single searches often do.
    // shortcut: a renamed or removed HomePod stays until the app restarts, drop it after several misses if that bothers anyone.
    fn add(&mut self, name: String, tall: bool) {
        if tall && !self.tall.contains(&name) { self.tall.push(name.clone()); }
        if !self.names.contains(&name) { self.names.push(name); self.names.sort(); }
    }
}

const SETTINGS: &str = "orbeam-settings.txt";

/// The colours we know, one line for each speaker.
fn read_colours(text: &str) -> BTreeMap<String, Colour> {
    text.lines().filter_map(|l| {
        let (colour, name) = l.strip_prefix("colour=")?.split_once(' ')?;
        Some((name.to_string(), *Colour::ALL.iter().find(|c| format!("{c:?}") == colour)?))
    }).collect()
}

fn write_colours(colours: &BTreeMap<String, Colour>) -> String { colours.iter().map(|(n, c)| format!("colour={c:?} {n}\n")).collect() }

/// The HomePod played last, whether this PC plays along, and whether that HomePod is a tall one.
fn read_settings(text: &str) -> (Option<String>, bool, bool) {
    let get = |key: &str| text.lines().find_map(|l| l.strip_prefix(key));
    (get("speaker=").filter(|s| !s.is_empty()).map(Into::into), get("also_here=") == Some("yes"), get("tall=") == Some("yes"))
}

fn write_settings(speaker: Option<&str>, also_here: bool, tall: bool) -> String {
    let word = |b| if b { "yes" } else { "no" };
    format!("speaker={}\nalso_here={}\ntall={}\n", speaker.unwrap_or(""), word(also_here), word(tall))
}

/// Everything the window and the icon by the clock both control.
struct Player {
    ctl: Arc<Control>,
    worker: Mutex<Option<JoinHandle<()>>>,
    found: Mutex<Found>,
    chosen: Mutex<Option<String>>,
}

impl Player {
    /// Plays on `name`, moving there if another speaker is playing.
    fn play(&self, name: String) {
        *self.chosen.lock().unwrap() = Some(name.clone());
        self.save();
        let mut worker = self.worker.lock().unwrap();
        let before = worker.take();
        self.ctl.stop.store(true, Relaxed);
        let ctl = self.ctl.clone();
        #[allow(unused_mut)]
        let mut ip = None;
        #[cfg(debug_assertions)]
        if let Ok(s) = std::env::var("APP_IP") { ip = s.parse().ok(); }
        *worker = Some(thread::spawn(move || {
            if let Some(b) = before { let _ = b.join(); }
            ctl.stop.store(false, Relaxed);
            ctl.resume.store(false, Relaxed);
            let o = Options { ip, name: Some(name), latency_ms: LATENCY_MS, source: Source::Live, drop_every: None, own_clock: false, peers: false };
            let _ = run(&o, &ctl); // the window shows the error from the status
        }));
    }

    fn save(&self) {
        let speaker = self.chosen.lock().unwrap().clone();
        let found = self.found.lock().unwrap();
        let tall = speaker.as_ref().is_some_and(|s| found.tall.contains(s));
        let text = write_settings(speaker.as_deref(), !self.ctl.mute_pc.load(Relaxed), tall) + &write_colours(&found.colours);
        if let Err(e) = std::fs::write(SETTINGS, text) { log(&format!("settings not saved: {e}")); }
    }

    fn stop(&self) { self.ctl.stop.store(true, Relaxed); }
    fn busy(&self) -> bool { self.worker.lock().unwrap().as_ref().is_some_and(|w| !w.is_finished()) }

    /// Lets the HomePod go properly, but never keeps the program hanging around.
    fn finish(&self) {
        self.stop();
        let end = Instant::now() + Duration::from_secs(2);
        while self.busy() && Instant::now() < end { thread::sleep(Duration::from_millis(20)); }
    }
}

struct App {
    player: Arc<Player>,
    light: Light,
    pods: [[Pod; 2]; 2],
    #[cfg(windows)]
    dressed: bool,
    #[cfg(windows)]
    with_windows: bool,
    /// Pictures to draw before a hidden start hides the window. The library shows it after the first one.
    #[cfg(windows)]
    tuck_in: u8,
}

/// Pictures of one HomePod model, made by art/speakers.py, and where its glass top is in them (0 to 1).
struct Pod { base: egui::TextureHandle, lit: egui::TextureHandle, glass: Rect }

impl Pod {
    fn new(ctx: &egui::Context, base: &[u8], lit: &[u8], centre: [f32; 2], half: [f32; 2]) -> Pod {
        let load = |png: &[u8]| {
            let mut r = png::Decoder::new(std::io::Cursor::new(png)).read_info().expect("our own picture");
            let mut b = vec![0; r.output_buffer_size().expect("a small picture")];
            let i = r.next_frame(&mut b).expect("our own picture");
            // Smaller copies for the graphics card, or the fine weave would shimmer.
            let how = egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR };
            ctx.load_texture("homepod", egui::ColorImage::from_rgba_unmultiplied([i.width as usize, i.height as usize], &b), how)
        };
        Pod { base: load(base), lit: load(lit), glass: Rect::from_center_size(centre.into(), Vec2::from(half) * 2.0) }
    }
    /// The mini and the tall one, each in white and black.
    fn all(ctx: &egui::Context) -> [[Pod; 2]; 2] {
        let mini = |base: &[u8], lit: &[u8]| Pod::new(ctx, base, lit, [0.5, 0.1237], [0.2432, 0.0640]);
        let tall = |base: &[u8], lit: &[u8]| Pod::new(ctx, base, lit, [0.5, 0.1014], [0.1679, 0.0419]);
        [[mini(include_bytes!("../../art/mini-base.png"), include_bytes!("../../art/mini-lit.png")),
          mini(include_bytes!("../../art/mini-black-base.png"), include_bytes!("../../art/mini-black-lit.png"))],
         [tall(include_bytes!("../../art/tall-base.png"), include_bytes!("../../art/tall-lit.png")),
          tall(include_bytes!("../../art/tall-black-base.png"), include_bytes!("../../art/tall-black-lit.png"))]]
    }
}

/// What the ring of light is doing. Bass and treble follow the music, `turn` keeps it flowing.
#[derive(Default)]
struct Light { heard: [f32; 2], turn: f32, still: bool }

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let ctx = cc.egui_ctx.clone();
        fonts(&ctx);
        ctx.set_theme(egui::Theme::Dark);
        ctx.style_mut_of(egui::Theme::Dark, |s| {
            let v = &mut s.visuals;
            v.panel_fill = GROUND;
            v.window_fill = CARD;
            v.window_stroke = Stroke::new(1.0, LINE);
            v.override_text_color = Some(INK);
            v.selection.bg_fill = CORAL.gamma_multiply(0.45);
            v.selection.stroke = Stroke::new(2.0, INK);
            v.widgets.inactive.weak_bg_fill = GROUND;
            v.widgets.hovered.weak_bg_fill = CARD;
            v.widgets.open.weak_bg_fill = CARD;
            s.spacing.interact_size.y = 32.0;
        });
        let ctl = Arc::new(Control::new({ let ctx = ctx.clone(); move || ctx.request_repaint() }));
        let saved = std::fs::read_to_string(SETTINGS).unwrap_or_default();
        let (speaker, also_here, tall) = read_settings(&saved);
        ctl.mute_pc.store(!also_here, Relaxed);
        let player = Arc::new(Player { ctl, worker: Default::default(), found: Mutex::new(Found { tall: speaker.clone().filter(|_| tall).into_iter().collect(), colours: read_colours(&saved), ..Default::default() }), chosen: Mutex::new(speaker) });
        #[cfg(windows)]
        tray::add(player.clone());
        let p = player.clone();
        #[cfg(debug_assertions)]
        if let Ok(names) = std::env::var("APP_SPEAKERS") {
            for n in names.split(',').filter(|n| !n.is_empty()) { p.found.lock().unwrap().add(n.into(), n.starts_with("Living")); }
            p.found.lock().unwrap().colours.insert("Bedroom".into(), Colour::Black);
            p.found.lock().unwrap().searched = true;
            return App::with(player, &ctx);
        }
        thread::spawn(move || loop {
            // Leave the network alone while playing, and ask less often once we know a speaker.
            if !p.busy() { search(&p, &ctx); }
            let known = !p.found.lock().unwrap().names.is_empty();
            thread::sleep(Duration::from_secs(if known { 20 } else { 3 }));
        });
        App::with(player, &cc.egui_ctx)
    }

    fn with(player: Arc<Player>, ctx: &egui::Context) -> App {
        #[cfg(windows)]
        let still = !tray::motion_wanted();
        #[cfg(not(windows))]
        let still = false;
        App { player, light: Light { still, ..Default::default() }, pods: Pod::all(ctx), #[cfg(windows)] dressed: false, #[cfg(windows)] with_windows: startup::on(), #[cfg(windows)] tuck_in: if started_hidden() { 2 } else { 0 } }
    }
}

fn search(player: &Player, ctx: &egui::Context) {
    let (found, mut seen) = (&player.found, 0);
    let res = thread::scope(|s| browse_models(Duration::from_secs(5), |name, addr, tall| {
        seen += 1;
        let mut f = found.lock().unwrap();
        // Ask each speaker its colour once. A colour the user picked stays.
        if !f.colours.contains_key(&name) && !f.names.contains(&name) {
            let name = name.clone();
            s.spawn(move || if let Some(c) = colour_code(addr).and_then(Colour::from_code) {
                found.lock().unwrap().colours.entry(name).or_insert(c);
                player.save();
                ctx.request_repaint();
            });
        }
        f.add(name, tall);
        ctx.request_repaint();
        true
    }));
    if let Err(e) = res { log(&format!("search failed: {e}")); }
    let mut f = found.lock().unwrap();
    f.searched = true;
    log(&format!("search: {seen} answers, {} speakers known", f.names.len()));
    drop(f);
    ctx.request_repaint();
}

/// Uses the Windows font where there is one.
fn fonts(ctx: &egui::Context) {
    let mut f = egui::FontDefinitions::default();
    let strong = FontFamily::Name("strong".into());
    f.families.insert(strong.clone(), f.families[&FontFamily::Proportional].clone());
    for (file, family) in [("segoeui.ttf", FontFamily::Proportional), ("seguisb.ttf", strong)] {
        if let Ok(b) = std::fs::read(format!("C:\\Windows\\Fonts\\{file}")) {
            f.font_data.insert(file.into(), Arc::new(egui::FontData::from_owned(b)));
            f.families.get_mut(&family).unwrap().insert(0, file.into());
        }
    }
    ctx.set_fonts(f);
}

fn strong(size: f32) -> FontId { FontId::new(size, FontFamily::Name("strong".into())) }

#[derive(Clone, Copy, PartialEq)]
enum Glyph { Play, Stop }

/// How the light behaves: resting, sweeping while it works, or moving to the music.
#[derive(Clone, Copy, PartialEq)]
enum Mood { Rest, Busy, Music, Dim }

fn blend(a: Color32, b: Color32, k: f32) -> Color32 { a.lerp_to_gamma(b, k.clamp(0.0, 1.0)) }

/// Amber to coral to pink and back, once around.
fn around(turn: f32) -> Color32 {
    let k = turn.rem_euclid(1.0) * 3.0;
    let c = [AMBER, CORAL, PINK, AMBER];
    blend(c[k as usize], c[k as usize + 1], k.fract())
}

/// A comet: fades in over most of the way round, and out again quickly.
fn sweep(k: f32) -> f32 { if k < 0.88 { (k / 0.88).powi(2) } else { ((1.0 - k) / 0.12).powi(2) * (3.0 - 2.0 * (1.0 - k) / 0.12) } }

/// Light that adds to what is behind it instead of covering it.
fn added(ink: Color32, power: f32) -> Color32 {
    let m = ink.gamma_multiply(power.clamp(0.0, 1.0));
    Color32::from_rgba_premultiplied(m.r(), m.g(), m.b(), 0)
}

/// The HomePod with the light behind it, on it and in its glass top.
/// True when the HomePod was clicked, to show it in its next colour.
fn stage(ui: &mut egui::Ui, light: &Light, mood: Mood, pod: Option<(&Pod, Colour)>) -> bool {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 286.0), Sense::hover());
    let (c, p) = (r.center() + Vec2::new(0.0, 4.0), ui.painter());
    const STEPS: u32 = 180;
    let [low, high] = light.heard;
    // Three sheets of light, each with its own waves. They brighten where they cross.
    for (n, (waves, speed, from)) in [(3.0, 1.0, 0.0), (4.0, -0.7, 0.33), (5.0, 0.5, 0.66)].into_iter().enumerate() {
        let mut mesh = egui::Mesh::default();
        for i in 0..=STEPS {
            let k = i as f32 / STEPS as f32;
            let a = k * std::f32::consts::TAU;
            let wave = (a * waves + light.turn * speed * 2.0 + n as f32 * 2.1).sin() * 0.6 + (a * (waves - 1.0) - light.turn * speed * 1.3).sin() * 0.4;
            let (reach, power) = match mood {
                Mood::Rest => (100.0 + wave * 2.0, 0.16),
                Mood::Dim => (100.0 + wave * 2.0, 0.06),
                Mood::Busy => (100.0 + wave * 2.0, 0.05 + 0.42 * sweep((k - light.turn * 0.35).rem_euclid(1.0))),
                Mood::Music => (99.0 + 9.0 * low + wave * (2.0 + 10.0 * low + 8.0 * high), 0.34 + 0.5 * low.max(high)),
            };
            let ink = around(k + from * 0.5 + light.turn * 0.04);
            let (dir, base) = (Vec2::angled(a), i * 4);
            for (d, v) in [(56.0, 0.0), (reach - 8.0, 0.8), (reach, 1.0), (reach + 34.0, 0.0)] { mesh.colored_vertex(c + dir * d, added(ink, v * power)); }
            if i > 0 {
                for j in 0..3 {
                    let q = base - 4 + j;
                    mesh.add_triangle(q, q + 1, q + 4);
                    mesh.add_triangle(q + 1, q + 4, q + 5);
                }
            }
        }
        p.add(mesh);
    }
    let Some((pod, dye)) = pod else { return false };
    // The room darkens a little while music plays, so the coloured light shows on the cover.
    let (room, colour, top) = match mood {
        Mood::Music => (0.80 - 0.12 * low, 0.40 + 0.6 * low.max(high * 0.8), 0.55 + 0.45 * low.max(high)),
        Mood::Busy => (0.80, 0.22, 0.45),
        Mood::Rest => (0.92, 0.10, 0.0),
        Mood::Dim => (0.50, 0.0, 0.0),
    };
    let at = Rect::from_center_size(c, Vec2::splat(226.0));
    let whole = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    let grey = |v: f32| (v * 255.0) as u8;
    let hit = ui.interact(at.shrink(12.0), ui.scope_id().with("colour"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("{dye:?}. Click to change the colour"));
    hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("HomePod colour: {dye:?}")));
    if hit.has_focus() { p.rect_stroke(at, 24.0, Stroke::new(2.0, INK), egui::StrokeKind::Inside); }
    p.image(pod.base.id(), at, whole, Color32::from_gray(grey(room)) * dye.dye());
    let glow = Color32::from_gray(grey(colour)) * dye.dye().lerp_to_gamma(Color32::WHITE, 0.35);
    p.image(pod.lit.id(), at, whole, Color32::from_rgba_premultiplied(glow.r(), glow.g(), glow.b(), 0));
    if top == 0.0 { return hit.clicked(); }
    // Colours drifting under the glass, brightest in the middle.
    let (gc, gr) = (at.min + pod.glass.center().to_vec2() * at.size(), pod.glass.size() * at.size() * 0.5);
    let mut mesh = egui::Mesh::default();
    const RINGS: u32 = 10;
    for ring in 0..=RINGS {
        let d = ring as f32 / RINGS as f32;
        for i in 0..=60u32 {
            let k = i as f32 / 60.0;
            let a = k * std::f32::consts::TAU;
            let swirl = 0.72 + 0.28 * (a * 2.0 + d * 4.0 - light.turn * 2.6).sin();
            let grow = 0.62 + 0.38 * if mood == Mood::Music { low.max(high) } else { 0.6 + 0.4 * (light.turn * 2.0).sin() };
            let v = top * swirl * (1.0 - (d / grow).min(1.0).powi(2));
            mesh.colored_vertex(gc + Vec2::angled(a) * d * gr, added(blend(around(k + d * 0.35 - light.turn * 0.12), INK, 0.45 * (1.0 - d)), v));
            if ring > 0 && i > 0 {
                let q = ring * 61 + i;
                mesh.add_triangle(q, q - 1, q - 61);
                mesh.add_triangle(q - 1, q - 61, q - 62);
            }
        }
    }
    p.add(mesh);
    hit.clicked()
}

/// The main button. True when pressed.
fn main_button(ui: &mut egui::Ui, glyph: Glyph, label: &str, on: bool) -> bool {
    let (r, b) = ui.allocate_exact_size(Vec2::splat(68.0), if on { Sense::click() } else { Sense::hover() });
    b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, on, label));
    let (c, p) = (r.center(), ui.painter());
    let size = if b.is_pointer_button_down_on() { 29.0 } else if b.hovered() && on { 33.0 } else { 31.0 };
    p.circle_filled(c, size, if on { INK } else { SOFT });
    if b.has_focus() { p.circle_stroke(c, size + 3.0, Stroke::new(2.0, CORAL)); }
    match glyph {
        // Nudged right, or a triangle looks off centre.
        Glyph::Play => {
            let pts = [(-6.5, -11.0), (-6.5, 11.0), (12.5, 0.0)].map(|(x, y)| c + Vec2::new(x, y));
            p.add(Shape::convex_polygon(pts.to_vec(), GROUND, Stroke::new(3.0, GROUND)));
        }
        Glyph::Stop => { p.rect_filled(Rect::from_center_size(c, Vec2::splat(20.0)), 4.0, GROUND); }
    }
    let b = if on { b.on_hover_cursor(egui::CursorIcon::PointingHand) } else { b };
    b.clicked()
}

/// A switch at the end of a row; the whole row can be clicked.
fn switch(ui: &mut egui::Ui, text: &str, on: &mut bool) -> bool {
    let (r, mut resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
    if resp.clicked() { *on = !*on; resp.mark_changed(); }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, true, *on, text));
    let (p, k) = (ui.painter(), ui.ctx().animate_bool_responsive(resp.id, *on));
    p.text(r.left_center(), Align2::LEFT_CENTER, text, FontId::proportional(15.0), INK);
    let track = Rect::from_min_size(Pos2::new(r.right() - 44.0, r.center().y - 12.0), Vec2::new(44.0, 24.0));
    p.rect_filled(track, 12.0, blend(LINE, CORAL, k));
    p.circle_filled(Pos2::new(track.left() + 12.0 + 20.0 * k, track.center().y), 9.0, INK);
    if resp.has_focus() { p.rect_stroke(track.expand(3.0), 15.0, Stroke::new(2.0, INK), egui::StrokeKind::Outside); }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).changed()
}

fn words(status: &Status, name: &str, quiet: bool) -> (String, String) {
    match status {
        Status::Idle => ("Ready to play".into(), "Everything you hear on this PC will play on the HomePod.".into()),
        Status::Connecting => ("Connecting".into(), "This takes a second or two.".into()),
        Status::Playing => ("Playing this PC's sound".into(), if quiet { "Your PC's own speakers are silent meanwhile." } else { "It plays on this PC too, so you may hear an echo." }.into()),
        Status::Reconnecting => ("Connection lost".into(), format!("Trying to reach {name} again. The sound comes back by itself.")),
        Status::Yielded => ("In use by another device".into(), "This PC's sound comes back when that device lets go.".into()),
        Status::Failed(e) => ("Could not play".into(), sentence(e)),
    }
}

fn sentence(e: &str) -> String {
    let mut c = e.trim().chars();
    let mut s: String = c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default();
    if !s.ends_with('.') { s.push('.'); }
    s
}

fn quiet_button(ui: &mut egui::Ui, text: &str, on: bool) -> bool {
    let b = egui::Button::new(RichText::new(text).font(strong(15.0)).color(INK)).fill(CARD).stroke(Stroke::NONE).corner_radius(22.0).min_size(Vec2::new(150.0, 44.0));
    ui.add_enabled(on, b).clicked()
}

fn volume(ui: &mut egui::Ui, ctl: &Control) {
    let known = *ctl.volume.lock().unwrap();
    let mut percent = to_percent(known.unwrap_or(-15.0)).round();
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::hover());
    ui.painter().text(r.left_center(), Align2::LEFT_CENTER, "Volume", FontId::proportional(15.0), INK);
    ui.painter().text(r.right_center(), Align2::RIGHT_CENTER, format!("{percent:.0}%"), strong(15.0), INK);
    ui.scope(|ui| {
        let s = ui.style_mut();
        (s.spacing.slider_width, s.spacing.slider_rail_height, s.spacing.interact_size.y) = (r.width(), 8.0, 28.0);
        s.visuals.selection.bg_fill = CORAL;
        for w in [&mut s.visuals.widgets.inactive, &mut s.visuals.widgets.hovered, &mut s.visuals.widgets.active] { w.fg_stroke = Stroke::NONE; w.bg_fill = LINE; }
        let slider = ui.add(egui::Slider::new(&mut percent, 0.0..=100.0).show_value(false).trailing_fill(true).step_by(1.0));
        slider.widget_info(|| egui::WidgetInfo::slider(true, percent as f64, "HomePod volume"));
        // The library colours its knob like the rail, so ours goes on top.
        let (l, w) = (slider.rect.left() + 10.0, slider.rect.width() - 20.0);
        let knob = Pos2::new(l + w * percent / 100.0, slider.rect.center().y);
        ui.painter().circle_filled(knob, if slider.dragged() { 12.0 } else { 10.0 }, INK);
        if slider.has_focus() { ui.painter().circle_stroke(knob, 14.0, Stroke::new(2.0, INK)); }
        if slider.changed() { *ctl.volume.lock().unwrap() = Some(to_db(percent)); }
    });
}

impl Light {
    /// Moves on by one picture, and asks for the next only while something moves.
    fn follow(&mut self, ui: &egui::Ui, mood: Mood, heard: &[std::sync::atomic::AtomicU32; 2]) {
        let dt = ui.input(|i| i.stable_dt).min(0.05);
        for (now, to) in self.heard.iter_mut().zip(heard) {
            #[allow(unused_mut)]
            let mut to = if mood == Mood::Music { (f32::from_bits(to.load(Relaxed)) * 2.5).sqrt().min(1.0) } else { 0.0 };
            #[cfg(debug_assertions)]
            if mood == Mood::Music && std::env::var("APP_STATUS").is_ok() { to = 0.6; }
            // Up at once, down gently, as the ear expects.
            *now += (to - *now) * (dt * if to > *now { 25.0 } else { 6.0 }).min(1.0);
        }
        if self.still { self.heard = [0.0; 2]; return; }
        if !matches!(mood, Mood::Music | Mood::Busy) { return; }
        self.turn += dt * if mood == Mood::Busy { 1.6 } else { 0.35 + 1.4 * self.heard[0] };
        ui.ctx().request_repaint_after(Duration::from_millis(16));
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let player = self.player.clone();
        let ctl = &player.ctl;
        #[cfg(windows)]
        if ui.input(|i| i.viewport().close_requested()) && tray::hide_window() { ui.ctx().send_viewport_cmd(egui::ViewportCommand::CancelClose); }
        #[cfg(windows)]
        if !self.dressed { self.dressed = tray::dress(); }
        #[cfg(windows)]
        if self.tuck_in > 0 {
            self.tuck_in -= 1;
            if self.tuck_in == 0 { tray::tuck_away(); } else { ui.ctx().request_repaint(); }
        }
        let status = ctl.status();
        #[cfg(debug_assertions)]
        let status = match std::env::var("APP_STATUS").as_deref() {
            Ok("playing") => Status::Playing,
            Ok("lost") => Status::Reconnecting,
            Ok("yielded") => Status::Yielded,
            Ok("connecting") => Status::Connecting,
            Ok("failed") => Status::Failed("clock port 319 is already in use by another program".into()),
            _ => status,
        };
        let active = !matches!(status, Status::Idle | Status::Failed(_));
        let busy = player.busy();
        let stopping = busy && ctl.stop.load(Relaxed);
        // The sender's last words can come just before its thread ends.
        if busy && !active { ui.ctx().request_repaint_after(Duration::from_millis(100)); }
        let (names, searched) = { let f = player.found.lock().unwrap(); (f.names.clone(), f.searched) };
        let mut chosen = player.chosen.lock().unwrap().clone();
        // The remembered speaker stands until a whole search has missed it.
        if chosen.is_none() || !active && searched && !names.is_empty() && !chosen.as_ref().is_some_and(|c| names.contains(c)) { chosen = names.first().cloned(); }

        let mood = match status {
            Status::Playing => Mood::Music,
            Status::Connecting | Status::Reconnecting => Mood::Busy,
            Status::Yielded | Status::Failed(_) => Mood::Dim,
            Status::Idle if chosen.is_none() && !searched => Mood::Busy,
            Status::Idle if chosen.is_none() => Mood::Dim,
            Status::Idle => Mood::Rest,
        };
        self.light.follow(ui, mood, &ctl.heard);

        egui::CentralPanel::default().frame(egui::Frame::new().fill(GROUND).inner_margin(egui::Margin { left: 24, right: 24, top: 0, bottom: 24 })).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let (glyph, label) = match status {
                Status::Idle => (Glyph::Play, "Play"),
                Status::Failed(_) => (Glyph::Play, "Try again"),
                Status::Yielded => (Glyph::Play, "Play here now"),
                _ => (Glyph::Stop, "Stop"),
            };
            let free = if matches!(status, Status::Idle | Status::Failed(_)) { !busy } else { !stopping };
            let look = chosen.as_ref().map(|c| {
                let f = player.found.lock().unwrap();
                (f.tall.contains(c), f.colours.get(c).copied().unwrap_or_default())
            });
            let pod = look.map(|(tall, colour)| (&self.pods[tall as usize][(colour == Colour::Black) as usize], colour));
            let clicked = stage(ui, &self.light, mood, pod);
            if let (true, Some(c), Some((tall, colour))) = (clicked, &chosen, look) {
                player.found.lock().unwrap().colours.insert(c.clone(), colour.next(tall));
                player.save();
            }
            let Some(name) = chosen.clone() else {
                let (title, text) = if searched {
                    ("No HomePod found", "Check that this PC and the HomePod are on the same network. If Windows asks about the firewall, allow private networks. Still looking.")
                } else {
                    ("Looking for your HomePod", "This takes a few seconds.")
                };
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(title).font(strong(26.0)));
                    ui.add_space(10.0);
                    ui.label(RichText::new(text).size(15.0).color(SOFT));
                });
                return;
            };
            ui.vertical_centered(|ui| {
                if names.len() > 1 && !active {
                    egui::ComboBox::from_id_salt("speaker").selected_text(RichText::new(&name).font(strong(24.0))).width(230.0).show_ui(ui, |ui| {
                        for n in &names { ui.selectable_value(&mut chosen, Some(n.clone()), RichText::new(n).size(16.0)); }
                    });
                } else {
                    ui.label(RichText::new(&name).font(strong(32.0)));
                }
                ui.add_space(6.0);
                let (title, text) = words(&status, &name, ctl.mute_pc.load(Relaxed));
                ui.label(RichText::new(if stopping { "Stopping" } else { &title }).font(strong(16.0)).color(if status == Status::Playing { AMBER } else { INK }));
                ui.add_space(4.0);
                ui.label(RichText::new(text).size(14.0).color(SOFT));
            });

            // Always in the same place, however long the text above it is.
            let spot = Rect::from_center_size(Pos2::new(ui.max_rect().center().x, ui.max_rect().top() + 430.0), Vec2::splat(68.0));
            if ui.scope_builder(egui::UiBuilder::new().max_rect(spot), |ui| main_button(ui, glyph, label, free)).inner {
                match &status {
                    Status::Idle | Status::Failed(_) => player.play(chosen.clone().unwrap_or(name)),
                    Status::Yielded => ctl.resume.store(true, Relaxed),
                    _ => player.stop(),
                }
            }

            ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                if status == Status::Yielded {
                    if quiet_button(ui, "Stop waiting", !stopping) { player.stop(); }
                    return;
                }
                if status == Status::Reconnecting { return; }
                let resting = cfg!(windows) && !active;
                let tall = if status == Status::Playing { 124.0 } else if resting { 98.0 } else { 56.0 };
                let (card, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), tall), Sense::hover());
                ui.painter().rect_filled(card, 18.0, CARD);
                ui.scope_builder(egui::UiBuilder::new().max_rect(card.shrink2(Vec2::new(18.0, 12.0))).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
                    if status == Status::Playing {
                        volume(ui, ctl);
                        ui.add_space(14.0);
                    }
                    let mut both = !ctl.mute_pc.load(Relaxed);
                    if switch(ui, "Also play on this PC", &mut both) { ctl.mute_pc.store(!both, Relaxed); player.save(); }
                    #[cfg(windows)]
                    if resting {
                        ui.add_space(10.0);
                        if switch(ui, "Start with Windows", &mut self.with_windows) {
                            if let Err(e) = startup::set(self.with_windows) { log(&format!("start with Windows not changed: {e}")); }
                            self.with_windows = startup::on();
                        }
                    }
                });
            });
        });
        if !player.busy() { *player.chosen.lock().unwrap() = chosen; }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.player.finish();
    }
}

/// The icon by the clock. Its events arrive on the window's thread, even while the window is hidden and not drawing.
#[cfg(windows)]
mod tray {
    use super::*;
    use std::cell::OnceCell;
    use tray_icon::{menu::*, Icon, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
    use windows::{core::HSTRING, Win32::UI::WindowsAndMessaging::*};

    thread_local!(static ICON: OnceCell<TrayIcon> = const { OnceCell::new() });

    /// Our own window. The class keeps a folder window with the same name out of it.
    fn window() -> Option<windows::Win32::Foundation::HWND> { unsafe { FindWindowW(windows::core::w!("Window Class"), &HSTRING::from(NAME)).ok() } }

    /// Hides the window that was opened out of sight, and puts it in the middle of the screen for when it is wanted.
    pub fn tuck_away() {
        hide_window();
        let Some(w) = window() else { return };
        unsafe {
            let mut r = Default::default();
            if GetWindowRect(w, &mut r).is_err() { return; }
            let (x, y) = ((GetSystemMetrics(SM_CXSCREEN) - r.right + r.left) / 2, (GetSystemMetrics(SM_CYSCREEN) - r.bottom + r.top) / 2);
            let _ = SetWindowPos(w, None, x, y.max(0), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    /// Gives the title bar the window's own colour. Older Windows versions refuse, and keep a plain dark bar.
    pub fn dress() -> bool {
        use windows::Win32::Graphics::Dwm::*;
        let Some(w) = window() else { return false };
        let [r, g, b, _] = GROUND.to_array();
        let colour = u32::from_le_bytes([r, g, b, 0]);
        for what in [DWMWA_CAPTION_COLOR, DWMWA_BORDER_COLOR] { unsafe { let _ = DwmSetWindowAttribute(w, what, (&raw const colour).cast(), 4); } }
        true
    }

    /// False if animations are switched off in Windows.
    pub fn motion_wanted() -> bool {
        let mut on = windows::core::BOOL(1);
        unsafe { let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut on).cast()), Default::default()); }
        on.as_bool()
    }

    pub fn show_window() {
        if let Some(w) = window() { unsafe { let _ = ShowWindow(w, SW_SHOW); let _ = ShowWindow(w, SW_RESTORE); let _ = SetForegroundWindow(w); } }
    }

    /// False if there is no icon to bring the window back with, so closing must really close.
    pub fn hide_window() -> bool {
        if ICON.with(|i| i.get().is_none()) { return false; }
        window().is_some_and(|w| { unsafe { let _ = ShowWindow(w, SW_HIDE); } true })
    }

    pub fn add(player: Arc<Player>) {
        let build = || -> Res<TrayIcon> {
            Ok(TrayIconBuilder::new().with_tooltip(NAME).with_icon(Icon::from_rgba(include_bytes!("../../art/icon-32.rgba").to_vec(), 32, 32)?)
                .with_menu_on_left_click(false).with_menu_on_right_click(false).build()?)
        };
        match build() {
            Ok(t) => { log("icon by the clock added"); ICON.with(|i| { let _ = i.set(t); }) }
            Err(e) => return log(&format!("no icon by the clock: {e}")),
        }
        let p = player.clone();
        TrayIconEvent::set_event_handler(Some(move |e| match e {
            TrayIconEvent::Click { button_state: MouseButtonState::Up, .. } => ICON.with(|i| if let Some(t) = i.get() {
                log(&format!("icon clicked, at {:?}, speakers {}", t.rect().map(|r| r.position), p.found.lock().unwrap().names.len()));
                t.set_menu(Some(Box::new(menu(&p))));
                t.show_menu();
                log("menu closed");
            }),
            TrayIconEvent::Enter { .. } => ICON.with(|i| if let Some(t) = i.get() { let _ = t.set_tooltip(Some(tip(&p))); }),
            _ => {}
        }));
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| { log(&format!("menu: {}", e.id.0)); match e.id.0.as_str() {
            "stop" => player.stop(),
            "open" => show_window(),
            "quit" => {
                player.finish();
                ICON.with(|i| if let Some(t) = i.get() { let _ = t.set_visible(false); });
                std::process::exit(0);
            }
            id => if let Some(name) = id.strip_prefix("play:") {
                // Picking the speaker that waits for another device takes it back.
                let same = player.chosen.lock().unwrap().as_deref() == Some(name);
                match player.ctl.status() {
                    Status::Yielded if same => player.ctl.resume.store(true, Relaxed),
                    _ if same && player.busy() => {}
                    _ => player.play(name.into()),
                }
            },
        }})));
    }

    fn tip(p: &Player) -> String {
        let name = p.chosen.lock().unwrap().clone().unwrap_or_default();
        match p.ctl.status() {
            Status::Playing => format!("{NAME}: playing on {name}"),
            Status::Yielded => format!("{NAME}: {name} is in use by another device"),
            Status::Connecting | Status::Reconnecting => format!("{NAME}: connecting to {name}"),
            Status::Failed(_) => format!("{NAME}: could not play"),
            Status::Idle => NAME.into(),
        }
    }

    fn menu(p: &Player) -> Menu {
        let m = Menu::new();
        let (busy, chosen, names) = (p.busy(), p.chosen.lock().unwrap().clone(), p.found.lock().unwrap().names.clone());
        let add = |i: &dyn IsMenuItem| { let _ = m.append(i); };
        if names.is_empty() { add(&MenuItem::new("Looking for HomePods", false, None)); }
        for n in &names {
            // Windows menus read & as an underline mark.
            add(&CheckMenuItem::with_id(format!("play:{n}"), n.replace('&', "&&"), true, busy && chosen.as_ref() == Some(n), None));
        }
        if busy { add(&MenuItem::with_id("stop", "Stop", true, None)); }
        add(&PredefinedMenuItem::separator());
        add(&MenuItem::with_id("open", format!("Open {NAME}"), true, None));
        add(&MenuItem::with_id("quit", "Quit", true, None));
        m
    }
}

const HIDDEN: &str = "--hidden";

/// True when Windows started us, so only the icon by the clock should show.
fn started_hidden() -> bool { std::env::args().nth(1).as_deref() == Some(HIDDEN) }

/// Starting with Windows, for this user only. Off until the user turns it on.
// shortcut: Windows' own list of startup apps can also switch us off, and our switch does not show that.
#[cfg(windows)]
mod startup {
    use super::*;
    use windows::{core::{w, HSTRING, PCWSTR}, Win32::System::Registry::*};

    const KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

    /// What Windows should run. Changes when the program is moved, and then the switch shows off.
    fn command() -> Res<HSTRING> { Ok(format!("\"{}\" {HIDDEN}", std::env::current_exe()?.display()).into()) }

    pub fn on() -> bool {
        let (mut text, mut size) = ([0u16; 1024], 2048u32);
        let found = unsafe { RegGetValueW(HKEY_CURRENT_USER, KEY, &HSTRING::from(NAME), RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size)) };
        let len = text.iter().position(|c| *c == 0).unwrap_or(0);
        found.is_ok() && command().is_ok_and(|c| c[..] == text[..len])
    }

    pub fn set(on: bool) -> Res<()> {
        let name = HSTRING::from(NAME);
        if !on { return Ok(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, &name) }.ok()?); }
        let c = command()?;
        // The size counts bytes, with the closing zero.
        Ok(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, KEY, &name, REG_SZ.0, Some(c.as_ptr().cast()), (c.len() as u32 + 1) * 2) }.ok()?)
    }
}

fn main() -> eframe::Result {
    // The log belongs next to the program, wherever it was started from.
    if let Some(dir) = std::env::current_exe().ok().as_deref().and_then(|p| p.parent()) { let _ = std::env::set_current_dir(dir); }
    #[cfg(windows)]
    if mute::is_guard() { return Ok(()); }
    // Held while we run: a second copy would fight over the speaker and the mute switch.
    let Ok(_only_one) = std::net::UdpSocket::bind("127.0.0.1:47319") else {
        #[cfg(windows)]
        if !started_hidden() { tray::show_window(); }
        return Ok(());
    };
    let _ = std::fs::remove_file("orbeam-log.txt");
    // Windows slows down programs whose window is hidden, which would cause gaps in the sound.
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::*;
        if let Err(e) = SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS) { log(&format!("priority not raised: {e}")); }
    }
    #[cfg(windows)]
    let _guard = mute::guard().map_err(|e| log(&format!("no helper to give the sound back: {e}")));
    std::panic::set_hook(Box::new(|p| log(&format!("crashed: {p}"))));
    let view = egui::ViewportBuilder::default().with_title(NAME).with_inner_size([380.0, 636.0]).with_resizable(false).with_maximize_button(false)
        .with_icon(egui::IconData { rgba: include_bytes!("../../art/icon-64.rgba").to_vec(), width: 64, height: 64 });
    // The library shows every window once, so a hidden start opens it out of sight.
    let hidden = started_hidden();
    let view = if hidden { view.with_position([-20000.0, -20000.0]) } else { view };
    let res = eframe::run_native(NAME, eframe::NativeOptions { viewport: view, centered: !hidden, ..Default::default() }, Box::new(|cc| Ok(Box::new(App::new(cc)))));
    if let Err(e) = &res { log(&format!("the window could not open: {e}")); }
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_round_trip() {
        for (s, b) in [(Some("Tom = Bath"), true), (None, false)] { assert_eq!(read_settings(&write_settings(s, b, !b)), (s.map(Into::into), b, !b)); }
        assert_eq!(read_settings("nonsense"), (None, false, false));
        let colours: BTreeMap<_, _> = Colour::ALL.iter().map(|c| (format!("Tom = {c:?}"), *c)).collect();
        let text = write_settings(Some("Bedroom"), true, true) + &write_colours(&colours);
        assert_eq!((read_colours(&text), read_settings(&text)), (colours, (Some("Bedroom".into()), true, true)));
        assert!(read_colours("colour=Plaid Bedroom\ncolour=Red").is_empty());
    }
    #[test]
    fn a_missed_search_keeps_the_speakers_we_know() {
        let mut f = Found::default();
        for n in ["Bedroom", "Bath", "Bedroom"] { f.add(n.into(), n == "Bath"); }
        assert_eq!((f.names, f.tall), (vec!["Bath".into(), "Bedroom".into()], vec!["Bath".to_string()]));
    }
    #[test]
    fn volume_scale_round_trips_and_bottom_is_silent() {
        assert_eq!((to_db(0.0), to_db(50.0), to_db(100.0)), (SILENT, -15.0, 0.0));
        assert_eq!((to_percent(SILENT), to_percent(-15.0), to_percent(0.0)), (0.0, 50.0, 100.0));
    }
}
