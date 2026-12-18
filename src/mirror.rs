use anyhow::{Context, Result, ensure};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GWL_STYLE, GetClientRect, GetParent, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsWindow, SW_HIDE, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SetParent, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, WS_CAPTION, WS_CHILD, WS_EX_APPWINDOW, WS_EX_NOPARENTNOTIFY, WS_EX_TOOLWINDOW,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};
use windows::core::BOOL;

#[derive(Clone, Copy)]
pub struct MirrorWindow(isize);

impl MirrorWindow {
    fn hwnd(self) -> HWND {
        HWND(self.0 as _)
    }

    pub fn is_open(self) -> bool {
        unsafe { IsWindow(Some(self.hwnd())).as_bool() }
    }

    pub fn focus(self) {
        if self.is_open() {
            let _ = unsafe { SetFocus(Some(self.hwnd())) };
        }
    }

    pub fn thread_id(self) -> u32 {
        let mut process = 0;
        unsafe { GetWindowThreadProcessId(self.hwnd(), Some(&mut process)) }
    }

    pub fn attach(self, parent: HWND) -> Result<()> {
        let window = self.hwnd();
        ensure!(self.is_open(), "scrcpy 視窗已關閉。");
        unsafe {
            let _ = ShowWindow(window, SW_HIDE);
            let style = GetWindowLongPtrW(window, GWL_STYLE) as u32;
            let decoration = WS_POPUP
                | WS_CAPTION
                | WS_THICKFRAME
                | WS_SYSMENU
                | WS_MINIMIZEBOX
                | WS_MAXIMIZEBOX;
            SetWindowLongPtrW(
                window,
                GWL_STYLE,
                ((style & !decoration.0) | WS_CHILD.0) as isize,
            );
            let extended = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
            SetWindowLongPtrW(
                window,
                GWL_EXSTYLE,
                ((extended & !(WS_EX_APPWINDOW | WS_EX_NOPARENTNOTIFY).0) | WS_EX_TOOLWINDOW.0)
                    as isize,
            );
            // A window formerly owned by the desktop can have a null previous parent.
            let _ = SetParent(window, Some(parent));
            ensure!(
                GetParent(window).ok() == Some(parent),
                "無法將 scrcpy 放入 Android 畫面區。"
            );
            self.resize(parent, true)?;
        }
        Ok(())
    }

    pub fn resize(self, parent: HWND, show: bool) -> Result<()> {
        unsafe {
            let mut area = RECT::default();
            GetClientRect(parent, &mut area)?;
            if !show {
                let mut current = RECT::default();
                let mut origin = POINT::default();
                if GetWindowRect(self.hwnd(), &mut current).is_ok()
                    && ClientToScreen(parent, &mut origin).as_bool()
                    && current.left == origin.x
                    && current.top == origin.y
                    && current.right - current.left == area.right
                    && current.bottom - current.top == area.bottom
                {
                    return Ok(());
                }
            }
            let mut flags = SWP_NOZORDER | SWP_NOACTIVATE;
            if show {
                flags |= SWP_FRAMECHANGED | SWP_SHOWWINDOW;
            }
            SetWindowPos(self.hwnd(), None, 0, 0, area.right, area.bottom, flags)
                .context("無法調整內嵌 Android 畫面大小。")
        }
    }
}

pub fn find_window(pid: u32, title: &str) -> Option<MirrorWindow> {
    struct Search<'a> {
        pid: u32,
        title: &'a [u16],
        found: Option<MirrorWindow>,
    }

    unsafe extern "system" fn visit(window: HWND, state: LPARAM) -> BOOL {
        // EnumWindows runs the callback synchronously on the caller's thread.
        let search = unsafe { &mut *(state.0 as *mut Search<'_>) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
        if pid == search.pid {
            let mut title = [0u16; 128];
            let length = unsafe { GetWindowTextW(window, &mut title) } as usize;
            if &title[..length] == search.title {
                search.found = Some(MirrorWindow(window.0 as isize));
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    let title: Vec<_> = title.encode_utf16().collect();
    let mut search = Search {
        pid,
        title: &title,
        found: None,
    };
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&mut search as *mut Search<'_> as isize)) };
    search.found
}
