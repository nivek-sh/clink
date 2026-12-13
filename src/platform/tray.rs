//! System tray icon and menu: the quick, human-only control surface for clink.
//!
//! The tray lives on its own thread with a hidden window and message loop, so an open menu never
//! blocks the overlay cards rendered on the main thread.

use std::cell::{Cell, RefCell};
use std::io;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::{Arc, LazyLock, mpsc};
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CheckMenuRadioItem, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetCursorPos,
    GetMessageW, GetWindowLongPtrW, HICON, HMENU, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND,
    MF_BYCOMMAND, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG,
    MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
    SetForegroundWindow, SetMenuDefaultItem, SetTimer, SetWindowLongPtrW, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP, WM_CLOSE, WM_DESTROY,
    WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};

use super::autostart;
use super::windows::{focus_origin_window, open_text_file, to_wide};
use crate::app::PRODUCT_NAME;
use crate::config::{Config, ConfigStore, Corner};
use crate::daemon::state::{DaemonState, PauseLength, UpdateProgress};

/// Also used by the installer to find a running daemon.
pub const WINDOW_CLASS: &str = "clink-mcp-tray";
const ICON_ID: u32 = 1;
const ICON_SIZE: usize = 32;

const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
/// Posted by [`TrayHandle`] to remove the icon and end the tray thread.
const WM_TRAY_SHUTDOWN: u32 = WM_APP + 2;
/// Posted whenever the daemon state shown in the tray changes.
const WM_TRAY_REFRESH: u32 = WM_APP + 3;

const CONFIG_POLL_TIMER: usize = 1;
const CONFIG_POLL_INTERVAL_MS: u32 = 2_000;

const CMD_TOGGLE_ENABLED: usize = 1;
const CMD_OPEN_CONFIG: usize = 2;
const CMD_QUIT: usize = 3;
const CMD_TOGGLE_AUTOSTART: usize = 4;
const CMD_SETTINGS: usize = 5;
const CMD_RESUME: usize = 6;
const CMD_INSTALL_UPDATE: usize = 7;
const CMD_CLEAR_HISTORY: usize = 8;
/// First of four consecutive ids, one per entry in [`Corner::ALL`].
const CMD_CORNER_BASE: usize = 10;
/// First of consecutive ids, one per entry in [`PauseLength::CHOICES`].
const CMD_PAUSE_BASE: usize = 20;
/// First of consecutive ids, one per entry in the "Recent" menu.
const CMD_RECENT_BASE: usize = 100;
const RECENT_IN_MENU: usize = 10;

/// Something the user did through the tray (or by editing `config.toml`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayEvent {
    ConfigChanged(Config),
    OpenSettings,
    Quit,
}

/// Keeps the tray icon alive. Dropping it removes the icon and stops the tray thread.
pub struct TrayHandle {
    hwnd: isize,
    thread: Option<JoinHandle<()>>,
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        unsafe { PostMessageW(self.hwnd as HWND, WM_TRAY_SHUTDOWN, 0, 0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Show the tray icon and deliver user actions to `on_event` from the tray thread.
pub fn spawn<F>(store: ConfigStore, state: Arc<DaemonState>, on_event: F) -> io::Result<TrayHandle>
where
    F: Fn(TrayEvent) + Send + 'static,
{
    let (ready_tx, ready_rx) = mpsc::channel();
    let thread = thread::Builder::new()
        .name("clink-tray".to_string())
        .spawn(move || run_tray(store, state, Box::new(on_event), ready_tx))?;

    match ready_rx.recv() {
        Ok(Ok(hwnd)) => Ok(TrayHandle {
            hwnd,
            thread: Some(thread),
        }),
        Ok(Err(err)) => Err(err),
        Err(_) => Err(io::Error::other("tray thread exited during startup")),
    }
}

/// What the icon currently shows, to redraw it only when that changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IconLook {
    enabled: bool,
    paused: bool,
    pending: usize,
}

struct TrayState {
    store: ConfigStore,
    daemon: Arc<DaemonState>,
    on_event: Box<dyn Fn(TrayEvent)>,
    icon: Cell<HICON>,
    look: Cell<Option<IconLook>>,
    taskbar_created_message: u32,
    last_config: RefCell<Option<Config>>,
    /// Balloons already shown, so each one appears once.
    announced_problems: RefCell<Vec<String>>,
    announced_update: RefCell<Option<String>>,
    announced_failure: RefCell<Option<String>>,
    /// What clicking the current balloon does.
    balloon_opens_settings: Cell<bool>,
}

fn run_tray(
    store: ConfigStore,
    daemon: Arc<DaemonState>,
    on_event: Box<dyn Fn(TrayEvent) + Send>,
    ready: mpsc::Sender<io::Result<isize>>,
) {
    unsafe {
        let instance = GetModuleHandleW(null());
        let class_name = to_wide(WINDOW_CLASS);
        let mut class: WNDCLASSW = zeroed();
        class.lpfnWndProc = Some(window_proc);
        class.hInstance = instance;
        class.lpszClassName = class_name.as_ptr();
        RegisterClassW(&class);

        // A hidden top-level window rather than a message-only one: the latter never receives the
        // "TaskbarCreated" broadcast sent when Explorer restarts.
        let title = to_wide(PRODUCT_NAME);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            let _ = ready.send(Err(io::Error::last_os_error()));
            return;
        }

        let current = store.current_fresh();
        let state = Box::new(TrayState {
            store,
            daemon: Arc::clone(&daemon),
            on_event,
            icon: Cell::new(null_mut()),
            look: Cell::new(None),
            taskbar_created_message: RegisterWindowMessageW(to_wide("TaskbarCreated").as_ptr()),
            last_config: RefCell::new(Some(current)),
            announced_problems: RefCell::new(Vec::new()),
            announced_update: RefCell::new(None),
            announced_failure: RefCell::new(None),
            balloon_opens_settings: Cell::new(false),
        });
        // Explorer may not be ready yet (e.g. at logon); "TaskbarCreated" re-adds the icon then.
        state.notify_icon(hwnd, NIM_ADD);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &*state as *const TrayState as isize);
        SetTimer(hwnd, CONFIG_POLL_TIMER, CONFIG_POLL_INTERVAL_MS, None);
        let raw = hwnd as isize;
        daemon.set_on_change(move || {
            PostMessageW(raw as HWND, WM_TRAY_REFRESH, 0, 0);
        });
        state.announce(hwnd);
        let _ = ready.send(Ok(hwnd as isize));

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        daemon.set_on_change(|| {});
        let icon = state.icon.get();
        if !icon.is_null() {
            DestroyIcon(icon);
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: the pointer is set once from the boxed state owned by `run_tray`, which outlives the
    // message loop. Handlers only take shared references, so nested modal loops are fine.
    let state = unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayState).as_ref() };
    let Some(state) = state else {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };

    match msg {
        WM_TRAY_CALLBACK => {
            match lparam as u32 {
                WM_LBUTTONUP => (state.on_event)(TrayEvent::OpenSettings),
                WM_RBUTTONUP => state.show_menu(hwnd),
                NIN_BALLOONUSERCLICK if state.balloon_opens_settings.get() => {
                    (state.on_event)(TrayEvent::OpenSettings)
                }
                _ => {}
            }
            0
        }
        WM_TIMER if wparam == CONFIG_POLL_TIMER => {
            state.sync_config(hwnd);
            0
        }
        WM_TRAY_REFRESH => {
            state.notify_icon(hwnd, NIM_MODIFY);
            state.announce(hwnd);
            0
        }
        // Posted by scripts asking clink to exit; same as picking Quit.
        WM_CLOSE => {
            (state.on_event)(TrayEvent::Quit);
            0
        }
        WM_TRAY_SHUTDOWN => {
            state.notify_icon(hwnd, NIM_DELETE);
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ if msg == state.taskbar_created_message => {
            state.look.set(None);
            state.notify_icon(hwnd, NIM_ADD);
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

impl TrayState {
    fn notify_icon(&self, hwnd: HWND, action: u32) {
        let config = self.store.current();
        let paused = self.daemon.paused_until();
        let look = IconLook {
            enabled: config.enabled,
            paused: paused.is_some(),
            pending: self.daemon.pending_questions(),
        };
        if action == NIM_MODIFY && self.look.get() == Some(look) {
            return;
        }
        self.look.set(Some(look));

        let mut tip = PRODUCT_NAME.to_string();
        if !config.enabled {
            tip.push_str(" · cards off");
        } else if let Some(until) = &paused {
            tip.push_str(&format!(" · paused until {until}"));
        }
        match look.pending {
            0 => {}
            1 => tip.push_str(" · 1 question waiting"),
            count => tip.push_str(&format!(" · {count} questions waiting")),
        }
        if let Some(update) = self.daemon.update() {
            tip.push_str(&format!(" · {} available", update.tag));
        }

        let previous = self.icon.replace(create_icon(look));
        unsafe {
            let mut data = self.icon_data(hwnd);
            data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            data.uCallbackMessage = WM_TRAY_CALLBACK;
            data.hIcon = self.icon.get();
            copy_into(&mut data.szTip, &tip);
            Shell_NotifyIconW(action, &data);
            if !previous.is_null() {
                DestroyIcon(previous);
            }
        }
    }

    fn icon_data(&self, hwnd: HWND) -> NOTIFYICONDATAW {
        let mut data: NOTIFYICONDATAW = unsafe { zeroed() };
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = ICON_ID;
        data
    }

    /// Show a notification balloon; clicking it opens the settings when `opens_settings`.
    fn balloon(&self, hwnd: HWND, title: &str, text: &str, warning: bool, opens_settings: bool) {
        self.balloon_opens_settings.set(opens_settings);
        let mut data = self.icon_data(hwnd);
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = if warning { NIIF_WARNING } else { NIIF_INFO };
        copy_into(&mut data.szInfoTitle, title);
        copy_into(&mut data.szInfo, text);
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    /// Tell the user, once, about config problems, updates and failed updates.
    fn announce(&self, hwnd: HWND) {
        let problems: Vec<String> = self
            .store
            .problems()
            .into_iter()
            .map(|problem| problem.0)
            .collect();
        if !problems.is_empty() && *self.announced_problems.borrow() != problems {
            self.balloon(
                hwnd,
                "clink MCP: settings file has errors",
                &format!(
                    "{}\nClick to see details in Settings.",
                    problems.first().map(String::as_str).unwrap_or_default()
                ),
                true,
                true,
            );
        }
        *self.announced_problems.borrow_mut() = problems;

        if let UpdateProgress::Failed(message) = self.daemon.update_progress() {
            if self.announced_failure.borrow().as_deref() != Some(&message) {
                self.balloon(hwnd, "clink MCP update failed", &message, true, true);
                *self.announced_failure.borrow_mut() = Some(message);
            }
        } else if let Some(update) = self.daemon.update()
            && self.announced_update.borrow().as_deref() != Some(&update.tag)
        {
            self.balloon(
                hwnd,
                &format!("clink MCP {} is available", update.tag),
                "Install it from the tray menu or Settings › About.",
                false,
                true,
            );
            *self.announced_update.borrow_mut() = Some(update.tag);
        }
    }

    /// Publish the config if it changed, whether through the menu or a manual file edit.
    fn sync_config(&self, hwnd: HWND) {
        let config = self.store.current_fresh();
        let previous = self.last_config.replace(Some(config.clone()));
        if previous.as_ref() != Some(&config) {
            self.notify_icon(hwnd, NIM_MODIFY);
            (self.on_event)(TrayEvent::ConfigChanged(config));
        }
        self.notify_icon(hwnd, NIM_MODIFY);
        self.announce(hwnd);
    }

    fn show_menu(&self, hwnd: HWND) {
        let history = self.daemon.history();
        let command = unsafe { self.track_menu(hwnd, &self.store.current_fresh(), &history) };
        match command {
            0 => {}
            CMD_SETTINGS => (self.on_event)(TrayEvent::OpenSettings),
            CMD_TOGGLE_ENABLED => self.update_config(hwnd, |cfg| cfg.enabled = !cfg.enabled),
            CMD_OPEN_CONFIG => {
                let opened = self
                    .store
                    .ensure_file_exists()
                    .and_then(|()| open_text_file(self.store.path()));
                if let Err(err) = opened {
                    self.show_error(hwnd, &format!("Could not open the config file.\n\n{err}"));
                }
            }
            CMD_TOGGLE_AUTOSTART => {
                if let Err(err) = autostart::set_enabled(!autostart::is_enabled()) {
                    self.show_error(
                        hwnd,
                        &format!("Could not change the startup setting.\n\n{err}"),
                    );
                }
            }
            CMD_RESUME => self.daemon.resume(),
            CMD_INSTALL_UPDATE => {
                crate::daemon::update::install_in_background(Arc::clone(&self.daemon))
            }
            CMD_CLEAR_HISTORY => self.daemon.clear_history(),
            CMD_QUIT => (self.on_event)(TrayEvent::Quit),
            id if id >= CMD_RECENT_BASE => {
                if let Some(notice) = history.get(id - CMD_RECENT_BASE) {
                    focus_origin_window(&notice.origin);
                }
            }
            id if id >= CMD_PAUSE_BASE => {
                if let Some(length) = PauseLength::CHOICES.get(id - CMD_PAUSE_BASE) {
                    crate::daemon::pause(&self.daemon, *length);
                }
            }
            id => {
                let corner = id
                    .checked_sub(CMD_CORNER_BASE)
                    .and_then(|index| Corner::ALL.get(index).copied());
                if let Some(corner) = corner {
                    self.update_config(hwnd, |cfg| cfg.position = corner);
                }
            }
        }
        self.notify_icon(hwnd, NIM_MODIFY);
    }

    fn update_config(&self, hwnd: HWND, mutate: impl FnOnce(&mut Config)) {
        match self.store.update(mutate) {
            Ok(_) => self.sync_config(hwnd),
            Err(err) => self.show_error(
                hwnd,
                &format!(
                    "The change was not saved. Fix this file and try again:\n{}\n\n{err}",
                    self.store.path().display()
                ),
            ),
        }
    }

    fn show_error(&self, hwnd: HWND, message: &str) {
        let (text, title) = (to_wide(message), to_wide(PRODUCT_NAME));
        unsafe {
            MessageBoxW(
                hwnd,
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONWARNING | MB_SETFOREGROUND,
            );
        }
    }

    /// Show the popup menu at the cursor and return the chosen command id (0 when cancelled).
    unsafe fn track_menu(
        &self,
        hwnd: HWND,
        config: &Config,
        history: &[crate::daemon::state::Notice],
    ) -> usize {
        unsafe {
            let check = |checked| if checked { MF_CHECKED } else { MF_UNCHECKED };
            let append = |menu: HMENU, flags: u32, id: usize, label: &str| {
                AppendMenuW(menu, flags, id, to_wide(label).as_ptr());
            };

            let corners = CreatePopupMenu();
            for (index, corner) in Corner::ALL.iter().enumerate() {
                append(
                    corners,
                    MF_STRING,
                    CMD_CORNER_BASE + index,
                    corner.display_label(),
                );
            }
            let selected = Corner::ALL
                .iter()
                .position(|corner| *corner == config.position)
                .unwrap_or(0);
            CheckMenuRadioItem(
                corners,
                CMD_CORNER_BASE as u32,
                (CMD_CORNER_BASE + Corner::ALL.len() - 1) as u32,
                (CMD_CORNER_BASE + selected) as u32,
                MF_BYCOMMAND,
            );

            let paused = self.daemon.paused_until();
            let pause = CreatePopupMenu();
            for (index, length) in PauseLength::CHOICES.iter().enumerate() {
                append(pause, MF_STRING, CMD_PAUSE_BASE + index, &length.label());
            }
            AppendMenuW(pause, MF_SEPARATOR, 0, null());
            let resume_flags = if paused.is_some() {
                MF_STRING
            } else {
                MF_STRING | MF_GRAYED
            };
            append(pause, resume_flags, CMD_RESUME, "Resume now");

            let recent = CreatePopupMenu();
            if history.is_empty() {
                append(recent, MF_STRING | MF_GRAYED, 0, "Nothing yet");
            } else {
                for (index, notice) in history.iter().take(RECENT_IN_MENU).enumerate() {
                    let missed = if notice.missed { " (missed)" } else { "" };
                    let label = format!(
                        "{}  {} · {}{missed}",
                        notice.time,
                        shorten(&notice.origin.display_label(), 24),
                        shorten(&notice.summary, 48)
                    );
                    append(recent, MF_STRING, CMD_RECENT_BASE + index, &label);
                }
                AppendMenuW(recent, MF_SEPARATOR, 0, null());
                append(recent, MF_STRING, CMD_CLEAR_HISTORY, "Clear");
            }

            let menu = CreatePopupMenu();
            append(menu, MF_STRING, CMD_SETTINGS, "Settings…");
            SetMenuDefaultItem(menu, CMD_SETTINGS as u32, 0);
            if let Some(update) = self.daemon.update() {
                let downloading = self.daemon.update_progress() == UpdateProgress::Downloading;
                let (flags, label) = if downloading {
                    (MF_STRING | MF_GRAYED, format!("Installing {}…", update.tag))
                } else {
                    (MF_STRING, format!("Install update {}", update.tag))
                };
                append(menu, flags, CMD_INSTALL_UPDATE, &label);
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            append(
                menu,
                MF_STRING | check(config.enabled),
                CMD_TOGGLE_ENABLED,
                "Show cards",
            );
            let pause_label = match &paused {
                Some(until) => format!("Paused until {until}"),
                None => "Pause notifications".to_string(),
            };
            AppendMenuW(
                menu,
                MF_POPUP | check(paused.is_some()),
                pause as usize,
                to_wide(&pause_label).as_ptr(),
            );
            AppendMenuW(
                menu,
                MF_POPUP,
                corners as usize,
                to_wide("Position").as_ptr(),
            );
            AppendMenuW(
                menu,
                MF_POPUP,
                recent as usize,
                to_wide("Recent notices").as_ptr(),
            );
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            append(
                menu,
                MF_STRING | check(autostart::is_enabled()),
                CMD_TOGGLE_AUTOSTART,
                "Start with Windows",
            );
            append(menu, MF_STRING, CMD_OPEN_CONFIG, "Open config file");
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            append(menu, MF_STRING, CMD_QUIT, &format!("Quit {PRODUCT_NAME}"));

            let mut cursor = POINT { x: 0, y: 0 };
            GetCursorPos(&mut cursor);
            // Required so the menu closes when the user clicks elsewhere.
            SetForegroundWindow(hwnd);
            let command = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                cursor.x,
                cursor.y,
                0,
                hwnd,
                null(),
            );
            PostMessageW(hwnd, WM_NULL, 0, 0);
            // Also destroys the attached submenus.
            DestroyMenu(menu);
            command as usize
        }
    }
}

/// Copy `text` into a fixed-size, null-terminated UTF-16 buffer, cutting it if needed.
fn copy_into(buffer: &mut [u16], text: &str) {
    let units: Vec<u16> = text.encode_utf16().take(buffer.len() - 1).collect();
    buffer[..units.len()].copy_from_slice(&units);
    buffer[units.len()] = 0;
}

/// `text` cut to `max` characters, with an ellipsis when cut. Menu labels also lose `&`, which
/// would otherwise become an underlined access key.
fn shorten(text: &str, max: usize) -> String {
    let single_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = single_line.replace('&', "&&");
    if clean.chars().count() <= max {
        clean
    } else {
        let cut: String = clean.chars().take(max - 1).collect();
        format!("{}…", cut.trim_end())
    }
}

/// Use the app logo with a badge counting waiting questions or showing a pause sign.
fn create_icon(look: IconLook) -> HICON {
    let pixels = icon_pixels(look);
    let mask = [0u8; ICON_SIZE * ICON_SIZE / 8];
    unsafe {
        CreateIcon(
            GetModuleHandleW(null()),
            ICON_SIZE as i32,
            ICON_SIZE as i32,
            1,
            32,
            mask.as_ptr(),
            pixels.as_ptr(),
        )
    }
}

/// 3×5 pixel digits, one row per entry, most significant bit on the left.
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];
const PLUS: [u8; 5] = [0b000, 0b010, 0b111, 0b010, 0b000];

/// Decode the embedded logo once, even when the pending count changes frequently.
static LOGO: LazyLock<image::RgbaImage> = LazyLock::new(|| {
    let size = ICON_SIZE as u32;
    image::load_from_memory_with_format(
        include_bytes!("../../assets/clink.png"),
        image::ImageFormat::Png,
    )
    .expect("invalid embedded clink logo")
    .resize_exact(size, size, image::imageops::FilterType::Triangle)
    .into_rgba8()
});

/// Premultiplied BGRA pixels, top row first.
fn icon_pixels(look: IconLook) -> Vec<u8> {
    const TRANSPARENT: [u8; 4] = [0, 0, 0, 0];
    const WHITE: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];
    const BADGE_RED: [u8; 4] = [0x44, 0x44, 0xEF, 0xFF];
    const BADGE_AMBER: [u8; 4] = [0x24, 0xBF, 0xFB, 0xFF];

    // Badge: a circle in the bottom-right corner.
    let (badge_x, badge_y, badge_radius) = (24i32, 24i32, 8i32);
    let badge = if look.pending > 0 {
        let glyph = DIGITS.get(look.pending).copied().unwrap_or(PLUS);
        Some((BADGE_RED, glyph))
    } else if look.paused {
        // Two bars.
        Some((BADGE_AMBER, [0b101, 0b101, 0b101, 0b101, 0b101]))
    } else {
        None
    };

    let mut pixels = Vec::with_capacity(ICON_SIZE * ICON_SIZE * 4);
    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let (xi, yi) = (x as i32, y as i32);
            if let Some((color, glyph)) = badge {
                let (dx, dy) = (xi - badge_x, yi - badge_y);
                let distance = dx * dx + dy * dy;
                if distance <= badge_radius * badge_radius {
                    // Glyph drawn at 2× scale: 6×10 pixels centered on the badge.
                    let (gx, gy) = (xi - (badge_x - 3), yi - (badge_y - 5));
                    let on_glyph = (0..6).contains(&gx)
                        && (0..10).contains(&gy)
                        && glyph[(gy / 2) as usize] & (0b100 >> (gx / 2)) != 0;
                    pixels.extend(if on_glyph { WHITE } else { color });
                    continue;
                }
                // A transparent ring separates the badge from the tile.
                if distance <= (badge_radius + 2) * (badge_radius + 2) {
                    pixels.extend(TRANSPARENT);
                    continue;
                }
            }
            let [r, g, b, a] = LOGO.get_pixel(x as u32, y as u32).0;
            let rgb = if look.enabled {
                [b, g, r]
            } else {
                let gray = (u16::from(r) + u16::from(g) + u16::from(b)) / 3;
                [gray as u8; 3]
            };
            pixels.extend(rgb.map(|c| ((u16::from(c) * u16::from(a) + 127) / 255) as u8));
            pixels.push(a);
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(enabled: bool, paused: bool, pending: usize) -> IconLook {
        IconLook {
            enabled,
            paused,
            pending,
        }
    }

    #[test]
    fn icon_is_transparent_outside_the_tile_and_dims_when_disabled() {
        let enabled = icon_pixels(look(true, false, 0));
        let disabled = icon_pixels(look(false, false, 0));
        assert_eq!(enabled.len(), ICON_SIZE * ICON_SIZE * 4);
        assert_eq!(enabled[3], 0, "corner pixel should be transparent");
        assert_ne!(enabled, disabled);
        let (colors, _) = enabled.as_chunks::<4>();
        let (grays, _) = disabled.as_chunks::<4>();
        for (color, gray) in colors.iter().zip(grays) {
            assert_eq!(color[3], gray[3]);
            assert_eq!(gray[..3], [gray[0]; 3]);
            assert!(color[..3].iter().all(|&channel| channel <= color[3]));
        }
    }

    #[test]
    fn badges_show_waiting_questions_and_pauses() {
        let plain = icon_pixels(look(true, false, 0));
        let one = icon_pixels(look(true, false, 1));
        let two = icon_pixels(look(true, false, 2));
        let many = icon_pixels(look(true, false, 12));
        let paused = icon_pixels(look(true, true, 0));
        for badge in [&one, &two, &many, &paused] {
            assert_ne!(&plain, badge);
        }
        assert_ne!(one, two);
        assert_ne!(two, many);
    }

    #[test]
    fn menu_labels_are_short_single_lines() {
        assert_eq!(shorten("Build\nfinished", 40), "Build finished");
        assert_eq!(shorten("Fish & chips", 40), "Fish && chips");
        assert_eq!(shorten("abcdefghij", 5), "abcd…");
    }
}
