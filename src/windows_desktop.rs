use crate::model::{MonitorInfo, MonitorTarget, TaskbarStyle};
use anyhow::{anyhow, Result};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::Once;
use windows::core::{s, w, BOOL, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetLastInputInfo, LASTINPUTINFO, VK_LBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows, FindWindowExW, FindWindowW,
    GetClassNameW, GetCursorPos, GetDesktopWindow, GetForegroundWindow, GetParent,
    GetSystemMetrics, GetWindow, GetWindowLongW, GetWindowRect, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, RegisterClassW, SendMessageTimeoutW, SetParent, SetWindowLongW,
    SetWindowPos, ShowWindow, GWL_EXSTYLE, GWL_STYLE, GW_HWNDPREV, HWND_TOP, HWND_TOPMOST,
    SMTO_NORMAL, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
    SM_REMOTESESSION, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_SHOW, WINDOW_EX_STYLE, WNDCLASSW,
    WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    WS_VISIBLE,
};

static REGISTER_CLASS: Once = Once::new();
const HOST_CLASS_NAME: PCWSTR = w!("DlwDesktopHostWindow");
const MONITORINFOF_PRIMARY_FLAG: u32 = 1;

pub fn primary_screen_size() -> (i32, i32) {
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN).max(640);
        let h = GetSystemMetrics(SM_CYSCREEN).max(480);
        (w, h)
    }
}

pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    let ptr = &mut monitors as *mut Vec<MonitorInfo>;

    unsafe extern "system" fn enum_mon_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        unsafe {
            let list = &mut *(lparam.0 as *mut Vec<MonitorInfo>);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut info).as_bool() {
                let r = info.rcMonitor;
                let idx = list.len();
                list.push(MonitorInfo {
                    index: idx,
                    x: r.left,
                    y: r.top,
                    width: (r.right - r.left).max(1),
                    height: (r.bottom - r.top).max(1),
                    is_primary: (info.dwFlags & MONITORINFOF_PRIMARY_FLAG) != 0,
                });
            }
            BOOL(1)
        }
    }

    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(enum_mon_proc), LPARAM(ptr as isize));
    }

    if monitors.is_empty() {
        let (w, h) = primary_screen_size();
        monitors.push(MonitorInfo {
            index: 0,
            x: 0,
            y: 0,
            width: w,
            height: h,
            is_primary: true,
        });
    }

    monitors
}

pub fn resolve_target_rect(target: MonitorTarget) -> (i32, i32, i32, i32) {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(640);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(480);

        match target {
            MonitorTarget::SpanAll => (0, 0, vw, vh),
            MonitorTarget::Primary | MonitorTarget::Duplicate | MonitorTarget::Independent => {
                let monitors = enumerate_monitors();
                if let Some(m) = monitors.iter().find(|m| m.is_primary).or(monitors.first()) {
                    (m.x - vx, m.y - vy, m.width, m.height)
                } else {
                    let (w, h) = primary_screen_size();
                    (0, 0, w, h)
                }
            }
            MonitorTarget::Display(idx) => {
                let monitors = enumerate_monitors();
                if let Some(m) = monitors.get(idx).or_else(|| monitors.first()) {
                    (m.x - vx, m.y - vy, m.width, m.height)
                } else {
                    let (w, h) = primary_screen_size();
                    (0, 0, w, h)
                }
            }
        }
    }
}

pub fn normalized_cursor_pos() -> (f32, f32) {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1) as f32;
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) as f32;
            let nx = ((pt.x - vx) as f32 / vw).clamp(0.0, 1.0);
            let ny = ((pt.y - vy) as f32 / vh).clamp(0.0, 1.0);
            return (nx, ny);
        }
        (0.5, 0.5)
    }
}

/// Returns true if the Windows desktop itself (Progman/WorkerW) currently has focus.
pub fn is_desktop_focused() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let mut buf = [0u16; 64];
        let len = GetClassNameW(fg, &mut buf);
        if len > 0 {
            let name = String::from_utf16_lossy(&buf[..len as usize]);
            return matches!(name.as_str(), "Progman" | "WorkerW");
        }
        false
    }
}

/// Returns true if left mouse button is currently pressed while desktop is focused.
pub fn is_desktop_left_click_down() -> bool {
    if !is_desktop_focused() {
        return false;
    }
    unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 }
}

/// Polls printable A-Z / 0-9 / Space key press while desktop is focused.
pub fn poll_desktop_key() -> Option<char> {
    if !is_desktop_focused() {
        return None;
    }
    unsafe {
        for vk in 0x30i32..=0x5A {
            if (GetAsyncKeyState(vk) as u16 & 0x0001) != 0 {
                if let Some(c) = char::from_u32(vk as u32) {
                    return Some(c);
                }
            }
        }
        if (GetAsyncKeyState(0x20) as u16 & 0x0001) != 0 {
            return Some(' ');
        }
    }
    None
}

pub fn is_on_battery() -> bool {
    unsafe {
        let mut status = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut status).is_ok() {
            return status.ACLineStatus == 0;
        }
        false
    }
}

pub fn is_battery_or_power_saver() -> bool {
    unsafe {
        let mut status = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut status).is_ok() {
            return status.ACLineStatus == 0 || status.SystemStatusFlag == 1;
        }
        false
    }
}

pub fn is_workstation_locked() -> bool {
    // Only treat as locked if OpenInputDesktop fails (actual Winlogon / secure desktop),
    // NOT merely when GetForegroundWindow() is momentarily null during Alt-Tab or closing apps.
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, OpenInputDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS,
    };
    unsafe {
        match OpenInputDesktop(
            DESKTOP_CONTROL_FLAGS(0),
            false,
            DESKTOP_ACCESS_FLAGS(0x0001),
        ) {
            Ok(hdesk) => {
                let _ = CloseDesktop(hdesk);
                false
            }
            Err(_) => true,
        }
    }
}

pub fn is_remote_session() -> bool {
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

/// Returns seconds since the user's last mouse or keyboard input.
pub fn idle_duration_secs() -> u32 {
    unsafe {
        let mut lii = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if GetLastInputInfo(&mut lii).as_bool() {
            let now = GetTickCount();
            return now.wrapping_sub(lii.dwTime) / 1000;
        }
        0
    }
}

/// Returns true if any process matching `rules` (case-insensitive exe name) is currently running.
pub fn is_any_pause_app_running(rules: &[String]) -> bool {
    if rules.is_empty() {
        return false;
    }
    let lower_rules: Vec<String> = rules
        .iter()
        .map(|r| r.trim().to_lowercase())
        .filter(|r| !r.is_empty())
        .collect();
    if lower_rules.is_empty() {
        return false;
    }

    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        let mut matched = false;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..end]).to_lowercase();
                if lower_rules.iter().any(|r| exe == *r) {
                    matched = true;
                    break;
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        matched
    }
}

#[derive(Debug, Clone, Copy)]
enum DesktopHostTarget {
    /// Windows 11 24H2/25H2/26H2+ Raised Desktop: SHELLDLL_DefView and WorkerW are both
    /// direct children of Progman. Host window must be parented directly to Progman and
    /// Z-ordered right below SHELLDLL_DefView (and above child WorkerW) so Explorer
    /// refreshes never cover or hide it.
    RaisedProgman {
        progman: HWND,
        defview: HWND,
        child_workerw: Option<HWND>,
    },
    /// Classic Windows 10 / Windows 11 21H2-23H2: top-level sibling WorkerW behind DefView.
    ClassicWorkerW(HWND),
}

fn resolve_desktop_host_target(spawn_if_needed: bool) -> Result<DesktopHostTarget> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), None)
            .map_err(|e| anyhow!("Failed to find Progman window: {e}"))?;

        if spawn_if_needed {
            let mut _result: usize = 0;
            let _ = SendMessageTimeoutW(
                progman,
                0x052C,
                WPARAM(0xD),
                LPARAM(0x1),
                SMTO_NORMAL,
                1000,
                Some(&mut _result),
            );
            let _ = SendMessageTimeoutW(
                progman,
                0x052C,
                WPARAM(0),
                LPARAM(0),
                SMTO_NORMAL,
                1000,
                Some(&mut _result),
            );
        }

        // 1. Detect Windows 11 24H2/25H2/26H2+ Raised Desktop layout first:
        //    SHELLDLL_DefView AND WorkerW are both direct children of Progman.
        if let Ok(defview) = FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None) {
            if !defview.0.is_null() {
                let child_workerw = FindWindowExW(Some(progman), None, w!("WorkerW"), None)
                    .ok()
                    .filter(|w| !w.0.is_null());
                if child_workerw.is_some() {
                    return Ok(DesktopHostTarget::RaisedProgman {
                        progman,
                        defview,
                        child_workerw,
                    });
                }
            }
        }

        // 2. Classic Windows 10 / Windows 11 21H2-23H2: top-level WorkerW sibling behind DefView
        let mut workerw = HWND::default();
        let workerw_ptr = &mut workerw as *mut HWND;

        extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            unsafe {
                if let Ok(defview) = FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), None)
                {
                    if !defview.0.is_null() {
                        if let Ok(w) = FindWindowExW(None, Some(hwnd), w!("WorkerW"), None) {
                            if !w.0.is_null() {
                                *(lparam.0 as *mut HWND) = w;
                                return BOOL(0);
                            }
                        }
                    }
                }
                BOOL(1)
            }
        }

        let _ = EnumWindows(Some(enum_windows_proc), LPARAM(workerw_ptr as isize));

        if !workerw.0.is_null() {
            return Ok(DesktopHostTarget::ClassicWorkerW(workerw));
        }

        // 3. Fallback: if DefView is still a child of Progman without a sibling WorkerW,
        //    use RaisedProgman placement so icons stay above the wallpaper.
        if let Ok(defview) = FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None) {
            if !defview.0.is_null() {
                return Ok(DesktopHostTarget::RaisedProgman {
                    progman,
                    defview,
                    child_workerw: None,
                });
            }
        }

        Ok(DesktopHostTarget::ClassicWorkerW(progman))
    }
}

pub fn find_or_spawn_workerw() -> Result<HWND> {
    match resolve_desktop_host_target(true)? {
        DesktopHostTarget::RaisedProgman { progman, .. } => Ok(progman),
        DesktopHostTarget::ClassicWorkerW(workerw) => Ok(workerw),
    }
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn ensure_host_class_registered() {
    REGISTER_CLASS.call_once(|| unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(host_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: HOST_CLASS_NAME,
            ..Default::default()
        };
        RegisterClassW(&wc);
    });
}

pub fn create_raw_host_window(
    title: &str,
    target: MonitorTarget,
) -> Result<(HWND, i32, i32, i32, i32)> {
    ensure_host_class_registered();
    let (x, y, width, height) = resolve_target_rect(target);

    let title_wide: Vec<u16> = OsStr::new(title)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            HOST_CLASS_NAME,
            PCWSTR(title_wide.as_ptr()),
            WS_POPUP | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
        .map_err(|e| anyhow!("CreateWindowExW failed: {e}"))?;

        Ok((hwnd, x, y, width, height))
    }
}

/// Creates a topmost borderless window spanning the entire virtual desktop for Screensaver Mode.
pub fn create_screensaver_overlay(title: &str) -> Result<(HWND, i32, i32)> {
    ensure_host_class_registered();
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(640),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(480),
        )
    };
    let title_wide: Vec<u16> = OsStr::new(title)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST,
            HOST_CLASS_NAME,
            PCWSTR(title_wide.as_ptr()),
            WS_POPUP | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
        .map_err(|e| anyhow!("Screensaver CreateWindowExW failed: {e}"))?;

        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            vx,
            vy,
            vw,
            vh,
            SWP_SHOWWINDOW,
        );
        let _ = ShowWindow(hwnd, SW_SHOW);
        Ok((hwnd, vw, vh))
    }
}

fn apply_desktop_target(
    hwnd: HWND,
    target: DesktopHostTarget,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) {
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let new_style = (style & !WS_POPUP.0)
            | WS_CHILD.0
            | WS_VISIBLE.0
            | WS_CLIPSIBLINGS.0
            | WS_CLIPCHILDREN.0;
        let _ = SetWindowLongW(hwnd, GWL_STYLE, new_style as i32);

        match target {
            DesktopHostTarget::RaisedProgman {
                progman,
                defview,
                child_workerw,
            } => {
                if GetParent(hwnd).unwrap_or_default() != progman {
                    let _ = SetParent(hwnd, Some(progman));
                }
                // Place directly behind SHELLDLL_DefView (icons on top) and in front of
                // Explorer's static wallpaper WorkerW.
                let _ = SetWindowPos(
                    hwnd,
                    Some(defview),
                    x,
                    y,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                );
                if let Some(cw) = child_workerw {
                    if cw != hwnd {
                        let _ = SetWindowPos(
                            cw,
                            Some(hwnd),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
            }
            DesktopHostTarget::ClassicWorkerW(workerw) => {
                if GetParent(hwnd).unwrap_or_default() != workerw {
                    let _ = SetParent(hwnd, Some(workerw));
                }
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOP),
                    x,
                    y,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                );
            }
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
}

/// Self-healing desktop watchdog: verifies `hwnd` is still visibly attached and correctly
/// Z-ordered behind desktop icons on both Classic WorkerW (Win10/Win11 23H2) and Raised
/// Progman (Win11 24H2/25H2/26H2+). Re-attaches automatically if Explorer refreshes or resets.
pub fn ensure_desktop_host_attached(hwnd: HWND, target: MonitorTarget) -> bool {
    unsafe {
        let cur_parent = GetParent(hwnd).unwrap_or_default();
        let parent_ok = !cur_parent.0.is_null()
            && IsWindow(Some(cur_parent)).as_bool()
            && IsWindowVisible(cur_parent).as_bool();
        let host_vis = IsWindowVisible(hwnd).as_bool();

        if let Ok(active_target) = resolve_desktop_host_target(false) {
            let healthy = match active_target {
                DesktopHostTarget::RaisedProgman {
                    progman, defview, ..
                } => {
                    let prev = GetWindow(hwnd, GW_HWNDPREV).unwrap_or_default();
                    parent_ok && host_vis && cur_parent == progman && prev == defview
                }
                DesktopHostTarget::ClassicWorkerW(workerw) => {
                    parent_ok && host_vis && cur_parent == workerw
                }
            };
            if healthy {
                return false;
            }
        }

        let (x, y, w, h) = resolve_target_rect(target);
        if attach_window_to_desktop(hwnd, x, y, w, h).is_ok() {
            return true;
        }
        false
    }
}

pub fn attach_window_to_desktop(
    hwnd: HWND,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Result<()> {
    let target = resolve_desktop_host_target(true)?;
    apply_desktop_target(hwnd, target, x, y, width, height);
    Ok(())
}

pub fn create_desktop_host_window(
    title: &str,
    target: MonitorTarget,
) -> Result<(HWND, i32, i32)> {
    let (hwnd, x, y, width, height) = create_raw_host_window(title, target)?;
    attach_window_to_desktop(hwnd, x, y, width, height)?;
    Ok((hwnd, width, height))
}

/// Re-queries monitor layout and repositions/resizes the WorkerW host window if needed.
/// Returns `(x, y, width, height)`.
pub fn resize_desktop_host_window(hwnd: HWND, target: MonitorTarget) -> (i32, i32, i32, i32) {
    let (x, y, width, height) = resolve_target_rect(target);
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            x,
            y,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
        );
    }
    (x, y, width, height)
}

/// Hints Windows to trim unused pages from this process's working set (e.g. when minimized to tray).
pub fn trim_process_memory() {
    use windows::Win32::System::Memory::{
        SetProcessWorkingSetSizeEx, SETPROCESSWORKINGSETSIZEEX_FLAGS,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let _ = SetProcessWorkingSetSizeEx(
            GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
            SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
        );
    }
}

pub fn destroy_host_window(hwnd: HWND) {
    unsafe {
        if !hwnd.0.is_null() {
            let _ = DestroyWindow(hwnd);
        }
    }
}

fn is_shell_window(hwnd: HWND) -> bool {
    unsafe {
        let mut class_buf = [0u16; 128];
        let len = GetClassNameW(hwnd, &mut class_buf);
        if len > 0 {
            let class_name = String::from_utf16_lossy(&class_buf[..len as usize]);
            return matches!(
                class_name.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "NotifyIconOverflowWindow"
                    | "Windows.UI.Core.CoreWindow"
                    | "XamlExplorerHostIslandWindow"
                    | "EdgeUiInputTopWndClass"
                    | "DummyDwmListenerWindow"
                    | "ForegroundStaging"
                    | "MultitaskingViewFrame"
                    | "DlwDesktopHostWindow"
            );
        }
        false
    }
}

pub fn is_foreground_fullscreen() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null()
            || !IsWindowVisible(fg).as_bool()
            || IsIconic(fg).as_bool()
            || fg == GetDesktopWindow()
            || is_shell_window(fg)
        {
            return false;
        }

        // Ignore normal maximized desktop apps (including custom-titlebar apps like Brave/Chrome/VS Code)
        // when checking for true fullscreen; maximized apps are controlled separately by `pause_on_maximized`.
        let style = GetWindowLongW(fg, GWL_STYLE) as u32;
        const WS_CAPTION_MASK: u32 = 0x00C0_0000;
        const WS_THICKFRAME_MASK: u32 = 0x0004_0000;
        if IsZoomed(fg).as_bool()
            && ((style & WS_CAPTION_MASK) == WS_CAPTION_MASK
                || (style & WS_THICKFRAME_MASK) == WS_THICKFRAME_MASK)
        {
            return false;
        }

        let mut win_rect = RECT::default();
        if GetWindowRect(fg, &mut win_rect).is_err() {
            return false;
        }

        // Ignore zero-area or tiny hidden helper windows
        let w = win_rect.right - win_rect.left;
        let h = win_rect.bottom - win_rect.top;
        if w < 300 || h < 200 {
            return false;
        }

        let monitor = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mon_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut mon_info).as_bool() {
            return false;
        }

        let m = mon_info.rcMonitor;
        let covers_width = w >= (m.right - m.left) - 2;
        let covers_height = h >= (m.bottom - m.top) - 2;
        let aligned = win_rect.left <= m.left + 2 && win_rect.top <= m.top + 2;

        covers_width && covers_height && aligned
    }
}

pub fn is_foreground_maximized() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null()
            || !IsWindowVisible(fg).as_bool()
            || IsIconic(fg).as_bool()
            || fg == GetDesktopWindow()
            || is_shell_window(fg)
        {
            return false;
        }
        IsZoomed(fg).as_bool()
    }
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    use std::sync::OnceLock;
    type DwmGetWindowAttributeFn =
        unsafe extern "system" fn(HWND, u32, *mut std::ffi::c_void, u32) -> i32;
    const DWMWA_CLOAKED: u32 = 14;
    static DWM_GET_ATTR: OnceLock<Option<DwmGetWindowAttributeFn>> = OnceLock::new();

    unsafe {
        let Some(get_attr) = *DWM_GET_ATTR.get_or_init(|| {
            let dwm = GetModuleHandleW(w!("dwmapi.dll")).ok()?;
            let proc = GetProcAddress(dwm, s!("DwmGetWindowAttribute"))?;
            Some(std::mem::transmute::<_, DwmGetWindowAttributeFn>(proc))
        }) else {
            return false;
        };
        let mut cloaked: u32 = 0;
        let hr = get_attr(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        hr == 0 && cloaked != 0
    }
}

/// Returns true if any visible, non-minimized, non-cloaked, non-tool top-level window
/// in Z-order on the same monitor as `host_hwnd` is maximized or covers >= 95% of that monitor.
pub fn is_host_monitor_covered(host_hwnd: HWND) -> bool {
    struct CoverCtx {
        host_hwnd: HWND,
        desktop_hwnd: HWND,
        host_mon: HMONITOR,
        mon_rect: RECT,
        mon_area: i64,
        covered: bool,
    }

    unsafe extern "system" fn enum_cover_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let ctx = &mut *(lparam.0 as *mut CoverCtx);
            if hwnd.0.is_null()
                || hwnd == ctx.host_hwnd
                || hwnd == ctx.desktop_hwnd
                || !IsWindowVisible(hwnd).as_bool()
                || IsIconic(hwnd).as_bool()
                || is_shell_window(hwnd)
            {
                return BOOL(1);
            }

            let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
                return BOOL(1);
            }

            if is_window_cloaked(hwnd) {
                return BOOL(1);
            }

            let win_mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if win_mon != ctx.host_mon {
                return BOOL(1);
            }

            if IsZoomed(hwnd).as_bool() {
                ctx.covered = true;
                return BOOL(0);
            }

            let mut win_rect = RECT::default();
            if GetWindowRect(hwnd, &mut win_rect).is_err() {
                return BOOL(1);
            }

            let m = ctx.mon_rect;
            let inter_w = (win_rect.right.min(m.right) - win_rect.left.max(m.left)).max(0) as i64;
            let inter_h = (win_rect.bottom.min(m.bottom) - win_rect.top.max(m.top)).max(0) as i64;
            let inter_area = inter_w * inter_h;

            if ctx.mon_area > 0 && inter_area * 100 >= ctx.mon_area * 95 {
                ctx.covered = true;
                return BOOL(0);
            }

            BOOL(1)
        }
    }

    unsafe {
        let host_mon = MonitorFromWindow(host_hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mon_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(host_mon, &mut mon_info).as_bool() {
            return false;
        }
        let m = mon_info.rcMonitor;
        let mon_area = ((m.right - m.left).max(0) as i64) * ((m.bottom - m.top).max(0) as i64);
        if mon_area <= 0 {
            return false;
        }

        let mut ctx = CoverCtx {
            host_hwnd,
            desktop_hwnd: GetDesktopWindow(),
            host_mon,
            mon_rect: m,
            mon_area,
            covered: false,
        };
        let _ = EnumWindows(Some(enum_cover_proc), LPARAM(&mut ctx as *mut _ as isize));
        ctx.covered
    }
}

/// Applies Clear / Blur / Acrylic / Default composition style to Windows Taskbars via SetWindowCompositionAttribute.
pub fn apply_taskbar_style(style: TaskbarStyle) {
    #[repr(C)]
    struct AccentPolicy {
        accent_state: u32,
        accent_flags: u32,
        gradient_color: u32,
        animation_id: u32,
    }

    #[repr(C)]
    struct WindowCompositionAttribData {
        attrib: u32,
        pv_data: *mut std::ffi::c_void,
        cb_data: usize,
    }

    type SetWcaFn = unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> BOOL;

    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else {
            return;
        };
        let Some(proc) = GetProcAddress(user32, s!("SetWindowCompositionAttribute")) else {
            return;
        };
        let set_wca: SetWcaFn = std::mem::transmute(proc);

        let mut policy = match style {
            TaskbarStyle::Default => AccentPolicy {
                accent_state: 0,
                accent_flags: 0,
                gradient_color: 0,
                animation_id: 0,
            },
            TaskbarStyle::Clear => AccentPolicy {
                accent_state: 2, // ACCENT_ENABLE_TRANSPARENTGRADIENT
                accent_flags: 2,
                gradient_color: 0x01000000,
                animation_id: 0,
            },
            TaskbarStyle::Blur => AccentPolicy {
                accent_state: 3, // ACCENT_ENABLE_BLURBEHIND
                accent_flags: 2,
                gradient_color: 0x00000000,
                animation_id: 0,
            },
            TaskbarStyle::Acrylic => AccentPolicy {
                accent_state: 4, // ACCENT_ENABLE_ACRYLICBLURBEHIND
                accent_flags: 2,
                gradient_color: 0x5509090B,
                animation_id: 0,
            },
        };

        let mut data = WindowCompositionAttribData {
            attrib: 19, // WCA_ACCENT_POLICY
            pv_data: &mut policy as *mut _ as *mut std::ffi::c_void,
            cb_data: std::mem::size_of::<AccentPolicy>(),
        };

        if let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), None) {
            if !tray.0.is_null() {
                let _ = set_wca(tray, &mut data);
            }
        }
        let mut prev = HWND::default();
        while let Ok(sec) = FindWindowExW(
            None,
            if prev.0.is_null() { None } else { Some(prev) },
            w!("Shell_SecondaryTrayWnd"),
            None,
        ) {
            if sec.0.is_null() {
                break;
            }
            let _ = set_wca(sec, &mut data);
            prev = sec;
        }
    }
}

pub fn set_windows_startup(enabled: bool) -> Result<()> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE_NAME: &str = "DLW";

    if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| anyhow!("Failed to resolve current executable path: {e}"))?;
        let exe_quoted = format!("\"{}\"", exe.to_string_lossy());
        let status = Command::new("reg")
            .args([
                "add",
                RUN_KEY,
                "/v",
                VALUE_NAME,
                "/t",
                "REG_SZ",
                "/d",
                &exe_quoted,
                "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map_err(|e| anyhow!("Failed to run reg.exe: {e}"))?;

        if !status.success() {
            return Err(anyhow!("Failed to enable Windows startup entry"));
        }
    } else {
        let _ = Command::new("reg")
            .args(["delete", RUN_KEY, "/v", VALUE_NAME, "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }

    Ok(())
}

pub fn reveal_in_explorer(source: &str) {
    if Path::new(source).exists() {
        let arg = format!("/select,\"{source}\"");
        let _ = Command::new("explorer.exe").raw_arg(arg).spawn();
    }
}

static MANAGER_HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn is_manager_hidden() -> bool {
    MANAGER_HIDDEN.load(std::sync::atomic::Ordering::Relaxed)
}

/// Opts DLW out of Windows 11 automatic background EcoQoS CPU downclocking when the
/// dashboard window is hidden to System Tray. On hybrid Intel/AMD CPUs, automatic EcoQoS
/// pins the live wallpaper engine onto heavily throttled E-cores, inflating Task Manager CPU%.
pub fn disable_background_eco_throttling() {
    use windows::Win32::System::Threading::{
        GetCurrentProcess, ProcessPowerThrottling, SetProcessInformation,
        PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_STATE,
    };
    unsafe {
        let mut state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        let _ = SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            &mut state as *mut _ as *const std::ffi::c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
    }
}

/// Hides the DLW dashboard window to the System Tray (removes it from Taskbar & Alt+Tab).
pub fn hide_manager_window() {
    use windows::Win32::Graphics::Gdi::ValidateRect;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, ShowWindow, SW_HIDE};
    MANAGER_HIDDEN.store(true, std::sync::atomic::Ordering::SeqCst);
    disable_background_eco_throttling();
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, w!("DLW - Desktop Live Wallpaper")) {
            if !hwnd.0.is_null() {
                let _ = ValidateRect(Some(hwnd), None);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}

/// Restores the hidden DLW dashboard window from the System Tray and brings it to front.
pub fn show_manager_window() {
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };
    MANAGER_HIDDEN.store(false, std::sync::atomic::Ordering::SeqCst);
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, w!("DLW - Desktop Live Wallpaper")) {
            if !hwnd.0.is_null() {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

/// Sets the native Windows static desktop wallpaper (persists on login / when DLW is closed).
pub fn set_windows_static_wallpaper(image_path: &Path) -> Result<()> {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_SETDESKWALLPAPER,
    };

    if !image_path.is_file() {
        return Err(anyhow!("Image file not found: {}", image_path.display()));
    }
    let abs = std::fs::canonicalize(image_path).unwrap_or_else(|_| image_path.to_path_buf());
    let cleaned = abs.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    let wide: Vec<u16> = OsStr::new(&cleaned)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            Some(wide.as_ptr() as *mut std::ffi::c_void),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
        .map_err(|e| anyhow!("SystemParametersInfoW(SPI_SETDESKWALLPAPER) failed: {e}"))?;
    }
    Ok(())
}

/// Sets the Windows 10/11 Lock Screen image using the official WinRT LockScreen API.
pub fn set_windows_lock_screen(image_path: &Path) -> Result<()> {
    if !image_path.is_file() {
        return Err(anyhow!("Image file not found: {}", image_path.display()));
    }
    let abs = std::fs::canonicalize(image_path).unwrap_or_else(|_| image_path.to_path_buf());
    let cleaned = abs
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .replace('\'', "''");

    let script = format!(
        r#"
$ErrorActionPreference = 'Stop'
[Windows.System.UserProfile.LockScreen, Windows.System.UserProfile, ContentType = WindowsRuntime] | Out-Null
[Windows.Storage.StorageFile, Windows.Storage, ContentType = WindowsRuntime] | Out-Null
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {{ $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' }})[0]
$asTaskAction = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {{ $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncAction' }})[0]
$fileOp = [Windows.Storage.StorageFile]::GetFileFromPathAsync('{cleaned}')
$fileTask = $asTaskGeneric.MakeGenericMethod([Windows.Storage.StorageFile]).Invoke($null, @($fileOp))
$fileTask.Wait()
$setOp = [Windows.System.UserProfile.LockScreen]::SetImageFileAsync($fileTask.Result)
$setTask = $asTaskAction.Invoke($null, @($setOp))
$setTask.Wait()
"#
    );

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| anyhow!("Failed to invoke Windows LockScreen API: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(anyhow!(
            "Failed to set Windows Lock Screen{}",
            if stderr.is_empty() {
                String::new()
            } else {
                format!(": {stderr}")
            }
        ));
    }
    Ok(())
}

/// Holds the named mutex + wake event for single-instance enforcement.
pub struct SingleInstanceGuard {
    _mutex: windows::Win32::Foundation::HANDLE,
}

unsafe impl Send for SingleInstanceGuard {}
unsafe impl Sync for SingleInstanceGuard {}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self._mutex);
        }
    }
}

/// Acquires a per-user named mutex so only one DLW.exe process runs at a time.
/// If another instance is already running, signals its wake event to bring the
/// existing dashboard window to the front and returns `None`.
pub fn acquire_single_instance(on_wake: impl Fn() + Send + 'static) -> Option<SingleInstanceGuard> {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
        INFINITE,
    };

    unsafe {
        let mutex = CreateMutexW(None, false, w!("Local\\DLW_SingleInstance_Mutex")).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(evt) = OpenEventW(EVENT_MODIFY_STATE, false, w!("Local\\DLW_ShowWindow_Event"))
            {
                let _ = SetEvent(evt);
                let _ = windows::Win32::Foundation::CloseHandle(evt);
            }
            let _ = windows::Win32::Foundation::CloseHandle(mutex);
            return None;
        }

        if let Ok(evt) = CreateEventW(None, false, false, w!("Local\\DLW_ShowWindow_Event")) {
            let evt_raw = evt.0 as usize;
            std::thread::Builder::new()
                .name("dlw-single-instance-wake".into())
                .spawn(move || {
                    let h = windows::Win32::Foundation::HANDLE(evt_raw as *mut std::ffi::c_void);
                    loop {
                        let res = WaitForSingleObject(h, INFINITE);
                        if res.0 != 0 {
                            break;
                        }
                        on_wake();
                    }
                })
                .ok();
        }

        Some(SingleInstanceGuard { _mutex: mutex })
    }
}
