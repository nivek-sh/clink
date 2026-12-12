//! System tray icon and menu: the human-only control surface for clink.
//!
//! The tray lives on its own thread with a hidden window and message loop, so an open menu never
//! blocks the overlay cards rendered on the main thread.

use std::cell::Cell;
use std::io;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CheckMenuRadioItem, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetCursorPos,
    GetMessageW, GetWindowLongPtrW, HICON, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MF_BYCOMMAND,
    MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, MessageBoxW, PostMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    TranslateMessage, WM_APP, WM_CLOSE, WM_DESTROY, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};

use super::autostart;
use super::windows::{open_text_file, to_wide};
use crate::config::{Config, ConfigStore, Corner};

const WINDOW_CLASS: &str = "clink-tray";
const ICON_ID: u32 = 1;
const ICON_SIZE: usize = 32;

const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
/// Posted by [`TrayHandle`] to remove the icon and end the tray thread.
const WM_TRAY_SHUTDOWN: u32 = WM_APP + 2;

const CONFIG_POLL_TIMER: usize = 1;
const CONFIG_POLL_INTERVAL_MS: u32 = 2_000;

const CMD_TOGGLE_ENABLED: usize = 1;
const CMD_OPEN_CONFIG: usize = 2;
const CMD_QUIT: usize = 3;
const CMD_TOGGLE_AUTOSTART: usize = 4;
/// First of four consecutive ids, one per entry in [`Corner::ALL`].
const CMD_CORNER_BASE: usize = 10;

/// Something the user did through the tray (or by editing `config.toml`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayEvent {
    ConfigChanged(Config),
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
pub fn spawn<F>(store: ConfigStore, on_event: F) -> io::Result<TrayHandle>
where
    F: Fn(TrayEvent) + Send + 'static,
{
    let (ready_tx, ready_rx) = mpsc::channel();
    let thread = thread::Builder::new()
        .name("clink-tray".to_string())
        .spawn(move || run_tray(store, Box::new(on_event), ready_tx))?;

    match ready_rx.recv() {
        Ok(Ok(hwnd)) => Ok(TrayHandle {
            hwnd,
            thread: Some(thread),
        }),
        Ok(Err(err)) => Err(err),
        Err(_) => Err(io::Error::other("tray thread exited during startup")),
    }
}

struct TrayState {
    store: ConfigStore,
    on_event: Box<dyn Fn(TrayEvent)>,
    icon_enabled: HICON,
    icon_disabled: HICON,
    taskbar_created_message: u32,
    last_config: Cell<Option<Config>>,
}

fn run_tray(
    store: ConfigStore,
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
        let title = to_wide("clink");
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
            on_event,
            icon_enabled: create_icon(true),
            icon_disabled: create_icon(false),
            taskbar_created_message: RegisterWindowMessageW(to_wide("TaskbarCreated").as_ptr()),
            last_config: Cell::new(Some(current.clone())),
        });
        // Explorer may not be ready yet (e.g. at logon); "TaskbarCreated" re-adds the icon then.
        state.notify_icon(hwnd, NIM_ADD, &current);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &*state as *const TrayState as isize);
        SetTimer(hwnd, CONFIG_POLL_TIMER, CONFIG_POLL_INTERVAL_MS, None);
        let _ = ready.send(Ok(hwnd as isize));

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        DestroyIcon(state.icon_enabled);
        DestroyIcon(state.icon_disabled);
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
            if matches!(lparam as u32, WM_RBUTTONUP | WM_LBUTTONUP) {
                state.show_menu(hwnd);
            }
            0
        }
        WM_TIMER if wparam == CONFIG_POLL_TIMER => {
            state.sync_config(hwnd);
            0
        }
        // Posted by scripts asking clink to exit; same as picking Quit.
        WM_CLOSE => {
            (state.on_event)(TrayEvent::Quit);
            0
        }
        WM_TRAY_SHUTDOWN => {
            state.notify_icon(hwnd, NIM_DELETE, &Config::default());
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ if msg == state.taskbar_created_message => {
            state.notify_icon(hwnd, NIM_ADD, &state.store.current());
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

impl TrayState {
    fn notify_icon(&self, hwnd: HWND, action: u32, config: &Config) {
        let (icon, tip) = if config.enabled {
            (self.icon_enabled, "clink")
        } else {
            (self.icon_disabled, "clink (notifications off)")
        };
        unsafe {
            let mut data: NOTIFYICONDATAW = zeroed();
            data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            data.hWnd = hwnd;
            data.uID = ICON_ID;
            data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            data.uCallbackMessage = WM_TRAY_CALLBACK;
            data.hIcon = icon;
            for (slot, unit) in data.szTip.iter_mut().zip(to_wide(tip)) {
                *slot = unit;
            }
            Shell_NotifyIconW(action, &data);
        }
    }

    /// Publish the config if it changed, whether through the menu or a manual file edit.
    fn sync_config(&self, hwnd: HWND) {
        let config = self.store.current_fresh();
        let previous = self.last_config.replace(Some(config.clone()));
        if previous.as_ref() != Some(&config) {
            self.notify_icon(hwnd, NIM_MODIFY, &config);
            (self.on_event)(TrayEvent::ConfigChanged(config));
        }
    }

    fn show_menu(&self, hwnd: HWND) {
        let command = unsafe { track_menu(hwnd, &self.store.current_fresh()) };
        match command {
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
            CMD_QUIT => (self.on_event)(TrayEvent::Quit),
            id => {
                let corner = id
                    .checked_sub(CMD_CORNER_BASE)
                    .and_then(|index| Corner::ALL.get(index).copied());
                if let Some(corner) = corner {
                    self.update_config(hwnd, |cfg| cfg.position = corner);
                }
            }
        }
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
        let (text, title) = (to_wide(message), to_wide("clink"));
        unsafe {
            MessageBoxW(
                hwnd,
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONWARNING | MB_SETFOREGROUND,
            );
        }
    }
}

/// Show the popup menu at the cursor and return the chosen command id (0 when cancelled).
unsafe fn track_menu(hwnd: HWND, config: &Config) -> usize {
    unsafe {
        let corners = CreatePopupMenu();
        for (index, corner) in Corner::ALL.iter().enumerate() {
            let label = to_wide(corner.display_label());
            AppendMenuW(corners, MF_STRING, CMD_CORNER_BASE + index, label.as_ptr());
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

        let menu = CreatePopupMenu();
        let check = |checked| if checked { MF_CHECKED } else { MF_UNCHECKED };
        let enabled = to_wide("Enable notifications");
        AppendMenuW(
            menu,
            MF_STRING | check(config.enabled),
            CMD_TOGGLE_ENABLED,
            enabled.as_ptr(),
        );
        AppendMenuW(
            menu,
            MF_POPUP,
            corners as usize,
            to_wide("Position").as_ptr(),
        );
        AppendMenuW(
            menu,
            MF_STRING | check(autostart::is_enabled()),
            CMD_TOGGLE_AUTOSTART,
            to_wide("Start with Windows").as_ptr(),
        );
        AppendMenuW(
            menu,
            MF_STRING,
            CMD_OPEN_CONFIG,
            to_wide("Open config file").as_ptr(),
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, CMD_QUIT, to_wide("Quit clink").as_ptr());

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
        // Also destroys the attached submenu.
        DestroyMenu(menu);
        command as usize
    }
}

/// Build the tray icon in code: a card on a rounded tile, blue when enabled and gray when not.
fn create_icon(enabled: bool) -> HICON {
    let pixels = icon_pixels(enabled);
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

/// BGRA pixels, top row first.
fn icon_pixels(enabled: bool) -> Vec<u8> {
    const TRANSPARENT: [u8; 4] = [0, 0, 0, 0];
    const WHITE: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];
    let tile: [u8; 4] = if enabled {
        [0xF6, 0x82, 0x3B, 0xFF]
    } else {
        [0x80, 0x72, 0x6B, 0xFF]
    };

    let mut pixels = Vec::with_capacity(ICON_SIZE * ICON_SIZE * 4);
    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let in_tile = in_rounded_rect(x, y, (1, 1), (30, 30), 7);
            let in_card = in_rounded_rect(x, y, (6, 8), (25, 23), 3);
            let in_text = (9..=22).contains(&x) && (12..=13).contains(&y)
                || (9..=16).contains(&x) && (17..=18).contains(&y);
            pixels.extend(match (in_tile, in_card, in_text) {
                (_, true, false) => WHITE,
                (true, _, _) => tile,
                _ => TRANSPARENT,
            });
        }
    }
    pixels
}

/// Whether `(x, y)` lies in the rectangle spanning `min..=max` with corners of `radius`.
fn in_rounded_rect(
    x: usize,
    y: usize,
    min: (usize, usize),
    max: (usize, usize),
    radius: usize,
) -> bool {
    if x < min.0 || y < min.1 || x > max.0 || y > max.1 {
        return false;
    }
    let dx = x.abs_diff(x.clamp(min.0 + radius, max.0 - radius));
    let dy = y.abs_diff(y.clamp(min.1 + radius, max.1 - radius));
    dx * dx + dy * dy <= radius * radius
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_is_transparent_outside_the_tile_and_dims_when_disabled() {
        let enabled = icon_pixels(true);
        let disabled = icon_pixels(false);
        assert_eq!(enabled.len(), ICON_SIZE * ICON_SIZE * 4);
        assert_eq!(enabled[3], 0, "corner pixel should be transparent");
        assert_ne!(enabled, disabled);
    }
}
