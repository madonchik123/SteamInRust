//! The screensaver over a game: a paused or forgotten game keeps the screen
//! on, so when the game in front gets no keyboard, mouse or controller input
//! for the chosen time, the screensaver shows over it.
//!
//! A game that draws our in-game overlay (`overlay.rs`) gets it drawn inside
//! the game, which also works in exclusive full screen. Other games, the
//! anti-cheat ones the official client runs among them, get a window on top
//! that never takes the focus: nothing is injected, but it only shows over
//! windowed and borderless games. Any input ends it, and also reaches the
//! game, which keeps the focus throughout.

use super::idle::Watch;
use super::screensaver::{self, Screensaver};
use crate::app::SteamApp;
use std::time::{Duration, Instant};

const TITLE: &str = "SteamInRust screensaver";

#[derive(Default)]
pub struct OverGame {
    /// Watches for input while a game runs.
    watch: Option<Watch>,
    saver: Screensaver,
    on: Option<On>,
}

struct On {
    started: Instant,
    /// Drawn inside the game, or else in our window over it.
    inside: bool,
    /// The game's monitor, in pixels: left, top, right, bottom.
    rect: [i32; 4],
    /// The window was put over the game.
    placed: bool,
    /// The screensaver was started in the context that draws it.
    began: bool,
}

/// Was there any input since it started? Then the time without input is
/// shorter than the time it has been on.
fn woke(idle: Duration, on: &On) -> bool {
    idle < on.started.elapsed()
}

impl OverGame {
    /// It's drawn inside the game this frame.
    pub fn inside(&self) -> bool {
        self.on.as_ref().is_some_and(|on| on.inside)
    }

    fn stop(&mut self) {
        (self.on, self.saver) = (None, Screensaver::default());
    }

    /// Whether input ended it (`None`: it doesn't run).
    fn ended(&mut self) -> Option<bool> {
        let woke = woke(self.watch.as_ref()?.idle(), self.on.as_ref()?);
        if woke {
            self.stop();
        }
        Some(woke)
    }

    fn update(&mut self, app: &SteamApp) {
        let p = &app.prefs;
        let wanted = app.bigpicture.active && p.bigpicture_saver != screensaver::OFF && p.bigpicture_saver_games && app.overlay.game.is_some();
        if !wanted {
            // Lets go of the watch, which stops its threads.
            *self = Self::default();
            return;
        }
        let idle = self.watch.get_or_insert_with(Watch::new).idle();
        if self.on.is_some() {
            // Left for another window, or the overlay opened.
            if !app.overlay.game_front || app.overlay.open || self.ended() == Some(true) {
                self.stop();
            }
            return;
        }
        let wait = Duration::from_secs(u64::from(p.bigpicture_saver_minutes.max(1)) * 60);
        if !app.overlay.game_front || app.overlay.open || idle < wait {
            return;
        }
        let inside = app.overlay.ingame.is_some();
        let rect = if inside { [0; 4] } else { foreground_monitor().unwrap_or_default() };
        if inside || rect[2] > rect[0] {
            self.on = Some(On { started: Instant::now(), inside, rect, placed: false, began: false });
        }
    }

    /// Start it in this context once, then draw it there.
    fn draw(&mut self, app: &mut SteamApp, ui: &mut egui::Ui) {
        let Some(on) = self.on.as_mut() else { return };
        let mut actions = Vec::new();
        if !on.began {
            on.began = true;
            self.saver.begin(app, ui, &mut actions, app.prefs.bigpicture_saver);
        }
        self.saver.paint(app, ui, &mut actions);
        // Run by the main window's next frame.
        app.overlay.pending.append(&mut actions);
    }
}

/// Each frame of the main window, while a game may run: start or end it,
/// and keep its window up while it shows there.
pub fn tick(app: &mut SteamApp, ctx: &egui::Context) {
    let mut og = std::mem::take(&mut app.bigpicture.over_game);
    og.update(app);
    let window = og.on.as_ref().filter(|on| !on.inside).map(|on| on.rect);
    app.bigpicture.over_game = og;
    if let Some(rect) = window {
        window_over_game(app, ctx, rect);
    }
}

/// Inside the game, from the in-game overlay's frame (`ui` covers the game).
pub fn in_game(app: &mut SteamApp, ui: &mut egui::Ui) {
    let mut og = std::mem::take(&mut app.bigpicture.over_game);
    if og.ended() == Some(false) {
        // Over the overlay's own windows.
        let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("over-game-saver"));
        let mut top = ui.new_child(egui::UiBuilder::new().layer_id(layer).max_rect(ui.max_rect()));
        og.draw(app, &mut top);
    } else {
        // Gone with the next frame.
        ui.ctx().request_repaint();
    }
    app.bigpicture.over_game = og;
}

/// Our window over the game. Its own frames draw it, at full speed: the main
/// window gets few while a game is in front.
fn window_over_game(app: &mut SteamApp, ctx: &egui::Context, rect: [i32; 4]) {
    // Without real windows the callback would run inside this frame, while
    // `app` is borrowed.
    if ctx.embed_viewports() {
        return;
    }
    struct AppPtr(*mut SteamApp);
    // SAFETY: only used on the UI thread (see below).
    unsafe impl Send for AppPtr {}
    unsafe impl Sync for AppPtr {}
    impl AppPtr {
        fn get(&self) -> *mut SteamApp {
            self.0
        }
    }
    let app = AppPtr(app);
    // Roughly in place: Windows puts it exactly over the game once it exists.
    let ppp = ctx.pixels_per_point();
    let builder = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_decorations(false)
        .with_transparent(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(false)
        .with_resizable(false)
        .with_position(egui::pos2(rect[0] as f32, rect[1] as f32) / ppp)
        .with_inner_size(egui::vec2((rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32) / ppp);
    ctx.show_viewport_deferred(egui::ViewportId::from_hash_of(TITLE), builder, move |ui, _| {
        // SAFETY: eframe calls a deferred viewport's callback on the UI
        // thread in its own frame, never inside `App::ui` (viewports aren't
        // embedded, checked above), and the app outlives its viewports.
        let app = unsafe { &mut *app.get() };
        let mut og = std::mem::take(&mut app.bigpicture.over_game);
        match og.ended() {
            Some(false) => {
                if let Some(on) = og.on.as_mut().filter(|on| !on.placed) {
                    on.placed = place(on.rect);
                }
                og.draw(app, ui);
            }
            // Ended: hide it now rather than at the main window's next frame.
            _ => {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Visible(false));
                ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
            }
        }
        app.bigpicture.over_game = og;
    });
}

/// The monitor of the window in front, in pixels.
#[cfg(windows)]
fn foreground_monitor() -> Option<[i32; 4]> {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    // SAFETY: plain calls; `info` is a MONITORINFO with its size set.
    unsafe {
        let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        let r = info.rcMonitor;
        Some([r.left, r.top, r.right, r.bottom])
    }
}

#[cfg(not(windows))]
fn foreground_monitor() -> Option<[i32; 4]> {
    None
}

/// Put our window exactly over the game's monitor, on top, and make sure a
/// click on it never takes the focus from the game. False until it exists.
#[cfg(windows)]
fn place(rect: [i32; 4]) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GWL_EXSTYLE, GetWindowLongPtrW, GetWindowThreadProcessId, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowLongPtrW, SetWindowPos, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };
    let title: Vec<u16> = TITLE.encode_utf16().chain(Some(0)).collect();
    // SAFETY: `title` is a NUL-terminated UTF-16 string that outlives the
    // call; the window is checked to be ours before it's changed.
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        let mut pid = 0;
        if hwnd.is_null() || GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid != std::process::id() {
            return false;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) as isize);
        SetWindowPos(hwnd, HWND_TOPMOST, rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1], SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED);
    }
    true
}

#[cfg(not(windows))]
fn place(_: [i32; 4]) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_since_it_started_ends_it() {
        let on = On { started: Instant::now() - Duration::from_secs(30), inside: true, rect: [0; 4], placed: false, began: false };
        // Five minutes and a half without input: still asleep.
        assert!(!woke(Duration::from_secs(330), &on));
        // A key 2 seconds ago.
        assert!(woke(Duration::from_secs(2), &on));
    }
}
