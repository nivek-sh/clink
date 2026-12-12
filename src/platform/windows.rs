use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStringExt;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId,
};
use windows_sys::Win32::UI::Shell::{
    QUNS_RUNNING_D3D_FULL_SCREEN, QUERY_USER_NOTIFICATION_STATE, SHQueryUserNotificationState,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetForegroundWindow, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, HWND_TOPMOST, IsIconic, IsWindow, IsWindowVisible,
    MB_ICONINFORMATION, SW_HIDE, SW_RESTORE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

use super::FullscreenState;
use crate::config::Corner;
use crate::protocol::OriginInfo;

const MAX_ANCESTOR_DEPTH: usize = 24;
const DEFAULT_MARGIN_PX: i32 = 16;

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

    if let Some(origin_hwnd) = origin.hwnd {
        if fg as isize == origin_hwnd {
            return true;
        }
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
    let target_hwnd = resolve_live_hwnd(origin);
    let Some(hwnd_int) = target_hwnd else {
        return false;
    };
    let hwnd = hwnd_int as HWND;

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
        let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0;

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
/// inside `work_area` at the chosen screen corner.
pub fn compute_corner_position(
    work_area: RECT,
    corner: Corner,
    width: i32,
    height: i32,
    margin: i32,
) -> (i32, i32) {
    let x = match corner {
        Corner::TopRight | Corner::BottomRight => work_area.right - width - margin,
        Corner::TopLeft | Corner::BottomLeft => work_area.left + margin,
    };
    let y = match corner {
        Corner::TopRight | Corner::TopLeft => work_area.top + margin,
        Corner::BottomRight | Corner::BottomLeft => work_area.bottom - height - margin,
    };
    (x.max(work_area.left), y.max(work_area.top))
}

/// Configure a native Win32 window handle as a topmost tool overlay that appears
/// at the chosen corner without stealing focus from the active application.
pub fn configure_overlay_window(
    hwnd: isize,
    corner: Corner,
    width: i32,
    height: i32,
) -> Result<(), String> {
    let raw = hwnd as HWND;
    if raw.is_null() {
        return Err("null HWND".to_string());
    }

    let work_area = primary_work_area();
    let (x, y) = compute_corner_position(work_area, corner, width, height, DEFAULT_MARGIN_PX);

    unsafe {
        let ex_style = GetWindowLongPtrW(raw, GWL_EXSTYLE);
        let new_ex_style = (ex_style | WS_EX_TOPMOST as isize | WS_EX_TOOLWINDOW as isize)
            & !(WS_EX_APPWINDOW as isize);
        SetWindowLongPtrW(raw, GWL_EXSTYLE, new_ex_style);

        let ok = SetWindowPos(
            raw,
            HWND_TOPMOST,
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
        );
        if ok == 0 {
            return Err("SetWindowPos failed for overlay window".to_string());
        }
    }

    Ok(())
}

/// Re-assert topmost z-order without stealing focus or moving/resizing the window.
pub fn ensure_topmost_no_activate(hwnd: isize) {
    let raw = hwnd as HWND;
    if raw.is_null() {
        return;
    }
    unsafe {
        SetWindowPos(
            raw,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// Show or hide the overlay window without stealing focus when showing.
pub fn set_overlay_visible(hwnd: isize, visible: bool) {
    let raw = hwnd as HWND;
    if raw.is_null() {
        return;
    }
    unsafe {
        ShowWindow(raw, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
}

fn resolve_live_hwnd(origin: &OriginInfo) -> Option<isize> {
    if let Some(hwnd) = origin.hwnd {
        if unsafe { IsWindow(hwnd as HWND) } != 0 {
            return Some(hwnd);
        }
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
        EnumWindows(Some(enum_proc), (&mut windows as *mut Vec<VisibleWindow>) as LPARAM);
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
            compute_corner_position(area, Corner::TopRight, 380, 220, 16),
            (1524, 16)
        );
        assert_eq!(
            compute_corner_position(area, Corner::TopLeft, 380, 220, 16),
            (16, 16)
        );
        assert_eq!(
            compute_corner_position(area, Corner::BottomRight, 380, 220, 16),
            (1524, 804)
        );
        assert_eq!(
            compute_corner_position(area, Corner::BottomLeft, 380, 220, 16),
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
}
