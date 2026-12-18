use anyhow::{Context, Result, ensure};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, HGDIOBJ, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic, PW_RENDERFULLCONTENT};

pub fn capture(window: HWND) -> Result<Vec<u8>> {
    ensure!(
        !unsafe { IsIconic(window) }.as_bool(),
        "請先還原 reDroid Desktop 視窗。"
    );
    let mut frame = RECT::default();
    unsafe { GetWindowRect(window, &mut frame)? };
    let width = frame.right - frame.left;
    let height = frame.bottom - frame.top;
    ensure!(
        (1..=8192).contains(&width) && (1..=8192).contains(&height),
        "視窗尺寸超出截圖範圍。"
    );
    let bytes = (width * height * 4) as u32;
    let bitmap_info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: 40,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: bytes,
            ..Default::default()
        },
        ..Default::default()
    };
    let dc = unsafe { CreateCompatibleDC(None) };
    ensure!(!dc.is_invalid(), "無法建立截圖裝置。");
    let result = (|| -> Result<Vec<u8>> {
        let mut pixels = std::ptr::null_mut();
        let bitmap = unsafe {
            CreateDIBSection(Some(dc), &bitmap_info, DIB_RGB_COLORS, &mut pixels, None, 0)
        }
        .context("無法建立視窗點陣圖。")?;
        let captured = unsafe {
            let previous = SelectObject(dc, HGDIOBJ(bitmap.0));
            let printed = !previous.is_invalid()
                && !pixels.is_null()
                && PrintWindow(window, dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool();
            let capture = if printed {
                let _ = GdiFlush();
                let image = std::slice::from_raw_parts(pixels.cast::<u8>(), bytes as usize);
                Some(make_bitmap(width, height, image))
            } else {
                None
            };
            if !previous.is_invalid() {
                SelectObject(dc, previous);
            }
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            capture
        };
        captured.context("無法擷取 reDroid Desktop 視窗。")
    })();
    let _ = unsafe { DeleteDC(dc) };
    result
}

fn make_bitmap(width: i32, height: i32, pixels: &[u8]) -> Vec<u8> {
    let bytes = pixels.len() as u32;
    let mut bitmap = Vec::with_capacity(54 + pixels.len());
    bitmap.extend(b"BM");
    for entry in [bytes + 54, 0, 54, 40] {
        bitmap.extend(entry.to_le_bytes());
    }
    bitmap.extend(width.to_le_bytes());
    bitmap.extend((-height).to_le_bytes());
    bitmap.extend(1u16.to_le_bytes());
    bitmap.extend(32u16.to_le_bytes());
    for entry in [BI_RGB.0, bytes, 0, 0, 0, 0] {
        bitmap.extend(entry.to_le_bytes());
    }
    bitmap.extend(pixels);
    bitmap
}
