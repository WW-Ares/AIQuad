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
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, RECT,
        WAIT_OBJECT_0, WPARAM,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, SetWindowRgn, RGN_DIFF, RGN_OR,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, GetExitCodeProcess, OpenProcess, SetEvent, WaitForSingleObject,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;

    use super::{BrowserWindowInfo, Insets, PanelHookEvent, Rect};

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
        let mask = (wm::WS_CAPTION
            | wm::WS_THICKFRAME
            | wm::WS_MINIMIZEBOX
            | wm::WS_MAXIMIZEBOX
            | wm::WS_SYSMENU) as isize;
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
    use super::{BrowserWindowInfo, Insets, PanelHookEvent, Rect};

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
