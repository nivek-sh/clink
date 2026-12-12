use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND,
    INVALID_HANDLE_VALUE, LPARAM, POINT, RECT,
};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, CREATE_BREAKAWAY_FROM_JOB, CreateMutexW, CreateProcessW, DETACHED_PROCESS,
    GetCurrentProcessId, GetCurrentThreadId, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Shell::{
    QUERY_USER_NOTIFICATION_STATE, QUNS_RUNNING_D3D_FULL_SCREEN, SEE_MASK_FLAG_NO_UI,
    SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHQueryUserNotificationState, ShellExecuteExW,
    ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EVENT_SYSTEM_FOREGROUND, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetClientRect,
    GetCursorPos, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, HWND_TOPMOST, IsIconic,
    IsWindow, IsWindowVisible, MB_ICONINFORMATION, SW_HIDE, SW_RESTORE, SW_SHOWNORMAL,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
    WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WindowFromPoint,
};

use super::FullscreenState;
use crate::config::Corner;
use crate::protocol::OriginInfo;

const MAX_ANCESTOR_DEPTH: usize = 24;
/// Processes that host everything the user launches; they are never the agent's own app.
const SHELL_PROCESSES: [&str; 1] = ["explorer"];

#[derive(Debug, Clone)]
struct VisibleWindow {
    hwnd: isize,
    pid: u32,
    title: String,
    area: i64,
}

/// Detect the originating GUI application by walking the Windows parent process tree
/// and matching the closest ancestor that owns a visible top-level window.
pub fn detect_origin() -> OriginInfo {
    let current_pid = unsafe { GetCurrentProcessId() };
    let process_map = snapshot_processes();
    let ancestors = walk_ancestors(current_pid, &process_map);
    let visible_windows = enumerate_top_level_windows();

    let source_label = std::env::current_dir()
        .ok()
        .and_then(|path| path.file_name().map(|s| s.to_string_lossy().into_owned()));

    for pid in &ancestors {
        // Skip our own process; we want the host application that spawned us.
        if *pid == current_pid {
            continue;
        }
        // Reaching the desktop shell means no ancestor owns a window (e.g. a terminal hosted by
        // another process); matching it would treat every Explorer window as the origin.
        if process_map
            .get(pid)
            .is_some_and(|(_, exe)| is_shell_process(exe))
        {
            break;
        }
        if let Some(win) = best_window_for_pid(*pid, &visible_windows) {
            let app_name = process_map
                .get(pid)
                .map(|(_, exe)| clean_exe_name(exe))
                .filter(|name| !name.is_empty())
                .or_else(|| Some(win.title.clone()));

            return OriginInfo {
                pid: Some(*pid),
                hwnd: Some(win.hwnd),
                app_name,
                source_label,
            };
        }
    }

    // Fallback: record immediate parent PID/exe even if no visible GUI window was found.
    let parent_pid = ancestors.get(1).copied();
    let app_name = parent_pid
        .and_then(|pid| process_map.get(&pid))
        .map(|(_, exe)| clean_exe_name(exe));

    OriginInfo {
        pid: parent_pid,
        hwnd: None,
        app_name,
        source_label,
    }
}

/// Check whether the originating app currently holds foreground focus.
pub fn is_origin_focused(origin: &OriginInfo) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_null() {
        return false;
    }

    if origin.hwnd == Some(fg as isize) {
        return true;
    }

    if let Some(origin_pid) = origin.pid {
        let mut fg_pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(fg, &mut fg_pid) };
        if fg_pid != 0 && fg_pid == origin_pid {
            return true;
        }
    }

    false
}

/// Query whether Windows is currently in an exclusive fullscreen DirectX session.
pub fn query_fullscreen_state() -> FullscreenState {
    let mut state: QUERY_USER_NOTIFICATION_STATE = 0;
    let hr = unsafe { SHQueryUserNotificationState(&mut state) };
    if hr >= 0 && state == QUNS_RUNNING_D3D_FULL_SCREEN {
        FullscreenState::ExclusiveFullscreen
    } else {
        FullscreenState::Normal
    }
}

/// Bring the originating application window to the foreground, restoring it if minimized.
pub fn focus_origin_window(origin: &OriginInfo) -> bool {
    resolve_live_hwnd(origin).is_some_and(focus_window)
}

/// Last window of another process that was in the foreground.
static PREVIOUS_FOREGROUND: AtomicIsize = AtomicIsize::new(0);

/// Remember which app the user is working in, for [`return_focus_from`].
///
/// Must be called from a thread that pumps messages, and stays active until the process exits.
pub fn track_foreground_window() {
    unsafe extern "system" fn on_foreground_change(
        _hook: HWINEVENTHOOK,
        _event: u32,
        hwnd: HWND,
        _object: i32,
        _child: i32,
        _thread: u32,
        _time: u32,
    ) {
        if !hwnd.is_null() {
            PREVIOUS_FOREGROUND.store(hwnd as isize, Ordering::Relaxed);
        }
    }

    unsafe {
        PREVIOUS_FOREGROUND.store(GetForegroundWindow() as isize, Ordering::Relaxed);
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            null_mut(),
            Some(on_foreground_change),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
    }
}

/// If our window `hwnd` has focus, give it back to the app the user was in before.
pub fn return_focus_from(hwnd: isize) {
    let previous = PREVIOUS_FOREGROUND.load(Ordering::Relaxed);
    let raw = previous as HWND;
    unsafe {
        if GetForegroundWindow() as isize == hwnd
            // A window the user minimized in the meantime must stay that way.
            && IsWindowVisible(raw) != 0
            && IsIconic(raw) == 0
        {
            focus_window(previous);
        }
    }
}

fn focus_window(hwnd: isize) -> bool {
    let hwnd = hwnd as HWND;

    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }

        if SetForegroundWindow(hwnd) != 0 {
            return true;
        }

        // Windows restricts SetForegroundWindow when another process owns focus.
        // Temporarily attaching thread input lets an interactive user click on our
        // overlay hand focus cleanly to the originating app window.
        let fg = GetForegroundWindow();
        let fg_tid = if !fg.is_null() {
            GetWindowThreadProcessId(fg, null_mut())
        } else {
            0
        };
        let cur_tid = GetCurrentThreadId();
        let attached =
            fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0;

        BringWindowToTop(hwnd);
        let focused = SetForegroundWindow(hwnd) != 0;

        if attached {
            AttachThreadInput(cur_tid, fg_tid, 0);
        }

        focused
    }
}

/// Play a system notification sound as fallback during exclusive fullscreen sessions.
pub fn play_fallback_sound() {
    unsafe {
        MessageBeep(MB_ICONINFORMATION);
    }
}

/// Return the primary monitor's usable work area (excluding taskbar) in physical pixels.
pub fn primary_work_area() -> RECT {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) != 0 {
            info.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        }
    }
}

/// Compute top-left `(x, y)` coordinates in physical pixels to anchor a rectangle
/// inside `work_area` at the chosen screen corner, `stack_offset` pixels away from the
/// corner's horizontal edge so several cards can be stacked.
pub fn compute_corner_position(
    work_area: RECT,
    corner: Corner,
    width: i32,
    height: i32,
    margin: i32,
    stack_offset: i32,
) -> (i32, i32) {
    let x = match corner {
        Corner::TopRight | Corner::BottomRight => work_area.right - width - margin,
        Corner::TopLeft | Corner::BottomLeft => work_area.left + margin,
    };
    let y = match corner {
        Corner::TopRight | Corner::TopLeft => work_area.top + margin + stack_offset,
        Corner::BottomRight | Corner::BottomLeft => {
            work_area.bottom - height - margin - stack_offset
        }
    };
    (x.max(work_area.left), y.max(work_area.top))
}

/// Turn a native window into a topmost tool overlay (no taskbar button) without activating it.
pub fn configure_overlay_window(hwnd: isize) -> Result<(), String> {
    let raw = hwnd as HWND;
    if raw.is_null() {
        return Err("null HWND".to_string());
    }

    unsafe {
        let ex_style = GetWindowLongPtrW(raw, GWL_EXSTYLE);
        let new_ex_style = (ex_style | WS_EX_TOPMOST as isize | WS_EX_TOOLWINDOW as isize)
            & !(WS_EX_APPWINDOW as isize);
        SetWindowLongPtrW(raw, GWL_EXSTYLE, new_ex_style);

        let ok = SetWindowPos(
            raw,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        if ok == 0 {
            return Err(format!(
                "SetWindowPos failed for overlay window: {}",
                io::Error::last_os_error()
            ));
        }
    }

    Ok(())
}

/// Scale factor (1.0 = 96 DPI) of the monitor currently hosting `hwnd`.
pub fn window_scale(hwnd: isize) -> f32 {
    match unsafe { GetDpiForWindow(hwnd as HWND) } {
        0 => 1.0,
        dpi => dpi as f32 / 96.0,
    }
}

/// Show an overlay window with its visible area at `position` and `size`, in physical pixels,
/// keeping it topmost and never activating it.
pub fn place_overlay_window(hwnd: isize, position: (i32, i32), size: (i32, i32)) {
    let raw = hwnd as HWND;
    unsafe {
        // The native frame is invisible but still counts towards the window's outer size.
        let mut window: RECT = zeroed();
        GetWindowRect(raw, &mut window);
        let mut client: RECT = zeroed();
        GetClientRect(raw, &mut client);
        let mut client_origin = POINT { x: 0, y: 0 };
        ClientToScreen(raw, &mut client_origin);
        SetWindowPos(
            raw,
            HWND_TOPMOST,
            position.0 - (client_origin.x - window.left),
            position.1 - (client_origin.y - window.top),
            size.0 + (window.right - window.left) - client.right,
            size.1 + (window.bottom - window.top) - client.bottom,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
    }
}

/// Hide an overlay window without closing it.
pub fn hide_overlay_window(hwnd: isize) {
    unsafe { ShowWindow(hwnd as HWND, SW_HIDE) };
}

/// Handle of the window currently under the mouse pointer, or 0.
pub fn window_under_pointer() -> isize {
    unsafe {
        let mut pointer = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pointer) == 0 {
            return 0;
        }
        WindowFromPoint(pointer) as isize
    }
}

/// Named mutex proving this process is the only daemon for a given pipe. Released on drop.
pub struct SingleInstance {
    handle: HANDLE,
}

impl SingleInstance {
    /// Returns `Ok(None)` when another process already holds the instance called `name`.
    pub fn acquire(name: &str) -> io::Result<Option<Self>> {
        let wide = to_wide(name);
        unsafe {
            let handle = CreateMutexW(null(), 0, wide.as_ptr());
            let last_error = GetLastError();
            if handle.is_null() {
                // Held by a copy running with different privileges, such as the UIAccess one.
                if last_error == ERROR_ACCESS_DENIED {
                    return Ok(None);
                }
                return Err(io::Error::from_raw_os_error(last_error as i32));
            }
            if last_error == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return Ok(None);
            }
            Ok(Some(Self { handle }))
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

/// Start `exe` without arguments as a background process independent from this one.
///
/// Uses `CreateProcessW` directly because `std::process::Command` always lets the child inherit
/// handles. `clink mcp` receives its stdio pipes as inheritable handles, and a resident child
/// holding them would keep the MCP host waiting for EOF forever.
pub fn spawn_detached(exe: &Path) -> io::Result<()> {
    let application = path_to_wide(exe);
    let mut command_line = to_wide(&format!("\"{}\"", exe.display()));
    // Never pin the agent's project directory for the new process's whole lifetime.
    let directory = exe.parent().map(path_to_wide);

    let mut create = |flags: u32| unsafe {
        let mut startup: STARTUPINFOW = zeroed();
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        let mut process: PROCESS_INFORMATION = zeroed();
        let created = CreateProcessW(
            application.as_ptr(),
            command_line.as_mut_ptr(),
            null(),
            null(),
            0,
            flags,
            null(),
            directory.as_ref().map_or(null(), |dir| dir.as_ptr()),
            &startup,
            &mut process,
        );
        if created == 0 {
            return Err(io::Error::last_os_error());
        }
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
        Ok(())
    };

    // Leave the MCP host's job object, if it has one, so the process outlives the session. Jobs
    // that forbid breakaway reject the flag.
    create(DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB).or_else(|_| create(DETACHED_PROCESS))
}

/// Copy of `clink.exe` whose manifest requests UIAccess, created by the installer on demand.
pub const UI_ACCESS_EXE: &str = "clink-overlay.exe";

/// Start the UIAccess copy installed next to this executable, if there is one.
///
/// Windows refuses to create UIAccess processes through `CreateProcess`, which is how MCP hosts
/// and [`spawn_detached`] start programs, so `clink.exe` stays a regular executable and hands the
/// daemon role over through the shell. Returns false when the caller has to run the daemon itself.
pub fn launch_ui_access_copy() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let copy = exe.with_file_name(UI_ACCESS_EXE);
    if copy == exe || !copy.is_file() {
        return false;
    }
    let file = path_to_wide(&copy);
    unsafe {
        let mut info: SHELLEXECUTEINFOW = zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        info.lpFile = file.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        ShellExecuteExW(&mut info) != 0
    }
}

/// Open a text file in the user's associated editor, falling back to Notepad.
pub fn open_text_file(path: &Path) -> io::Result<()> {
    // ShellExecuteW reports success with any value greater than 32.
    const SHELL_EXECUTE_SUCCESS: isize = 32;

    let verb = to_wide("open");
    let file = path_to_wide(path);
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize > SHELL_EXECUTE_SUCCESS {
        return Ok(());
    }
    std::process::Command::new("notepad.exe")
        .arg(path)
        .spawn()
        .map(|_| ())
}

/// Encode a string as null-terminated UTF-16 for Win32 calls.
pub(crate) fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

fn path_to_wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn resolve_live_hwnd(origin: &OriginInfo) -> Option<isize> {
    if let Some(hwnd) = origin.hwnd
        && unsafe { IsWindow(hwnd as HWND) } != 0
    {
        return Some(hwnd);
    }
    let pid = origin.pid?;
    let windows = enumerate_top_level_windows();
    best_window_for_pid(pid, &windows).map(|w| w.hwnd)
}

fn snapshot_processes() -> HashMap<u32, (u32, String)> {
    let mut map = HashMap::new();
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
        return map;
    }

    let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

    if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
        loop {
            let exe = wide_null_terminated_to_string(&entry.szExeFile);
            map.insert(entry.th32ProcessID, (entry.th32ParentProcessID, exe));
            if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }

    unsafe { CloseHandle(snapshot) };
    map
}

fn walk_ancestors(start_pid: u32, process_map: &HashMap<u32, (u32, String)>) -> Vec<u32> {
    let mut chain = Vec::new();
    let mut seen = HashSet::new();
    let mut current = start_pid;

    for _ in 0..MAX_ANCESTOR_DEPTH {
        if current == 0 || !seen.insert(current) {
            break;
        }
        chain.push(current);
        let Some(&(parent_pid, _)) = process_map.get(&current) else {
            break;
        };
        current = parent_pid;
    }

    chain
}

fn enumerate_top_level_windows() -> Vec<VisibleWindow> {
    let mut windows = Vec::<VisibleWindow>::new();

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            if !GetWindow(hwnd, GW_OWNER).is_null() {
                return 1;
            }

            let title_len = GetWindowTextLengthW(hwnd);
            if title_len <= 0 {
                return 1;
            }

            let mut rect: RECT = zeroed();
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return 1;
            }
            let w = (rect.right - rect.left) as i64;
            let h = (rect.bottom - rect.top) as i64;
            if w <= 1 || h <= 1 {
                return 1;
            }

            let mut buf = vec![0u16; (title_len + 1) as usize];
            let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            let title = if copied > 0 {
                OsString::from_wide(&buf[..copied as usize])
                    .to_string_lossy()
                    .into_owned()
            } else {
                String::new()
            };

            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == 0 {
                return 1;
            }

            let list = &mut *(lparam as *mut Vec<VisibleWindow>);
            list.push(VisibleWindow {
                hwnd: hwnd as isize,
                pid,
                title,
                area: w * h,
            });
            1
        }
    }

    unsafe {
        EnumWindows(
            Some(enum_proc),
            (&mut windows as *mut Vec<VisibleWindow>) as LPARAM,
        );
    }

    windows
}

fn best_window_for_pid(pid: u32, windows: &[VisibleWindow]) -> Option<&VisibleWindow> {
    windows
        .iter()
        .filter(|w| w.pid == pid)
        .max_by_key(|w| w.area)
}

fn wide_null_terminated_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..end])
        .to_string_lossy()
        .into_owned()
}

fn clean_exe_name(exe: &str) -> String {
    exe.strip_suffix(".exe")
        .or_else(|| exe.strip_suffix(".EXE"))
        .unwrap_or(exe)
        .to_string()
}

fn is_shell_process(exe: &str) -> bool {
    SHELL_PROCESSES
        .iter()
        .any(|shell| clean_exe_name(exe).eq_ignore_ascii_case(shell))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corner_positions_anchor_inside_work_area() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(
            compute_corner_position(area, Corner::TopRight, 380, 220, 16, 0),
            (1524, 16)
        );
        assert_eq!(
            compute_corner_position(area, Corner::TopLeft, 380, 220, 16, 0),
            (16, 16)
        );
        assert_eq!(
            compute_corner_position(area, Corner::BottomRight, 380, 220, 16, 0),
            (1524, 804)
        );
        assert_eq!(
            compute_corner_position(area, Corner::BottomLeft, 380, 220, 16, 0),
            (16, 804)
        );
    }

    #[test]
    fn ancestor_walk_stops_on_cycle() {
        let mut map = HashMap::new();
        map.insert(10, (20, "child.exe".into()));
        map.insert(20, (10, "parent.exe".into()));
        assert_eq!(walk_ancestors(10, &map), vec![10, 20]);
    }

    #[test]
    fn clean_exe_name_strips_extension() {
        assert_eq!(clean_exe_name("WindowsTerminal.exe"), "WindowsTerminal");
        assert_eq!(clean_exe_name("T3Code.EXE"), "T3Code");
        assert_eq!(clean_exe_name("clink"), "clink");
    }

    #[test]
    fn live_windows_queries_do_not_panic() {
        let work = primary_work_area();
        assert!(work.right > work.left);
        assert!(work.bottom > work.top);
        let _state = query_fullscreen_state();
        let origin = detect_origin();
        let _focused = is_origin_focused(&origin);
    }

    #[test]
    fn stacked_cards_grow_away_from_the_corner() {
        let area = RECT {
            left: 0,
            top: 40,
            right: 1920,
            bottom: 1080,
        };
        assert_eq!(
            compute_corner_position(area, Corner::TopRight, 380, 220, 16, 232),
            (1524, 288)
        );
        assert_eq!(
            compute_corner_position(area, Corner::BottomLeft, 380, 220, 16, 232),
            (16, 612)
        );
    }

    #[test]
    fn desktop_shell_is_never_an_origin() {
        assert!(is_shell_process("explorer.exe"));
        assert!(is_shell_process("Explorer.EXE"));
        assert!(!is_shell_process("WindowsTerminal.exe"));
    }

    #[test]
    fn single_instance_is_exclusive_until_released() {
        let name = format!(r"Local\clink-test-{}", uuid::Uuid::new_v4());
        let first = SingleInstance::acquire(&name).unwrap();
        assert!(first.is_some());
        assert!(SingleInstance::acquire(&name).unwrap().is_none());
        drop(first);
        assert!(SingleInstance::acquire(&name).unwrap().is_some());
    }
}
