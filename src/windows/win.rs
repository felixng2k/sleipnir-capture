use std::ffi::{OsStr, OsString, c_void};
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{copy_nonoverlapping, null, null_mut};
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemDirectoryW};
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor,
    MDT_EFFECTIVE_DPI, PROCESS_PER_MONITOR_DPI_AWARE, SetProcessDpiAwareness,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, VK_F1,
};
use windows_sys::Win32::UI::Shell::{FOLDERID_Startup, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use sleipnir_capture::image::{Image, Point, Rect};
use sleipnir_capture::settings::{self, Hotkey, HotkeyKey, LocalDateTime};

pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

pub fn register_hotkey(window: HWND, id: i32, hotkey: Hotkey) -> bool {
    let modifiers = [
        hotkey.control.then_some(MOD_CONTROL),
        hotkey.shift.then_some(MOD_SHIFT),
        hotkey.alt.then_some(MOD_ALT),
        hotkey.win.then_some(MOD_WIN),
    ]
    .into_iter()
    .flatten()
    .fold(MOD_NOREPEAT, |combined, flag| combined | flag);
    let key = match hotkey.key {
        HotkeyKey::Alphanumeric(key) => u32::from(key),
        HotkeyKey::Function(number) => u32::from(VK_F1) + u32::from(number) - 1,
    };
    unsafe { RegisterHotKey(window, id, modifiers, key) != 0 }
}

pub fn local_time() -> LocalDateTime {
    let mut time = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut time) };
    LocalDateTime {
        year: time.wYear,
        month: time.wMonth,
        day: time.wDay,
        hour: time.wHour,
        minute: time.wMinute,
        second: time.wSecond,
    }
}

pub fn enable_per_monitor_dpi() {
    unsafe {
        // Early Windows 10 builds do not support the V2 context.
        let user32 = GetModuleHandleW(wide("user32.dll").as_ptr());
        if let Some(entry) =
            GetProcAddress(user32, c"SetProcessDpiAwarenessContext".as_ptr().cast())
        {
            let set_context = std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(DPI_AWARENESS_CONTEXT) -> i32,
            >(entry);
            if set_context(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) != 0 {
                return;
            }
        }
        SetProcessDpiAwareness(PROCESS_PER_MONITOR_DPI_AWARE);
    }
}

pub fn rgb(value: u32) -> COLORREF {
    ((value & 0xFF) << 16) | (value & 0xFF00) | ((value >> 16) & 0xFF)
}

pub fn desktop() -> Rect {
    unsafe {
        Rect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

pub fn cursor() -> Point {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) };
    Point {
        x: point.x,
        y: point.y,
    }
}

pub fn monitor(point: Point, work_area: bool) -> (Rect, i32) {
    unsafe {
        let monitor = MonitorFromPoint(
            POINT {
                x: point.x,
                y: point.y,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return (desktop(), 96);
        }
        let (mut dpi_x, mut dpi_y) = (96, 96);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let rect = if work_area {
            info.rcWork
        } else {
            info.rcMonitor
        };
        (
            Rect {
                x: rect.left,
                y: rect.top,
                w: rect.right - rect.left,
                h: rect.bottom - rect.top,
            },
            dpi_x as i32,
        )
    }
}

fn bitmap_info(width: i32, height: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn capture(screen: Rect) -> io::Result<Image> {
    if screen.w <= 0 || screen.h <= 0 {
        return Err(io::Error::other("No desktop display is available."));
    }
    unsafe {
        let screen_dc = GetDC(null_mut());
        if screen_dc.is_null() {
            return Err(io::Error::last_os_error());
        }
        let result = capture_pixels(screen_dc, screen);
        ReleaseDC(null_mut(), screen_dc);
        result
    }
}

unsafe fn capture_pixels(screen_dc: HDC, screen: Rect) -> io::Result<Image> {
    unsafe {
        let memory_dc = CreateCompatibleDC(screen_dc);
        if memory_dc.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut pixels = null_mut();
        let dib = CreateDIBSection(
            screen_dc,
            &bitmap_info(screen.w, -screen.h),
            DIB_RGB_COLORS,
            &mut pixels,
            null_mut(),
            0,
        );
        let result = if dib.is_null() || pixels.is_null() {
            Err(io::Error::last_os_error())
        } else {
            let previous = SelectObject(memory_dc, dib);
            let result = if BitBlt(
                memory_dc,
                0,
                0,
                screen.w,
                screen.h,
                screen_dc,
                screen.x,
                screen.y,
                SRCCOPY | CAPTUREBLT,
            ) == 0
            {
                Err(io::Error::last_os_error())
            } else {
                GdiFlush();
                let count = screen.w as usize * screen.h as usize;
                let pixels = std::slice::from_raw_parts(pixels.cast::<u32>(), count).to_vec();
                Ok(Image {
                    width: screen.w,
                    height: screen.h,
                    pixels,
                })
            };
            SelectObject(memory_dc, previous);
            result
        };
        if !dib.is_null() {
            DeleteObject(dib);
        }
        DeleteDC(memory_dc);
        result
    }
}

pub fn draw_image(dc: HDC, image: &Image, dest: Rect) {
    unsafe {
        StretchDIBits(
            dc,
            dest.x,
            dest.y,
            dest.w,
            dest.h,
            0,
            0,
            image.width,
            image.height,
            image.pixels.as_ptr().cast(),
            &bitmap_info(image.width, -image.height),
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

pub fn publish_clipboard(owner: HWND, image: &Image) -> io::Result<()> {
    const CF_DIB: u32 = 8;
    let header = bitmap_info(image.width, image.height).bmiHeader;
    let header_size = size_of::<BITMAPINFOHEADER>();
    unsafe {
        // Prepare all bytes before taking the shared clipboard lock. CF_DIB rows
        // run bottom-up and the clipboard owns this allocation after success.
        let memory = GlobalAlloc(
            GMEM_MOVEABLE,
            header_size + image.pixels.len() * size_of::<u32>(),
        );
        if memory.is_null() {
            return Err(io::Error::last_os_error());
        }
        let result = (|| {
            let destination = GlobalLock(memory).cast::<u8>();
            if destination.is_null() {
                return Err(io::Error::last_os_error());
            }
            destination.cast::<BITMAPINFOHEADER>().write(header);
            let mut row_dest = destination.add(header_size).cast::<u32>();
            for source in image.pixels.rchunks_exact(image.width as usize) {
                copy_nonoverlapping(source.as_ptr(), row_dest, source.len());
                row_dest = row_dest.add(source.len());
            }
            GlobalUnlock(memory);

            set_clipboard(owner, CF_DIB, memory, None).map(|_| ())
        })();
        if result.is_err() {
            GlobalFree(memory);
        }
        result
    }
}

pub fn publish_text(owner: HWND, text: &str, sequence: u32) -> io::Result<bool> {
    const CF_UNICODETEXT: u32 = 13;
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    let utf16: Vec<_> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(utf16.as_slice()));
        if memory.is_null() {
            return Err(io::Error::last_os_error());
        }
        let destination = GlobalLock(memory).cast::<u16>();
        if destination.is_null() {
            let error = io::Error::last_os_error();
            GlobalFree(memory);
            return Err(error);
        }
        copy_nonoverlapping(utf16.as_ptr(), destination, utf16.len());
        GlobalUnlock(memory);
        let result = set_clipboard(owner, CF_UNICODETEXT, memory, Some(sequence));
        if !matches!(result, Ok(true)) {
            GlobalFree(memory);
        }
        result
    }
}

fn set_clipboard(
    owner: HWND,
    format: u32,
    memory: HGLOBAL,
    sequence: Option<u32>,
) -> io::Result<bool> {
    unsafe {
        for attempt in 0..=8 {
            if OpenClipboard(owner) != 0 {
                let result = if sequence.is_some_and(|old| old != GetClipboardSequenceNumber()) {
                    Ok(false)
                } else if EmptyClipboard() == 0 || SetClipboardData(format, memory).is_null() {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(true)
                };
                CloseClipboard();
                return result;
            }
            if attempt < 8 {
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
    Err(io::Error::other("The clipboard is busy."))
}

pub fn png_destination(
    owner: HWND,
    folder: Option<&std::path::Path>,
    name: &str,
) -> io::Result<Option<PathBuf>> {
    let mut filename = vec![0u16; 32_768];
    let initial = folder.map_or_else(|| PathBuf::from(name), |folder| folder.join(name));
    let initial = wide(initial);
    if initial.len() > filename.len() {
        return Err(io::Error::other("The suggested PNG path is too long."));
    }
    filename[..initial.len()].copy_from_slice(&initial);
    let filter = wide("PNG image (*.png)\0*.png\0");
    let extension = wide("png");
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: filter.as_ptr(),
        nFilterIndex: 1,
        lpstrFile: filename.as_mut_ptr(),
        nMaxFile: filename.len() as u32,
        lpstrDefExt: extension.as_ptr(),
        Flags: OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    unsafe {
        if GetSaveFileNameW(&mut dialog) != 0 {
            let length = filename
                .iter()
                .position(|&ch| ch == 0)
                .unwrap_or(filename.len());
            return Ok(Some(OsString::from_wide(&filename[..length]).into()));
        }
        let error = CommDlgExtendedError();
        if error != 0 {
            return Err(io::Error::other(format!("Save dialog error 0x{error:X}")));
        }
    }
    Ok(None)
}

pub fn known_folder(id: &windows_sys::core::GUID) -> io::Result<PathBuf> {
    unsafe {
        let mut path = null_mut();
        let result = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY as u32, null_mut(), &mut path);
        let output = if result < 0 || path.is_null() {
            Err(io::Error::other(format!(
                "Could not resolve Windows folder (0x{:08X}).",
                result as u32
            )))
        } else {
            let length = (0..).take_while(|&index| *path.add(index) != 0).count();
            Ok(PathBuf::from(OsString::from_wide(
                std::slice::from_raw_parts(path, length),
            )))
        };
        CoTaskMemFree(path.cast());
        output
    }
}

pub fn startup_shortcut() -> io::Result<PathBuf> {
    Ok(known_folder(&FOLDERID_Startup)?.join("SleipnirCapture.lnk"))
}

pub fn toggle_startup() -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let link = startup_shortcut()?;
    if link.is_file() {
        return std::fs::remove_file(link);
    }
    let exe = std::env::current_exe()?;
    let directory = link.parent().expect("startup folder");
    std::fs::create_dir_all(directory)?;
    let script = "$ErrorActionPreference='Stop'; \
        $shell=New-Object -ComObject WScript.Shell; \
        $shortcut=$shell.CreateShortcut($env:SLEIPNIR_STARTUP_LINK); \
        $shortcut.TargetPath=$env:SLEIPNIR_STARTUP_EXE; \
        $shortcut.WorkingDirectory=[IO.Path]::GetDirectoryName($env:SLEIPNIR_STARTUP_EXE); \
        $shortcut.Save()";
    let result =
        std::process::Command::new(system_program("WindowsPowerShell\\v1.0\\powershell.exe")?)
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                script,
            ])
            .env("SLEIPNIR_STARTUP_LINK", &link)
            .env("SLEIPNIR_STARTUP_EXE", &exe)
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
    if !result.status.success() || !link.is_file() {
        return Err(io::Error::other(format!(
            "Could not create the startup shortcut. {}",
            String::from_utf8_lossy(&result.stderr).trim()
        )));
    }
    Ok(())
}

pub fn choose_color(owner: HWND, value: u32, palette: &mut [COLORREF; 16]) -> Option<u32> {
    let mut dialog = CHOOSECOLORW {
        lStructSize: size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: owner,
        rgbResult: rgb(value),
        lpCustColors: palette.as_mut_ptr(),
        Flags: CC_FULLOPEN | CC_RGBINIT,
        ..Default::default()
    };
    (unsafe { ChooseColorW(&mut dialog) } != 0).then(|| rgb(dialog.rgbResult))
}

pub fn system_program(name: &str) -> io::Result<PathBuf> {
    let mut buffer = [0; 260];
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if length == 0 || length >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(OsString::from_wide(&buffer[..length])).join(name))
}

pub fn paint_program() -> io::Result<PathBuf> {
    let system_paint = system_program("mspaint.exe")?;
    if system_paint.is_file() {
        return Ok(system_paint);
    }
    Ok(
        std::env::var_os("LOCALAPPDATA").map_or(system_paint, |root| {
            Path::new(&root)
                .join("Microsoft")
                .join("WindowsApps")
                .join("mspaint.exe")
        }),
    )
}

pub fn edit_config(directory: &Path) -> io::Result<()> {
    let notepad = system_program("notepad.exe")?;
    let config = settings::ensure_config(directory)?;
    std::process::Command::new(notepad).arg(config).spawn()?;
    Ok(())
}

pub fn native_rect(rect: Rect) -> RECT {
    RECT {
        left: rect.x,
        top: rect.y,
        right: rect.right(),
        bottom: rect.bottom(),
    }
}

pub fn fill(dc: HDC, rect: Rect, color: u32) {
    unsafe {
        let brush = CreateSolidBrush(rgb(color));
        FillRect(dc, &native_rect(rect), brush);
        DeleteObject(brush);
    }
}

pub fn dashed_border(dc: HDC, frame: Rect, width: i32, dark: u32, accent: u32) {
    const DASH: i32 = 6;
    let sides = [
        (Rect { h: width, ..frame }, true),
        (
            Rect {
                y: frame.bottom() - width,
                h: width,
                ..frame
            },
            true,
        ),
        (
            Rect {
                y: frame.y + width,
                w: width,
                h: frame.h - 2 * width,
                ..frame
            },
            false,
        ),
        (
            Rect {
                x: frame.right() - width,
                y: frame.y + width,
                w: width,
                h: frame.h - 2 * width,
            },
            false,
        ),
    ];
    unsafe {
        let dark = CreateSolidBrush(rgb(dark));
        let accent = CreateSolidBrush(rgb(accent));
        for (side, horizontal) in sides {
            FillRect(dc, &native_rect(side), dark);
            let length = if horizontal { side.w } else { side.h };
            for offset in (0..length).step_by((2 * DASH) as usize) {
                let run = DASH.min(length - offset);
                let dash = if horizontal {
                    Rect {
                        x: side.x + offset,
                        w: run,
                        ..side
                    }
                } else {
                    Rect {
                        y: side.y + offset,
                        h: run,
                        ..side
                    }
                };
                FillRect(dc, &native_rect(dash), accent);
            }
        }
        DeleteObject(accent);
        DeleteObject(dark);
    }
}

pub fn outline(dc: HDC, rect: Rect, color: u32) {
    unsafe {
        let brush = CreateSolidBrush(rgb(color));
        FrameRect(dc, &native_rect(rect), brush);
        DeleteObject(brush);
    }
}

pub fn font(dc: HDC, pixels: i32, draw: impl FnOnce()) {
    let face = wide("Segoe UI");
    unsafe {
        let font = CreateFontW(
            -pixels,
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            face.as_ptr(),
        );
        let old = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        draw();
        SelectObject(dc, old);
        DeleteObject(font);
    }
}

pub fn text(dc: HDC, mut rect: RECT, label: &str, color: u32, format: u32) {
    let text = wide(label);
    unsafe {
        SetTextColor(dc, rgb(color));
        DrawTextW(
            dc,
            text.as_ptr(),
            -1,
            &mut rect,
            format | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
    }
}

pub fn refresh(window: HWND) {
    unsafe { InvalidateRect(window, null(), 0) };
}

pub fn refresh_area(window: HWND, area: Rect, exclude: Option<Rect>) {
    unsafe {
        if let Some(exclude) = exclude.filter(|rect| area.overlap(*rect) != 0) {
            let dirty = CreateRectRgn(area.x, area.y, area.right(), area.bottom());
            let excluded = CreateRectRgn(exclude.x, exclude.y, exclude.right(), exclude.bottom());
            let invalidated = !dirty.is_null()
                && !excluded.is_null()
                && CombineRgn(dirty, dirty, excluded, RGN_DIFF) != 0
                && InvalidateRgn(window, dirty, 0) != 0;
            if !dirty.is_null() {
                DeleteObject(dirty);
            }
            if !excluded.is_null() {
                DeleteObject(excluded);
            }
            if invalidated {
                return;
            }
        }
        InvalidateRect(window, &native_rect(area), 0);
    }
}

pub fn visible(dc: HDC, area: Rect) -> bool {
    unsafe { RectVisible(dc, &native_rect(area)) != 0 }
}

pub struct PaintBuffer {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    area: Rect,
}

impl PaintBuffer {
    pub fn reposition(&mut self, area: Rect) -> bool {
        if (self.area.w, self.area.h) != (area.w, area.h) {
            return false;
        }
        if self.area != area {
            unsafe { SetViewportOrgEx(self.dc, -area.x, -area.y, null_mut()) };
            self.area = area;
        }
        true
    }

    pub fn new(target: HDC, area: Rect) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(target);
            if dc.is_null() {
                return None;
            }
            let bitmap = CreateCompatibleBitmap(target, area.w, area.h);
            if bitmap.is_null() {
                DeleteDC(dc);
                return None;
            }
            let previous = SelectObject(dc, bitmap);
            if previous.is_null() {
                DeleteObject(bitmap);
                DeleteDC(dc);
                return None;
            }
            SetViewportOrgEx(dc, -area.x, -area.y, null_mut());
            Some(Self {
                dc,
                bitmap,
                previous,
                area,
            })
        }
    }

    pub fn paint(&self, target: HDC, draw: impl Fn(HDC)) {
        let area = self.area;
        draw(self.dc);
        let copied = unsafe {
            BitBlt(
                target, area.x, area.y, area.w, area.h, self.dc, area.x, area.y, SRCCOPY,
            )
        };
        if copied == 0 {
            draw(target);
        }
    }
}

impl Drop for PaintBuffer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

pub fn set_editor_region(window: HWND, bounds: Rect, frame: Rect, toolbar: Rect) -> io::Result<()> {
    let region = |rect: Rect| unsafe {
        CreateRectRgn(
            rect.x - bounds.x,
            rect.y - bounds.y,
            rect.right() - bounds.x,
            rect.bottom() - bounds.y,
        )
    };
    unsafe {
        let crop_region = region(frame);
        let toolbar_region = region(toolbar);
        let attached = !crop_region.is_null()
            && !toolbar_region.is_null()
            && CombineRgn(crop_region, crop_region, toolbar_region, RGN_OR) != 0
            && SetWindowRgn(window, crop_region, 1) != 0;
        if !toolbar_region.is_null() {
            DeleteObject(toolbar_region);
        }
        if !attached {
            if !crop_region.is_null() {
                DeleteObject(crop_region);
            }
            return Err(io::Error::other("Could not shape the annotation window."));
        }
    }
    Ok(())
}

pub fn message_box(window: HWND, title: &str, message: &str, kind: u32) {
    unsafe {
        MessageBoxW(
            window,
            wide(message).as_ptr(),
            wide(title).as_ptr(),
            MB_OK | kind,
        )
    };
}

pub fn win_param(p: LPARAM) -> Point {
    Point {
        x: p as i16 as i32,
        y: (p >> 16) as i16 as i32,
    }
}

pub fn draw_with_clip(dc: HDC, rect: Rect, draw: impl FnOnce()) {
    unsafe {
        let saved = SaveDC(dc);
        IntersectClipRect(dc, rect.x, rect.y, rect.right(), rect.bottom());
        draw();
        RestoreDC(dc, saved);
    }
}

pub const NO_PARAM: *const c_void = null();
