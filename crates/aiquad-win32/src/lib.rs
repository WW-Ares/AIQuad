use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Insets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelHookEvent {
    QueryEndSession,
    EndSession,
    Hotkey(u32),
}

#[derive(Debug, Clone)]
pub struct ProcessInfo {
    pub pid: u32,
    pub image_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserWindowInfo {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub rect: Rect,
}

/// 同目录临时文件 + fsync + rename；失败时清掉临时文件，保留原文件。
pub fn write_file_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "data".into());
    let tmp = path.with_file_name(format!(
        ".{file_name}.aiquad-{}-{stamp}.tmp",
        std::process::id()
    ));

    let result = (|| {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();

    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(windows)]
mod windows_impl {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::OnceLock;
    use windows_sys::Wdk::System::Threading::NtQueryInformationProcess;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, FILETIME, HANDLE, HWND,
        INVALID_HANDLE_VALUE, LPARAM, LRESULT, RECT, WAIT_OBJECT_0, WPARAM,
    };
    use windows_sys::Win32::Graphics::Dwm::{
        DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS,
        DWMWA_SYSTEMBACKDROP_TYPE,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, GetMonitorInfoW, GetRgnBox,
        GetWindowRgn, MonitorFromWindow, PtInRegion, SetWindowRgn, MONITORINFO,
        MONITOR_DEFAULTTONEAREST, RGN_DIFF, RGN_OR,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, GetExitCodeProcess, GetProcessTimes, OpenProcess,
        QueryFullProcessImageNameW, SetEvent, WaitForSingleObject, PROCESS_QUERY_INFORMATION,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SUSPEND_RESUME, PROCESS_VM_READ,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
    use windows_sys::Win32::UI::Shell::{SHQueryUserNotificationState, ShellExecuteW};
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;

    use super::{BrowserWindowInfo, Insets, PanelHookEvent, ProcessInfo, Rect};
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtSuspendProcess(process: HANDLE) -> i32;
        fn NtResumeProcess(process: HANDLE) -> i32;
    }
    fn hwnd(raw: isize) -> HWND {
        raw as HWND
    }

    unsafe extern "system" fn collect_window(h: HWND, lparam: LPARAM) -> i32 {
        let list = &mut *(lparam as *mut Vec<HWND>);
        list.push(h);
        1
    }

    fn collect_top_level() -> Vec<HWND> {
        let mut out: Vec<HWND> = Vec::new();
        unsafe {
            wm::EnumWindows(Some(collect_window), (&mut out as *mut Vec<HWND>) as LPARAM);
        }
        out
    }

    fn collect_children(parent: HWND) -> Vec<HWND> {
        let mut out: Vec<HWND> = Vec::new();
        unsafe {
            wm::EnumChildWindows(
                parent,
                Some(collect_window),
                (&mut out as *mut Vec<HWND>) as LPARAM,
            );
        }
        out
    }

    fn class_name(h: HWND) -> String {
        let mut buf = [0u16; 256];
        let len = unsafe { wm::GetClassNameW(h, buf.as_mut_ptr(), buf.len() as i32) };
        String::from_utf16_lossy(&buf[..len.max(0) as usize])
    }

    fn window_title(h: HWND) -> String {
        let mut buf = [0u16; 512];
        let len = unsafe { wm::GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) };
        String::from_utf16_lossy(&buf[..len.max(0) as usize])
    }

    static PANEL_EVENT_CALLBACK: OnceLock<Box<dyn Fn(PanelHookEvent) + Send + Sync>> =
        OnceLock::new();
    static PANEL_PREV_WNDPROC: AtomicIsize = AtomicIsize::new(0);
    static PANEL_HOOK_HWND: AtomicIsize = AtomicIsize::new(0);

    unsafe extern "system" fn panel_subclass_proc(
        h: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if let Some(callback) = PANEL_EVENT_CALLBACK.get() {
            match msg {
                wm::WM_QUERYENDSESSION => {
                    callback(PanelHookEvent::QueryEndSession);
                    return 1;
                }
                wm::WM_ENDSESSION => {
                    if wparam != 0 {
                        callback(PanelHookEvent::EndSession);
                    }
                    return 0;
                }
                wm::WM_HOTKEY => {
                    callback(PanelHookEvent::Hotkey(wparam as u32));
                    return 0;
                }
                _ => {}
            }
        }

        let prev = PANEL_PREV_WNDPROC.load(Ordering::SeqCst);
        if prev != 0 {
            let proc: wm::WNDPROC = std::mem::transmute(prev);
            wm::CallWindowProcW(proc, h, msg, wparam, lparam)
        } else {
            wm::DefWindowProcW(h, msg, wparam, lparam)
        }
    }

    /// 给面板窗口挂子类：接管 WM_QUERYENDSESSION / WM_ENDSESSION / WM_HOTKEY。
    ///
    /// WM_ENDSESSION 必须同步执行完“发 WM_CLOSE 并等待浏览器落盘”再返回，不能丢到
    /// 后台线程，否则 Windows 可能在下一次检查时直接结束进程。
    pub fn install_panel_hook(
        raw: isize,
        callback: Box<dyn Fn(PanelHookEvent) + Send + Sync>,
    ) -> bool {
        if raw == 0 || PANEL_HOOK_HWND.load(Ordering::SeqCst) != 0 {
            return false;
        }
        if PANEL_EVENT_CALLBACK.set(callback).is_err() {
            return false;
        }
        let prev = unsafe {
            wm::SetWindowLongPtrW(
                hwnd(raw),
                wm::GWLP_WNDPROC,
                panel_subclass_proc as *const () as usize as isize,
            )
        };
        if prev == 0 && std::io::Error::last_os_error().raw_os_error().unwrap_or(0) != 0 {
            return false;
        }
        PANEL_PREV_WNDPROC.store(prev, Ordering::SeqCst);
        PANEL_HOOK_HWND.store(raw, Ordering::SeqCst);
        true
    }

    pub fn uninstall_panel_hook() {
        let raw = PANEL_HOOK_HWND.swap(0, Ordering::SeqCst);
        let prev = PANEL_PREV_WNDPROC.swap(0, Ordering::SeqCst);
        if raw != 0 && prev != 0 && is_window(raw) {
            unsafe {
                wm::SetWindowLongPtrW(hwnd(raw), wm::GWLP_WNDPROC, prev);
            }
        }
    }

    pub fn register_hotkey(raw: isize, id: u32, modifiers: u32, vk: u32) -> bool {
        raw != 0 && unsafe { RegisterHotKey(hwnd(raw), id as i32, modifiers, vk) != 0 }
    }

    pub fn unregister_hotkey(raw: isize, id: u32) -> bool {
        raw != 0 && unsafe { UnregisterHotKey(hwnd(raw), id as i32) != 0 }
    }
    pub struct SingleInstanceGuard {
        mutex: isize,
        event: isize,
    }

    impl SingleInstanceGuard {
        /// 阻塞等待“第二个实例请求显示窗口”事件；返回 true 表示被唤醒。
        pub fn wait_wake(&self, timeout_ms: u32) -> bool {
            if self.event == 0 {
                return false;
            }
            unsafe { WaitForSingleObject(self.event as _, timeout_ms) == WAIT_OBJECT_0 }
        }
    }

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            unsafe {
                if self.event != 0 {
                    CloseHandle(self.event as _);
                }
                if self.mutex != 0 {
                    CloseHandle(self.mutex as _);
                }
            }
        }
    }

    fn wide(value: &str) -> Vec<u16> {
        OsStr::new(value)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// 获取单实例锁；已经被同一个用户数据目录的实例占用时返回 None，并唤醒那个实例。
    pub fn acquire_single_instance(
        mutex_name: &str,
        event_name: &str,
    ) -> Result<Option<SingleInstanceGuard>, String> {
        let mutex_name_w = wide(mutex_name);
        let event_name_w = wide(event_name);
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, event_name_w.as_ptr()) };
        if event.is_null() {
            return Err(format!(
                "CreateEventW 失败：{}",
                std::io::Error::last_os_error()
            ));
        }

        let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, mutex_name_w.as_ptr()) };
        let create_error = unsafe { GetLastError() };
        if mutex.is_null() {
            unsafe {
                CloseHandle(event);
            }
            return Err(format!(
                "CreateMutexW 失败：{}",
                std::io::Error::last_os_error()
            ));
        }

        if create_error == ERROR_ALREADY_EXISTS {
            unsafe {
                SetEvent(event);
                CloseHandle(event);
                CloseHandle(mutex);
            }
            return Ok(None);
        }

        Ok(Some(SingleInstanceGuard {
            mutex: mutex as isize,
            event: event as isize,
        }))
    }

    /// 第二个实例抢锁失败时，尽量把已经存在的主窗口拉到前台；没有窗口也安全返回。
    pub fn activate_window(class: &str, title: &str) -> bool {
        let class_w = wide(class);
        let title_w = wide(title);
        let h = unsafe { wm::FindWindowW(class_w.as_ptr(), title_w.as_ptr()) };
        if h.is_null() {
            return false;
        }
        unsafe {
            wm::ShowWindow(h, wm::SW_SHOW);
            wm::BringWindowToTop(h);
            wm::SetForegroundWindow(h);
        }
        true
    }
    pub fn is_window(raw: isize) -> bool {
        raw != 0 && unsafe { wm::IsWindow(hwnd(raw)) != 0 }
    }

    pub fn is_window_visible(raw: isize) -> bool {
        raw != 0 && unsafe { wm::IsWindowVisible(hwnd(raw)) != 0 }
    }

    pub fn get_window_rect(raw: isize) -> Option<Rect> {
        if raw == 0 {
            return None;
        }
        let mut rect = RECT::default();
        let ok = unsafe { wm::GetWindowRect(hwnd(raw), &mut rect) };
        (ok != 0).then(|| Rect {
            x: rect.left,
            y: rect.top,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
        })
    }

    pub fn window_class_name(raw: isize) -> String {
        if raw == 0 {
            String::new()
        } else {
            class_name(hwnd(raw))
        }
    }

    pub fn monitor_rect_for_window(raw: isize) -> Option<Rect> {
        if raw == 0 {
            return None;
        }
        let monitor = unsafe { MonitorFromWindow(hwnd(raw), MONITOR_DEFAULTTONEAREST) };
        if monitor.is_null() {
            return None;
        }
        let mut info = MONITORINFO::default();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return None;
        }
        Some(Rect {
            x: info.rcMonitor.left,
            y: info.rcMonitor.top,
            width: info.rcMonitor.right - info.rcMonitor.left,
            height: info.rcMonitor.bottom - info.rcMonitor.top,
        })
    }

    pub fn window_extended_frame_bounds(raw: isize) -> Option<Rect> {
        if raw == 0 {
            return None;
        }
        let mut rect = RECT::default();
        let hr = unsafe {
            DwmGetWindowAttribute(
                hwnd(raw),
                DWMWA_EXTENDED_FRAME_BOUNDS as u32,
                (&mut rect as *mut RECT).cast(),
                std::mem::size_of::<RECT>() as u32,
            )
        };
        (hr == 0).then(|| Rect {
            x: rect.left,
            y: rect.top,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
        })
    }

    pub fn window_region_box(raw: isize) -> Option<Rect> {
        if raw == 0 {
            return None;
        }
        let region = unsafe { CreateRectRgn(0, 0, 0, 0) };
        if region.is_null() {
            return None;
        }
        let kind = unsafe { GetWindowRgn(hwnd(raw), region) };
        if kind == 0 {
            unsafe {
                DeleteObject(region);
            }
            return None;
        }
        let mut rect = RECT::default();
        let result = unsafe { GetRgnBox(region, &mut rect) };
        unsafe {
            DeleteObject(region);
        }
        (result != 0).then(|| Rect {
            x: rect.left,
            y: rect.top,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
        })
    }

    pub fn window_is_above(upper_raw: isize, lower_raw: isize) -> Option<bool> {
        if upper_raw == 0 || lower_raw == 0 || upper_raw == lower_raw {
            return None;
        }
        let upper = hwnd(upper_raw);
        let lower = hwnd(lower_raw);
        let mut current = unsafe { wm::GetTopWindow(std::ptr::null_mut()) };
        let mut guard = 0;
        while !current.is_null() && guard < 10_000 {
            if current == upper {
                return Some(true);
            }
            if current == lower {
                return Some(false);
            }
            current = unsafe { wm::GetWindow(current, wm::GW_HWNDNEXT) };
            guard += 1;
        }
        None
    }

    /// 枚举进程并读取可执行文件完整路径；读不到路径的进程会被跳过。
    pub fn list_processes() -> Vec<ProcessInfo> {
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
            return Vec::new();
        }
        let mut entry = PROCESSENTRY32W::default();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut out = Vec::new();
        let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) };
        while ok != 0 {
            let pid = entry.th32ProcessID;
            if pid != 0 {
                let image_path = process_image_path(pid);
                if !image_path.is_empty() {
                    out.push(ProcessInfo { pid, image_path });
                }
            }
            ok = unsafe { Process32NextW(snapshot, &mut entry) };
        }
        unsafe {
            CloseHandle(snapshot);
        }
        out
    }
    /// Chromium 的网页内容子窗口 `Chrome_RenderWidgetHostHWND` 决定了 viewport 的真实内衬。
    pub fn chrome_content_insets(raw: isize) -> Option<Insets> {
        if raw == 0 {
            return None;
        }
        let parent_rect = get_window_rect(raw)?;
        let parent = hwnd(raw);
        let mut best: Option<Rect> = None;

        for child in collect_children(parent) {
            if class_name(child) != "Chrome_RenderWidgetHostHWND" {
                continue;
            }
            if unsafe { wm::IsWindowVisible(child) } == 0 {
                continue;
            }
            let mut r = RECT::default();
            if unsafe { wm::GetWindowRect(child, &mut r) } == 0 {
                continue;
            }
            let rect = Rect {
                x: r.left,
                y: r.top,
                width: r.right - r.left,
                height: r.bottom - r.top,
            };
            if rect.width <= 0 || rect.height <= 0 {
                continue;
            }
            let area = i64::from(rect.width) * i64::from(rect.height);
            let best_area = best
                .map(|b| i64::from(b.width) * i64::from(b.height))
                .unwrap_or(-1);
            if area > best_area {
                best = Some(rect);
            }
        }

        let child = best?;
        let insets = Insets {
            left: child.x - parent_rect.x,
            top: child.y - parent_rect.y,
            right: (parent_rect.x + parent_rect.width) - (child.x + child.width),
            bottom: (parent_rect.y + parent_rect.height) - (child.y + child.height),
        };
        Some(insets)
    }

    pub fn list_browser_windows() -> Vec<BrowserWindowInfo> {
        let mut out = Vec::new();
        for h in collect_top_level() {
            if class_name(h) != "Chrome_WidgetWin_1" {
                continue;
            }
            let raw = h as isize;
            if chrome_content_insets(raw).is_none() {
                continue;
            }
            let Some(rect) = get_window_rect(raw) else {
                continue;
            };
            if rect.width < 200 || rect.height < 150 {
                continue;
            }
            let mut pid = 0u32;
            unsafe {
                wm::GetWindowThreadProcessId(h, &mut pid);
            }
            out.push(BrowserWindowInfo {
                hwnd: raw,
                pid,
                title: window_title(h),
                rect,
            });
        }
        out
    }

    pub fn make_tool_window(raw: isize, refresh: bool) -> bool {
        if raw == 0 {
            return false;
        }
        let h = hwnd(raw);
        let before = unsafe { wm::GetWindowLongPtrW(h, wm::GWL_EXSTYLE) };
        let after = (before & !(wm::WS_EX_APPWINDOW as isize)) | wm::WS_EX_TOOLWINDOW as isize;
        if after == before {
            return true;
        }
        unsafe {
            wm::SetWindowLongPtrW(h, wm::GWL_EXSTYLE, after);
        }
        if refresh {
            refresh_frame(h);
        }
        true
    }

    pub fn strip_window_frame(raw: isize) -> bool {
        if raw == 0 {
            return false;
        }
        let h = hwnd(raw);
        let before = unsafe { wm::GetWindowLongPtrW(h, wm::GWL_STYLE) };
        let mask = (wm::WS_CAPTION | wm::WS_THICKFRAME) as isize;
        let after = before & !mask;
        if after == before {
            return false;
        }
        unsafe {
            wm::SetWindowLongPtrW(h, wm::GWL_STYLE, after);
            refresh_frame(h);
        }
        true
    }

    fn refresh_frame(h: HWND) {
        unsafe {
            wm::SetWindowPos(
                h,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                wm::SWP_NOMOVE
                    | wm::SWP_NOSIZE
                    | wm::SWP_NOZORDER
                    | wm::SWP_NOACTIVATE
                    | wm::SWP_FRAMECHANGED,
            );
        }
    }

    pub fn set_window_topmost(raw: isize, topmost: bool, insert_below_raw: Option<isize>) {
        if raw == 0 {
            return;
        }
        let after = if let Some(below) = insert_below_raw.filter(|h| *h != 0) {
            hwnd(below)
        } else if topmost {
            wm::HWND_TOPMOST
        } else {
            wm::HWND_NOTOPMOST
        };
        unsafe {
            wm::SetWindowPos(
                hwnd(raw),
                after,
                0,
                0,
                0,
                0,
                wm::SWP_NOMOVE | wm::SWP_NOSIZE | wm::SWP_NOACTIVATE,
            );
        }
    }

    /// 同步移动 + 改尺寸 + 调整 Z 序。跨进程调用不带 ASYNC，避免 Chrome 丢弃位置更新。
    pub fn place_window(
        raw: isize,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        topmost: bool,
        insert_below_raw: Option<isize>,
        show: bool,
    ) {
        if raw == 0 {
            return;
        }
        let after = if let Some(below) = insert_below_raw.filter(|h| *h != 0) {
            hwnd(below)
        } else if topmost {
            wm::HWND_TOPMOST
        } else {
            wm::HWND_NOTOPMOST
        };
        let mut flags = wm::SWP_NOACTIVATE;
        if show {
            flags |= wm::SWP_SHOWWINDOW;
        }
        unsafe {
            wm::SetWindowPos(hwnd(raw), after, x, y, width.max(1), height.max(1), flags);
        }
    }

    pub fn show_window(raw: isize, show: bool) {
        if raw == 0 {
            return;
        }
        unsafe {
            wm::ShowWindow(
                hwnd(raw),
                if show {
                    wm::SW_SHOWNOACTIVATE
                } else {
                    wm::SW_HIDE
                },
            );
        }
    }

    pub fn focus_window(raw: isize) {
        if raw == 0 {
            return;
        }
        let h = hwnd(raw);
        unsafe {
            wm::ShowWindow(h, wm::SW_SHOW);
            wm::BringWindowToTop(h);
            wm::SetForegroundWindow(h);
        }
    }

    pub fn post_close(raw: isize) -> bool {
        if raw == 0 {
            return false;
        }
        unsafe { wm::PostMessageW(hwnd(raw), wm::WM_CLOSE, 0, 0) != 0 }
    }

    fn make_region(rect: &Rect, radius: i32) -> *mut core::ffi::c_void {
        let x1 = rect.x;
        let y1 = rect.y;
        let x2 = rect.x + rect.width;
        let y2 = rect.y + rect.height;
        let rad = radius.max(0);
        unsafe {
            if rad > 0 {
                CreateRoundRectRgn(x1, y1, x2 + 1, y2 + 1, rad * 2, rad * 2)
            } else {
                CreateRectRgn(x1, y1, x2, y2)
            }
        }
    }

    /// 设置窗口区域：base 为基础区域，subtract 从其中挖掉，add 再加回来。
    ///
    /// 面板用它把分格区域挖穿（鼠标落到真实 Chrome），浏览器窗口用它裁掉标签栏/地址栏。
    /// 传 None 恢复完整窗口。
    pub fn set_region(
        raw: isize,
        base: Option<Rect>,
        subtract: &[Rect],
        add: &[Rect],
        radius: i32,
    ) -> bool {
        if raw == 0 {
            return false;
        }
        let h = hwnd(raw);
        let Some(base) = base.filter(|r| r.width >= 1 && r.height >= 1) else {
            unsafe {
                return SetWindowRgn(h, std::ptr::null_mut(), 1) != 0;
            }
        };

        let dest = make_region(&base, radius);
        if dest.is_null() {
            return false;
        }

        for r in subtract.iter().filter(|r| r.width >= 1 && r.height >= 1) {
            let hole = make_region(r, 0);
            if hole.is_null() {
                continue;
            }
            unsafe {
                CombineRgn(dest, dest, hole, RGN_DIFF);
                DeleteObject(hole);
            }
        }
        for r in add.iter().filter(|r| r.width >= 1 && r.height >= 1) {
            let extra = make_region(r, 0);
            if extra.is_null() {
                continue;
            }
            unsafe {
                CombineRgn(dest, dest, extra, RGN_OR);
                DeleteObject(extra);
            }
        }

        let ok = unsafe { SetWindowRgn(h, dest, 1) != 0 };
        if !ok {
            unsafe {
                DeleteObject(dest);
            }
        }
        ok
    }

    pub fn set_panel_input_region(
        panel_raw: isize,
        width: i32,
        height: i32,
        pane_holes: &[Rect],
        widgets: &[Rect],
    ) -> bool {
        set_region(
            panel_raw,
            Some(Rect {
                x: 0,
                y: 0,
                width,
                height,
            }),
            pane_holes,
            widgets,
            0,
        )
    }

    pub fn shell_open(target: &str) -> Result<(), String> {
        let op: Vec<u16> = OsStr::new("open")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let file: Vec<u16> = OsStr::new(target)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                wm::SW_SHOWNORMAL,
            )
        };
        if result as isize > 32 {
            Ok(())
        } else {
            Err(format!("ShellExecuteW 失败（code {}）", result as isize))
        }
    }

    pub fn restore_app_window(raw: isize) {
        if raw == 0 {
            return;
        }
        let h = hwnd(raw);
        let before = unsafe { wm::GetWindowLongPtrW(h, wm::GWL_EXSTYLE) };
        let after = (before | wm::WS_EX_APPWINDOW as isize) & !(wm::WS_EX_TOOLWINDOW as isize);
        if after != before {
            unsafe {
                wm::SetWindowLongPtrW(h, wm::GWL_EXSTYLE, after);
            }
            refresh_frame(h);
        }
    }

    /// 误认领时按认领前保存的样式恢复窗口，绝不关闭对方。
    pub fn restore_claimed_window(
        raw: isize,
        original_style: Option<isize>,
        original_exstyle: Option<isize>,
    ) {
        if raw == 0 || !is_window(raw) {
            return;
        }
        let h = hwnd(raw);
        let _ = set_region(raw, None, &[], &[], 0);
        set_window_topmost(raw, false, None);
        unsafe {
            if let Some(style) = original_style {
                wm::SetWindowLongPtrW(h, wm::GWL_STYLE, style);
            }
            if let Some(exstyle) = original_exstyle {
                wm::SetWindowLongPtrW(h, wm::GWL_EXSTYLE, exstyle);
            }
            refresh_frame(h);
            wm::ShowWindow(h, wm::SW_SHOWNORMAL);
        }
    }
    pub fn window_styles(raw: isize) -> Option<(isize, isize)> {
        if raw == 0 || !is_window(raw) {
            return None;
        }
        let h = hwnd(raw);
        unsafe {
            Some((
                wm::GetWindowLongPtrW(h, wm::GWL_STYLE),
                wm::GetWindowLongPtrW(h, wm::GWL_EXSTYLE),
            ))
        }
    }
    pub fn window_has_frame(raw: isize) -> bool {
        raw != 0
            && unsafe {
                wm::GetWindowLongPtrW(hwnd(raw), wm::GWL_STYLE)
                    & ((wm::WS_CAPTION | wm::WS_THICKFRAME) as isize)
                    != 0
            }
    }

    pub fn window_is_topmost(raw: isize) -> Option<bool> {
        if raw == 0 || !is_window(raw) {
            return None;
        }
        let ex = unsafe { wm::GetWindowLongPtrW(hwnd(raw), wm::GWL_EXSTYLE) };
        Some(ex & 0x0000_0008 != 0)
    }

    /// 不发送 WM_WINDOWPOSCHANGING，绕过 Chrome 对窄分格窗口的最小宽度钳制。
    pub fn move_window_no_clamp(raw: isize, x: i32, y: i32, width: i32, height: i32) -> bool {
        if raw == 0 {
            return false;
        }
        unsafe {
            wm::SetWindowPos(
                hwnd(raw),
                std::ptr::null_mut(),
                x,
                y,
                width.max(1),
                height.max(1),
                wm::SWP_NOZORDER | wm::SWP_NOACTIVATE | wm::SWP_NOSENDCHANGING,
            ) != 0
        }
    }

    /// Win11：关闭 DWM 系统背板（Mica/Acrylic）。Win10 上返回 false 属正常。
    pub fn disable_window_backdrop(raw: isize) -> bool {
        if raw == 0 {
            return false;
        }
        let value: u32 = 1; // DWMSBT_NONE
        unsafe {
            DwmSetWindowAttribute(
                hwnd(raw),
                DWMWA_SYSTEMBACKDROP_TYPE as u32,
                (&value as *const u32).cast(),
                4,
            ) == 0
        }
    }

    pub fn window_backdrop_type(raw: isize) -> Option<u32> {
        if raw == 0 {
            return None;
        }
        let mut value: u32 = 0;
        let hr = unsafe {
            DwmGetWindowAttribute(
                hwnd(raw),
                DWMWA_SYSTEMBACKDROP_TYPE as u32,
                (&mut value as *mut u32).cast(),
                4,
            )
        };
        (hr == 0).then_some(value)
    }

    pub fn window_backdrop_is_painted(raw: isize) -> bool {
        window_backdrop_type(raw)
            .map(|value| value != 1)
            .unwrap_or(false)
    }

    pub fn point_in_window_region(raw: isize, x: i32, y: i32) -> Option<bool> {
        if raw == 0 {
            return None;
        }
        let region = unsafe { CreateRectRgn(0, 0, 0, 0) };
        if region.is_null() {
            return None;
        }
        let kind = unsafe { GetWindowRgn(hwnd(raw), region) };
        let result = if kind == 0 {
            true
        } else {
            unsafe { PtInRegion(region, x, y) != 0 }
        };
        unsafe {
            DeleteObject(region);
        }
        Some(result)
    }

    pub fn window_pid(raw: isize) -> u32 {
        if raw == 0 {
            return 0;
        }
        let mut pid = 0u32;
        unsafe {
            wm::GetWindowThreadProcessId(hwnd(raw), &mut pid);
        }
        pid
    }

    pub fn process_image_path(pid: u32) -> String {
        if pid == 0 {
            return String::new();
        }
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut size) };
        unsafe {
            CloseHandle(h);
        }
        if ok != 0 {
            String::from_utf16_lossy(&buf[..size as usize])
        } else {
            String::new()
        }
    }

    pub fn process_creation_time(pid: u32) -> Option<u64> {
        if pid == 0 {
            return None;
        }
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            return None;
        }
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let ok = unsafe { GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user) };
        unsafe {
            CloseHandle(h);
        }
        if ok == 0 {
            return None;
        }
        let filetime = ((creation.dwHighDateTime as u64) << 32) | creation.dwLowDateTime as u64;
        if filetime == 0 {
            return None;
        }
        Some(filetime / 10_000 - 11_644_473_600_000)
    }

    #[cfg(target_pointer_width = "64")]
    fn read_process_memory(handle: HANDLE, address: u64, size: usize) -> Option<Vec<u8>> {
        let mut buffer = vec![0u8; size];
        let mut read = 0usize;
        let ok = unsafe {
            ReadProcessMemory(
                handle,
                address as usize as *const core::ffi::c_void,
                buffer.as_mut_ptr().cast(),
                size,
                &mut read,
            )
        };
        (ok != 0 && read == size).then_some(buffer)
    }

    #[cfg(target_pointer_width = "64")]
    fn read_process_ptr(handle: HANDLE, address: u64) -> Option<u64> {
        let bytes = read_process_memory(handle, address, 8)?;
        Some(u64::from_le_bytes(bytes.try_into().ok()?))
    }

    /// 下到目标进程 PEB 读完整命令行；仅在 x64 上读取，失败时返回 None 由调用方退回只看 exe。
    pub fn process_command_line(pid: u32) -> Option<String> {
        #[cfg(not(target_pointer_width = "64"))]
        {
            let _ = pid;
            return None;
        }
        #[cfg(target_pointer_width = "64")]
        {
            if pid == 0 {
                return None;
            }
            let h = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid) };
            if h.is_null() {
                return None;
            }
            let result = (|| {
                let mut pbi = [0u8; 48];
                let mut returned = 0u32;
                let status = unsafe {
                    NtQueryInformationProcess(
                        h,
                        0,
                        pbi.as_mut_ptr().cast(),
                        pbi.len() as u32,
                        &mut returned,
                    )
                };
                if status != 0 {
                    return None;
                }
                let peb = u64::from_le_bytes(pbi[8..16].try_into().ok()?);
                if peb == 0 {
                    return None;
                }
                let params = read_process_ptr(h, peb + 0x20)?;
                if params == 0 {
                    return None;
                }
                let unicode = read_process_memory(h, params + 0x70, 16)?;
                let bytes = u16::from_le_bytes(unicode[0..2].try_into().ok()?) as usize;
                let buffer_ptr = u64::from_le_bytes(unicode[8..16].try_into().ok()?);
                if bytes == 0 || bytes > 0x8000 || buffer_ptr == 0 {
                    return None;
                }
                let raw = read_process_memory(h, buffer_ptr, bytes)?;
                let mut units = Vec::with_capacity(bytes / 2);
                for chunk in raw.chunks_exact(2) {
                    units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
                }
                while units.last() == Some(&0) {
                    units.pop();
                }
                let text = String::from_utf16_lossy(&units);
                text.to_ascii_lowercase().contains(".exe").then_some(text)
            })();
            unsafe {
                CloseHandle(h);
            }
            result
        }
    }

    pub fn suspend_process(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        let h = unsafe { OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid) };
        if h.is_null() {
            return false;
        }
        let status = unsafe { NtSuspendProcess(h) };
        unsafe {
            CloseHandle(h);
        }
        status >= 0
    }

    pub fn resume_process(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        let h = unsafe { OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid) };
        if h.is_null() {
            return false;
        }
        let status = unsafe { NtResumeProcess(h) };
        unsafe {
            CloseHandle(h);
        }
        status >= 0
    }

    pub fn query_user_notification_state() -> Option<u32> {
        let mut state = 0i32;
        let hr = unsafe { SHQueryUserNotificationState(&mut state) };
        (hr == 0).then_some(state as u32)
    }

    pub fn foreground_root_window() -> isize {
        unsafe {
            let foreground = wm::GetForegroundWindow();
            if foreground.is_null() {
                return 0;
            }
            let root = wm::GetAncestor(foreground, wm::GA_ROOT);
            if root.is_null() {
                foreground as isize
            } else {
                root as isize
            }
        }
    }

    pub fn is_window_fullscreen(raw: isize) -> bool {
        if raw == 0 || !is_window_visible(raw) {
            return false;
        }
        let Some(rect) = get_window_rect(raw) else {
            return false;
        };
        let monitor = unsafe { MonitorFromWindow(hwnd(raw), MONITOR_DEFAULTTONEAREST) };
        if monitor.is_null() {
            return false;
        }
        let mut info = MONITORINFO::default();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return false;
        }
        rect.x <= info.rcMonitor.left + 2
            && rect.y <= info.rcMonitor.top + 2
            && rect.x + rect.width >= info.rcMonitor.right - 2
            && rect.y + rect.height >= info.rcMonitor.bottom - 2
    }
    pub fn process_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code) != 0;
            CloseHandle(h);
            ok && code == 259
        }
    }
}

#[cfg(windows)]
pub use windows_impl::*;

#[cfg(not(windows))]
mod fallback {
    use super::{BrowserWindowInfo, Insets, PanelHookEvent, ProcessInfo, Rect};

    pub fn install_panel_hook(_: isize, _: Box<dyn Fn(PanelHookEvent) + Send + Sync>) -> bool {
        false
    }
    pub fn uninstall_panel_hook() {}
    pub fn register_hotkey(_: isize, _: u32, _: u32, _: u32) -> bool {
        false
    }
    pub fn unregister_hotkey(_: isize, _: u32) -> bool {
        false
    }

    #[derive(Clone, Debug, Default)]
    pub struct SingleInstanceGuard;

    impl SingleInstanceGuard {
        pub fn wait_wake(&self, _timeout_ms: u32) -> bool {
            false
        }
    }

    pub fn acquire_single_instance(
        _mutex_name: &str,
        _event_name: &str,
    ) -> Result<Option<SingleInstanceGuard>, String> {
        Ok(Some(SingleInstanceGuard))
    }

    pub fn activate_window(_class: &str, _title: &str) -> bool {
        false
    }
    pub fn is_window(_: isize) -> bool {
        false
    }
    pub fn is_window_visible(_: isize) -> bool {
        false
    }
    pub fn get_window_rect(_: isize) -> Option<Rect> {
        None
    }
    pub fn chrome_content_insets(_: isize) -> Option<Insets> {
        None
    }
    pub fn list_browser_windows() -> Vec<BrowserWindowInfo> {
        Vec::new()
    }
    pub fn make_tool_window(_: isize, _: bool) -> bool {
        false
    }
    pub fn strip_window_frame(_: isize) -> bool {
        false
    }
    pub fn set_window_topmost(_: isize, _: bool, _: Option<isize>) {}
    pub fn place_window(
        _: isize,
        _: i32,
        _: i32,
        _: i32,
        _: i32,
        _: bool,
        _: Option<isize>,
        _: bool,
    ) {
    }
    pub fn show_window(_: isize, _: bool) {}
    pub fn focus_window(_: isize) {}
    pub fn post_close(_: isize) -> bool {
        false
    }
    pub fn set_region(_: isize, _: Option<Rect>, _: &[Rect], _: &[Rect], _: i32) -> bool {
        false
    }
    pub fn set_panel_input_region(_: isize, _: i32, _: i32, _: &[Rect], _: &[Rect]) -> bool {
        false
    }
    pub fn shell_open(_: &str) -> Result<(), String> {
        Err("仅支持 Windows".into())
    }
    pub fn window_class_name(_: isize) -> String {
        String::new()
    }
    pub fn monitor_rect_for_window(_: isize) -> Option<Rect> {
        None
    }
    pub fn window_extended_frame_bounds(_: isize) -> Option<Rect> {
        None
    }
    pub fn window_region_box(_: isize) -> Option<Rect> {
        None
    }
    pub fn window_is_above(_: isize, _: isize) -> Option<bool> {
        None
    }
    pub fn list_processes() -> Vec<ProcessInfo> {
        Vec::new()
    }
    pub fn restore_claimed_window(_: isize, _: Option<isize>, _: Option<isize>) {}
    pub fn window_styles(_: isize) -> Option<(isize, isize)> {
        None
    }
    pub fn restore_app_window(_: isize) {}
    pub fn window_has_frame(_: isize) -> bool {
        false
    }
    pub fn window_is_topmost(_: isize) -> Option<bool> {
        None
    }
    pub fn move_window_no_clamp(_: isize, _: i32, _: i32, _: i32, _: i32) -> bool {
        false
    }
    pub fn disable_window_backdrop(_: isize) -> bool {
        false
    }
    pub fn window_backdrop_type(_: isize) -> Option<u32> {
        None
    }
    pub fn window_backdrop_is_painted(_: isize) -> bool {
        false
    }
    pub fn point_in_window_region(_: isize, _: i32, _: i32) -> Option<bool> {
        None
    }
    pub fn window_pid(_: isize) -> u32 {
        0
    }
    pub fn process_image_path(_: u32) -> String {
        String::new()
    }
    pub fn process_creation_time(_: u32) -> Option<u64> {
        None
    }
    pub fn process_command_line(_: u32) -> Option<String> {
        None
    }
    pub fn suspend_process(_: u32) -> bool {
        false
    }
    pub fn resume_process(_: u32) -> bool {
        false
    }
    pub fn query_user_notification_state() -> Option<u32> {
        None
    }
    pub fn foreground_root_window() -> isize {
        0
    }
    pub fn is_window_fullscreen(_: isize) -> bool {
        false
    }
    pub fn process_alive(_: u32) -> bool {
        false
    }
}

#[cfg(not(windows))]
pub use fallback::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn reads_own_process_metadata() {
        let pid = std::process::id();
        let exe = process_image_path(pid);
        assert!(exe.to_lowercase().ends_with(".exe"), "exe={exe}");
        let created = process_creation_time(pid).expect("creation time");
        assert!(created > 0);
        let cmd = process_command_line(pid).expect("command line");
        assert!(cmd.to_lowercase().contains(".exe"), "cmd={cmd}");
    }
    #[cfg(windows)]
    #[test]
    fn lists_current_process_with_image_path() {
        let me = std::process::id();
        let found = list_processes().into_iter().any(|p| p.pid == me);
        assert!(found, "current process missing from Toolhelp snapshot");
    }

    #[cfg(windows)]
    #[test]
    fn single_instance_signals_wake_and_releases_on_drop() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let mutex = format!("Local\\AIQuad.Test.Mutex.{}-{stamp}", std::process::id());
        let event = format!("Local\\AIQuad.Test.Event.{}-{stamp}", std::process::id());

        let first = acquire_single_instance(&mutex, &event)
            .unwrap()
            .expect("first instance should acquire lock");
        assert!(acquire_single_instance(&mutex, &event).unwrap().is_none());
        assert!(first.wait_wake(500));

        drop(first);
        assert!(acquire_single_instance(&mutex, &event).unwrap().is_some());
    }
    #[test]
    fn atomic_write_replaces_existing_file() {
        let dir = std::env::temp_dir().join(format!(
            "aiquad-win32-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.json");
        write_file_atomic(&file, b"one").unwrap();
        write_file_atomic(&file, b"two").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "two");
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
