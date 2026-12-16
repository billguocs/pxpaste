use std::ffi::OsString;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use std::ptr;

use pxpaste_core::document::{MonitorSnapshot, RgbaImage, WindowCandidate};
use pxpaste_core::geometry::{LogicalRect, MonitorInfo, MonitorRotation, PhysicalRect};
use pxpaste_media::ocr::OcrResult;
use tracing::{debug, warn};
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    GlobalFree, BOOL, COLORREF, HANDLE, HGLOBAL, HWND, LPARAM, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIResource,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_NOT_FOUND, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors,
    GdiFlush, GetDC, GetMonitorInfoW, MonitorFromPoint, ReleaseDC, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTOPRIMARY, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Shell::{DragQueryFileW, ShellExecuteW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, PostMessageW, SetForegroundWindow, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, WindowFromPoint, GWL_EXSTYLE, HWND_TOPMOST, LWA_ALPHA,
    MONITORINFOF_PRIMARY, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SW_SHOWNORMAL, WM_MOUSEHWHEEL, WM_MOUSEWHEEL, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT,
};

use crate::{
    windows_audio, windows_ocr, windows_tts, AudioDeviceInfo, ClipboardPayload, PermissionState,
    PlatformBackend, PlatformError, PlatformPermissions, PlatformResult, TtsVoiceInfo,
};

pub struct WindowsBackend;

impl WindowsBackend {
    fn window_pixels(window_id: u64, allow_crop: bool) -> PlatformResult<Option<RgbaImage>> {
        if window_id == 0 {
            return Ok(None);
        }
        unsafe {
            let hwnd = HWND(window_id as usize as *mut std::ffi::c_void);
            if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
                return Ok(None);
            }
            let mut rect = RECT::default();
            let got_dwm = DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut rect as *mut RECT as *mut std::ffi::c_void,
                size_of::<RECT>() as u32,
            )
            .is_ok();
            if !got_dwm && GetWindowRect(hwnd, &mut rect).is_err() {
                return Ok(None);
            }
            let width = (rect.right - rect.left).max(0) as u32;
            let height = (rect.bottom - rect.top).max(0) as u32;
            if width == 0 || height == 0 {
                return Ok(None);
            }

            let screen_dc = GetDC(HWND::default());
            if screen_dc.is_invalid() {
                return Err(PlatformError::CaptureFailed("GetDC(NULL) failed".into()));
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_invalid() {
                ReleaseDC(HWND::default(), screen_dc);
                return Err(PlatformError::CaptureFailed(
                    "CreateCompatibleDC failed".into(),
                ));
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [Default::default()],
            };

            let mut bits: *mut std::ffi::c_void = ptr::null_mut();
            let hbitmap = match CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bmp) if !bmp.is_invalid() && !bits.is_null() => bmp,
                _ => {
                    let _ = DeleteDC(mem_dc);
                    ReleaseDC(HWND::default(), screen_dc);
                    return Err(PlatformError::CaptureFailed(
                        "CreateDIBSection failed".into(),
                    ));
                }
            };

            let old_obj = SelectObject(mem_dc, hbitmap);
            // PW_RENDERFULLCONTENT (2) captures DirectComposition / DWM / Chromium windows without
            // sending legacy WM_PAINT/WM_PRINT messages that make Win32 windows flicker.
            let printed = PrintWindow(hwnd, mem_dc, PRINT_WINDOW_FLAGS(2)).as_bool();

            let pixel_count = (width as usize) * (height as usize);
            let mut rgba = vec![0u8; pixel_count * 4];
            if printed {
                let _ = GdiFlush();
                let src = std::slice::from_raw_parts(bits as *const u8, pixel_count * 4);
                for i in (0..src.len()).step_by(4) {
                    rgba[i] = src[i + 2];
                    rgba[i + 1] = src[i + 1];
                    rgba[i + 2] = src[i];
                    rgba[i + 3] = 255;
                }
            }

            SelectObject(mem_dc, old_obj);
            let _ = DeleteObject(hbitmap);
            let _ = DeleteDC(mem_dc);
            ReleaseDC(HWND::default(), screen_dc);

            if printed && (!allow_crop || !is_image_completely_black(&rgba)) {
                Ok(Some(RgbaImage::new(width, height, rgba)))
            } else if !allow_crop {
                Ok(None)
            } else {
                // Fallback to desktop GDI crop at exact window bounds (avoids transient black DWM frames)
                capture_rect_gdi(rect.left, rect.top, width, height).map(Some)
            }
        }
    }

    pub fn new() -> Self {
        static INIT_DPI: std::sync::Once = std::sync::Once::new();
        INIT_DPI.call_once(|| unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        });
        Self
    }

    fn reference_scale() -> PlatformResult<f64> {
        // Logical coordinates use the primary display's DPI even on secondary monitors.
        // Resolve it directly instead of enumerating and allocating every monitor name per frame.
        let mut dpi_x = 0;
        let mut dpi_y = 0;
        let dpi = unsafe {
            let primary = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
            GetDpiForMonitor(primary, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y)
        };
        Ok(if dpi.is_ok() && dpi_x > 0 {
            (dpi_x as f64 / 96.0).max(0.5)
        } else {
            Self::primary_scale(&Self::raw_monitors()?)
        })
    }

    fn primary_scale(monitors: &[RawWinMonitor]) -> f64 {
        monitors
            .iter()
            .find(|m| m.is_primary)
            .map(|m| m.scale_factor)
            .unwrap_or(1.0)
            .max(0.5)
    }

    fn raw_monitors() -> PlatformResult<Vec<RawWinMonitor>> {
        let mut raw: Vec<RawWinMonitor> = Vec::new();
        unsafe {
            let ok = EnumDisplayMonitors(
                HDC::default(),
                None,
                Some(enum_monitors_callback),
                LPARAM(&mut raw as *mut Vec<RawWinMonitor> as isize),
            );
            if !ok.as_bool() && raw.is_empty() {
                return Err(PlatformError::CaptureFailed(
                    "EnumDisplayMonitors failed".into(),
                ));
            }
        }
        Ok(raw)
    }
}

struct RawWinMonitor {
    device_name: String,
    rect: RECT,
    scale_factor: f64,
    is_primary: bool,
}

unsafe extern "system" fn enum_monitors_callback(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let list = &mut *(data.0 as *mut Vec<RawWinMonitor>);
    let mut info: MONITORINFOEXW = zeroed();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut MONITORINFO).as_bool() {
        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let scale = if GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            && dpi_x > 0
        {
            dpi_x as f64 / 96.0
        } else {
            1.0
        };
        let end = info
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szDevice.len());
        let name = OsString::from_wide(&info.szDevice[..end])
            .to_string_lossy()
            .into_owned();

        list.push(RawWinMonitor {
            device_name: name,
            rect: info.monitorInfo.rcMonitor,
            scale_factor: scale,
            is_primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
        });
    }
    BOOL(1)
}

fn to_monitor_info(raw: &RawWinMonitor, index: usize, reference_scale: f64) -> MonitorInfo {
    let pw = (raw.rect.right - raw.rect.left).max(1) as u32;
    let ph = (raw.rect.bottom - raw.rect.top).max(1) as u32;
    MonitorInfo {
        id: if raw.device_name.is_empty() {
            format!("display-{}", index + 1)
        } else {
            raw.device_name.clone()
        },
        name: format!(
            "Display {} ({}x{} @ {}%)",
            index + 1,
            pw,
            ph,
            (raw.scale_factor * 100.0).round() as u32
        ),
        // Normalized to primary monitor reference scale so all monitors stay flush
        // with zero seams and match DWM window bounds in the unified virtual desktop.
        logical_bounds: LogicalRect::new(
            raw.rect.left as f64 / reference_scale,
            raw.rect.top as f64 / reference_scale,
            pw as f64 / reference_scale,
            ph as f64 / reference_scale,
        ),
        physical_x: raw.rect.left,
        physical_y: raw.rect.top,
        physical_width: pw,
        physical_height: ph,
        scale_factor: raw.scale_factor,
        rotation: MonitorRotation::Deg0,
        is_primary: raw.is_primary,
    }
}

/// Attempts a single-monitor capture via DXGI Desktop Duplication.
/// Returns `Ok(RgbaImage)` if DXGI yields a frame cleanly, or `Err` so caller can fallback to GDI.
fn capture_monitor_dxgi(
    device_name: &str,
    expected_w: u32,
    expected_h: u32,
) -> PlatformResult<RgbaImage> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()
            .map_err(|e| PlatformError::CaptureFailed(format!("CreateDXGIFactory1: {e}")))?;

        let mut adapter_idx = 0u32;
        loop {
            let adapter: IDXGIAdapter1 = match factory.EnumAdapters1(adapter_idx) {
                Ok(a) => a,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(e) => return Err(PlatformError::CaptureFailed(e.to_string())),
            };
            adapter_idx += 1;

            let mut output_idx = 0u32;
            loop {
                let output = match adapter.EnumOutputs(output_idx) {
                    Ok(o) => o,
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(e) => return Err(PlatformError::CaptureFailed(e.to_string())),
                };
                output_idx += 1;

                let desc = output
                    .GetDesc()
                    .map_err(|e| PlatformError::CaptureFailed(e.to_string()))?;
                let end = desc
                    .DeviceName
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.DeviceName.len());
                let name = OsString::from_wide(&desc.DeviceName[..end])
                    .to_string_lossy()
                    .into_owned();
                if name != device_name {
                    continue;
                }

                let output1: IDXGIOutput1 = windows::core::Interface::cast(&output)
                    .map_err(|e| PlatformError::CaptureFailed(e.to_string()))?;

                let mut device: Option<ID3D11Device> = None;
                let mut context: Option<ID3D11DeviceContext> = None;
                let feature_levels = [D3D_FEATURE_LEVEL_11_0];
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    None,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
                .map_err(|e| PlatformError::CaptureFailed(format!("D3D11CreateDevice: {e}")))?;

                let device = device.ok_or_else(|| {
                    PlatformError::CaptureFailed("D3D11 device not created".into())
                })?;
                let context = context.ok_or_else(|| {
                    PlatformError::CaptureFailed("D3D11 context not created".into())
                })?;

                let duplication = output1
                    .DuplicateOutput(&device)
                    .map_err(|e| PlatformError::CaptureFailed(format!("DuplicateOutput: {e}")))?;

                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource: Option<IDXGIResource> = None;

                // IMPORTANT: On Windows 10/11, the first AcquireNextFrame after DuplicateOutput
                // often returns Ok(()) with LastPresentTime == 0 and a zero-filled (solid black)
                // surface! Only accept frames where LastPresentTime != 0, otherwise fall back to GDI.
                let mut acquired = false;
                for _attempt in 0..2 {
                    match duplication.AcquireNextFrame(16, &mut frame_info, &mut resource) {
                        Ok(()) => {
                            if resource.is_some() && frame_info.LastPresentTime != 0 {
                                acquired = true;
                                break;
                            }
                            let _ = duplication.ReleaseFrame();
                            resource = None;
                        }
                        Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => continue,
                        Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                            return Err(PlatformError::CaptureFailed(
                                "DXGI_ERROR_ACCESS_LOST".into(),
                            ));
                        }
                        Err(e) => {
                            return Err(PlatformError::CaptureFailed(format!(
                                "AcquireNextFrame: {e}"
                            )));
                        }
                    }
                }

                if !acquired {
                    return Err(PlatformError::CaptureFailed(
                        "DXGI had no newly presented frame (LastPresentTime == 0), falling back to GDI"
                            .into(),
                    ));
                }

                let res = resource.ok_or_else(|| {
                    let _ = duplication.ReleaseFrame();
                    PlatformError::CaptureFailed("missing DXGI resource".into())
                })?;

                let gpu_tex: ID3D11Texture2D =
                    windows::core::Interface::cast(&res).map_err(|e| {
                        let _ = duplication.ReleaseFrame();
                        PlatformError::CaptureFailed(e.to_string())
                    })?;

                let mut tex_desc = D3D11_TEXTURE2D_DESC::default();
                gpu_tex.GetDesc(&mut tex_desc);
                if tex_desc.Width != expected_w || tex_desc.Height != expected_h {
                    let _ = duplication.ReleaseFrame();
                    return Err(PlatformError::CaptureFailed(format!(
                        "DXGI texture size {}x{} != monitor {}x{}",
                        tex_desc.Width, tex_desc.Height, expected_w, expected_h
                    )));
                }

                let staging_desc = D3D11_TEXTURE2D_DESC {
                    Width: tex_desc.Width,
                    Height: tex_desc.Height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: tex_desc.Format,
                    SampleDesc: tex_desc.SampleDesc,
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };

                let mut staging_tex: Option<ID3D11Texture2D> = None;
                device
                    .CreateTexture2D(&staging_desc, None, Some(&mut staging_tex))
                    .map_err(|e| {
                        let _ = duplication.ReleaseFrame();
                        PlatformError::CaptureFailed(e.to_string())
                    })?;
                let staging_tex = staging_tex.ok_or_else(|| {
                    let _ = duplication.ReleaseFrame();
                    PlatformError::CaptureFailed("staging texture missing".into())
                })?;

                context.CopyResource(&staging_tex, &gpu_tex);

                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                context
                    .Map(&staging_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .map_err(|e| {
                        let _ = duplication.ReleaseFrame();
                        PlatformError::CaptureFailed(e.to_string())
                    })?;

                let w = tex_desc.Width as usize;
                let h = tex_desc.Height as usize;
                let row_pitch = mapped.RowPitch as usize;
                let mut rgba = vec![0u8; w * h * 4];
                let src_base = mapped.pData as *const u8;

                for y in 0..h {
                    let src_row = std::slice::from_raw_parts(src_base.add(y * row_pitch), w * 4);
                    let dst_row = &mut rgba[y * w * 4..(y + 1) * w * 4];
                    for x in 0..w {
                        let i = x * 4;
                        // DXGI B8G8R8A8 -> RGBA8 (force opaque alpha for desktop snapshot)
                        dst_row[i] = src_row[i + 2];
                        dst_row[i + 1] = src_row[i + 1];
                        dst_row[i + 2] = src_row[i];
                        dst_row[i + 3] = 255;
                    }
                }

                context.Unmap(&staging_tex, 0);
                let _ = duplication.ReleaseFrame();

                // Guard against blank/black DXGI surfaces (e.g. unpresented frame or protected swapchain)
                if is_image_completely_black(&rgba) {
                    return Err(PlatformError::CaptureFailed(
                        "DXGI returned completely black surface, falling back to GDI".into(),
                    ));
                }

                return Ok(RgbaImage::new(tex_desc.Width, tex_desc.Height, rgba));
            }
        }
    }

    Err(PlatformError::CaptureFailed(format!(
        "monitor {device_name} not found in DXGI outputs"
    )))
}

/// Fast sampled check to detect completely zeroed/black DXGI frames.
fn is_image_completely_black(rgba: &[u8]) -> bool {
    let pixel_count = rgba.len() / 4;
    if pixel_count == 0 {
        return true;
    }
    let step = (pixel_count / 4096).max(1);
    for idx in (0..pixel_count).step_by(step) {
        let i = idx * 4;
        if rgba[i] != 0 || rgba[i + 1] != 0 || rgba[i + 2] != 0 {
            return false;
        }
    }
    true
}

/// Reliable GDI BitBlt snapshot fallback for any monitor rectangle in virtual desktop coordinates.
fn capture_rect_gdi(x: i32, y: i32, width: u32, height: u32) -> PlatformResult<RgbaImage> {
    if width == 0 || height == 0 {
        return Err(PlatformError::CaptureFailed(
            "zero-size monitor rect".into(),
        ));
    }
    unsafe {
        let screen_dc = GetDC(HWND::default());
        if screen_dc.is_invalid() {
            return Err(PlatformError::CaptureFailed("GetDC(NULL) failed".into()));
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_invalid() {
            ReleaseDC(HWND::default(), screen_dc);
            return Err(PlatformError::CaptureFailed(
                "CreateCompatibleDC failed".into(),
            ));
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // Negative height requests top-down DIB
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [Default::default()],
        };

        let mut bits: *mut std::ffi::c_void = ptr::null_mut();
        let hbitmap = match CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bmp) if !bmp.is_invalid() && !bits.is_null() => bmp,
            _ => {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(HWND::default(), screen_dc);
                return Err(PlatformError::CaptureFailed(
                    "CreateDIBSection failed".into(),
                ));
            }
        };

        let old_obj = SelectObject(mem_dc, hbitmap);
        let blt_res = BitBlt(
            mem_dc,
            0,
            0,
            width as i32,
            height as i32,
            screen_dc,
            x,
            y,
            SRCCOPY | CAPTUREBLT,
        )
        .or_else(|e1| {
            warn!(error = %e1, "BitBlt(SRCCOPY|CAPTUREBLT) failed, retrying SRCCOPY");
            BitBlt(
                mem_dc,
                0,
                0,
                width as i32,
                height as i32,
                screen_dc,
                x,
                y,
                SRCCOPY,
            )
        });

        let pixel_count = (width as usize) * (height as usize);
        let mut rgba = vec![0u8; pixel_count * 4];
        if blt_res.is_ok() {
            let _ = GdiFlush();
            let src = std::slice::from_raw_parts(bits as *const u8, pixel_count * 4);
            for i in (0..src.len()).step_by(4) {
                rgba[i] = src[i + 2];
                rgba[i + 1] = src[i + 1];
                rgba[i + 2] = src[i];
                rgba[i + 3] = 255;
            }
        }

        SelectObject(mem_dc, old_obj);
        let _ = DeleteObject(hbitmap);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(HWND::default(), screen_dc);

        blt_res.map_err(|e| PlatformError::CaptureFailed(format!("BitBlt failed: {e}")))?;
        Ok(RgbaImage::new(width, height, rgba))
    }
}

struct EnumWindowsState {
    own_pid: u32,
    reference_scale: f64,
    z_order: i32,
    windows: Vec<WindowCandidate>,
}

unsafe extern "system" fn enum_windows_callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let state = &mut *(lparam.0 as *mut EnumWindowsState);
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return BOOL(1);
    }

    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == state.own_pid {
        return BOOL(1);
    }

    // Skip cloaked UWP/background windows
    let mut cloaked: u32 = 0;
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut std::ffi::c_void,
        size_of::<u32>() as u32,
    )
    .is_ok()
        && cloaked != 0
    {
        return BOOL(1);
    }

    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
        return BOOL(1);
    }

    let mut rect = RECT::default();
    let got_dwm = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut rect as *mut RECT as *mut std::ffi::c_void,
        size_of::<RECT>() as u32,
    )
    .is_ok();
    if !got_dwm && GetWindowRect(hwnd, &mut rect).is_err() {
        return BOOL(1);
    }

    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width < 24 || height < 24 {
        return BOOL(1);
    }

    let title_len = GetWindowTextLengthW(hwnd);
    let title = if title_len > 0 {
        let mut buf = vec![0u16; (title_len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut buf) as usize;
        OsString::from_wide(&buf[..copied])
            .to_string_lossy()
            .into_owned()
    } else {
        String::new()
    };

    if title.is_empty() {
        return BOOL(1);
    }

    let process_name = get_process_name(pid).unwrap_or_default();
    let s = state.reference_scale;
    state.windows.push(WindowCandidate {
        id: hwnd.0 as usize as u64,
        title,
        process_name,
        logical_bounds: LogicalRect::new(
            rect.left as f64 / s,
            rect.top as f64 / s,
            width as f64 / s,
            height as f64 / s,
        ),
        z_order: state.z_order,
    });
    state.z_order += 1;

    BOOL(1)
}

/// Queries the executable basename using least-privilege `PROCESS_QUERY_LIMITED_INFORMATION`
/// (avoids `PROCESS_VM_READ` which triggers AV/EDR memory-inspection heuristics).
unsafe fn get_process_name(pid: u32) -> Option<String> {
    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(
        handle,
        PROCESS_NAME_WIN32,
        PWSTR(buf.as_mut_ptr()),
        &mut len,
    )
    .is_ok();
    let _ = windows::Win32::Foundation::CloseHandle(handle);
    if !ok || len == 0 {
        return None;
    }
    let full = OsString::from_wide(&buf[..len as usize])
        .to_string_lossy()
        .into_owned();
    let basename = full.rsplit(['\\', '/']).next().unwrap_or(&full).to_string();
    Some(basename)
}

impl PlatformBackend for WindowsBackend {
    fn platform_name(&self) -> &'static str {
        "windows"
    }

    fn enumerate_monitors(&self) -> PlatformResult<Vec<MonitorInfo>> {
        let raw = Self::raw_monitors()?;
        let ref_scale = Self::primary_scale(&raw);
        Ok(raw
            .iter()
            .enumerate()
            .map(|(i, m)| to_monitor_info(m, i, ref_scale))
            .collect())
    }

    fn virtual_physical_bounds(&self) -> PlatformResult<PhysicalRect> {
        unsafe {
            let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1) as u32;
            let h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) as u32;
            Ok(PhysicalRect::new(x, y, w, h))
        }
    }

    fn capture_all_monitors(&self) -> PlatformResult<Vec<MonitorSnapshot>> {
        let raw = Self::raw_monitors()?;
        let ref_scale = Self::primary_scale(&raw);
        let mut snapshots = Vec::with_capacity(raw.len());

        for (idx, m) in raw.iter().enumerate() {
            let info = to_monitor_info(m, idx, ref_scale);
            // Capture via GDI BitBlt first (~8-15ms, instant on static desktops without spinning
            // up per-monitor D3D11 devices); fall back to DXGI Desktop Duplication only if GDI
            // fails or returns an all-black frame.
            let gdi_res = capture_rect_gdi(
                info.physical_x,
                info.physical_y,
                info.physical_width,
                info.physical_height,
            );
            let image = match gdi_res {
                Ok(img) if !is_image_completely_black(&img.pixels) => {
                    debug!(monitor = %info.id, "captured monitor via GDI BitBlt");
                    img
                }
                Ok(blank_gdi) => {
                    warn!(monitor = %info.id, "GDI BitBlt returned blank frame, trying DXGI Desktop Duplication");
                    capture_monitor_dxgi(&m.device_name, info.physical_width, info.physical_height)
                        .unwrap_or(blank_gdi)
                }
                Err(err) => {
                    warn!(monitor = %info.id, error = %err, "GDI capture failed, trying DXGI Desktop Duplication");
                    capture_monitor_dxgi(&m.device_name, info.physical_width, info.physical_height)?
                }
            };
            snapshots.push(MonitorSnapshot {
                monitor: info,
                image,
            });
        }
        Ok(snapshots)
    }

    fn capture_logical_region(&self, region: LogicalRect) -> PlatformResult<RgbaImage> {
        let ref_scale = Self::reference_scale()?;
        let px = (region.x * ref_scale).round() as i32;
        let py = (region.y * ref_scale).round() as i32;
        let pw = (region.width * ref_scale).round().max(1.0) as u32;
        let ph = (region.height * ref_scale).round().max(1.0) as u32;
        capture_rect_gdi(px, py, pw, ph)
    }

    fn enumerate_visible_windows(&self) -> PlatformResult<Vec<WindowCandidate>> {
        let raw = Self::raw_monitors()?;
        let ref_scale = Self::primary_scale(&raw);
        let mut state = EnumWindowsState {
            own_pid: unsafe { GetCurrentProcessId() },
            reference_scale: ref_scale,
            z_order: 0,
            windows: Vec::new(),
        };
        unsafe {
            let _ = EnumWindows(
                Some(enum_windows_callback),
                LPARAM(&mut state as *mut EnumWindowsState as isize),
            );
        }
        Ok(state.windows)
    }

    fn hit_test_ui_control(&self, logical_x: f64, logical_y: f64) -> Option<LogicalRect> {
        let raw = Self::raw_monitors().ok()?;
        let ref_scale = Self::primary_scale(&raw);
        let pt = POINT {
            x: (logical_x * ref_scale).round() as i32,
            y: (logical_y * ref_scale).round() as i32,
        };
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let result = (|| -> Option<LogicalRect> {
                let uia: IUIAutomation =
                    CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
                let elem = uia.ElementFromPoint(pt).ok()?;
                let rect = elem.CurrentBoundingRectangle().ok()?;
                let w = rect.right - rect.left;
                let h = rect.bottom - rect.top;
                if w < 12 || h < 12 {
                    return None;
                }
                Some(LogicalRect::new(
                    rect.left as f64 / ref_scale,
                    rect.top as f64 / ref_scale,
                    w as f64 / ref_scale,
                    h as f64 / ref_scale,
                ))
            })();
            CoUninitialize();
            result
        }
    }

    fn capture_window_frame(&self, id: u64) -> PlatformResult<Option<RgbaImage>> {
        Self::window_pixels(id, true)
    }
    fn record_window_frame(&self, id: u64) -> PlatformResult<Option<RgbaImage>> {
        Self::window_pixels(id, false)
    }
    fn recording_window_bounds(&self, id: u64) -> Option<LogicalRect> {
        let scale = Self::reference_scale().ok()?;
        let hwnd = HWND(id as usize as *mut std::ffi::c_void);
        let mut rect = RECT::default();
        unsafe {
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&mut rect as *mut RECT).cast(),
                size_of::<RECT>() as u32,
            )
            .is_err()
            {
                GetWindowRect(hwnd, &mut rect).ok()?;
            }
        }
        Some(LogicalRect::new(
            rect.left as f64 / scale,
            rect.top as f64 / scale,
            (rect.right - rect.left) as f64 / scale,
            (rect.bottom - rect.top) as f64 / scale,
        ))
    }
    fn position_capture_edge(&self, handle: isize, bounds: LogicalRect) {
        let scale = Self::reference_scale().unwrap_or(1.0);
        let hwnd = HWND(handle as *mut std::ffi::c_void);
        let x = (bounds.x * scale).round() as i32;
        let y = (bounds.y * scale).round() as i32;
        let w = (bounds.right() * scale).round() as i32 - x;
        let h = (bounds.bottom() * scale).round() as i32 - y;
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                w.max(1),
                h.max(1),
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
        }
    }
    fn exclude_recording_controls(&self, handle: isize) {
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
        };
        unsafe {
            let _ = SetWindowDisplayAffinity(
                HWND(handle as *mut std::ffi::c_void),
                WDA_EXCLUDEFROMCAPTURE,
            );
        }
    }

    fn mouse_scroll_target(&self, logical_x: f64, logical_y: f64) -> Option<u64> {
        let ref_scale = Self::primary_scale(&Self::raw_monitors().ok()?);
        let point = POINT {
            x: (logical_x * ref_scale).round() as i32,
            y: (logical_y * ref_scale).round() as i32,
        };
        // SAFETY: WindowFromPoint accepts a screen coordinate and returns an opaque HWND.
        let hwnd = unsafe { WindowFromPoint(point) };
        (!hwnd.0.is_null()).then_some(hwnd.0 as usize as u64)
    }

    fn send_mouse_scroll(
        &self,
        target: Option<u64>,
        logical_x: f64,
        logical_y: f64,
        delta: i32,
        horizontal: bool,
    ) -> PlatformResult<()> {
        let target =
            target.ok_or_else(|| PlatformError::WindowOp("no scroll target found".into()))?;
        let hwnd = HWND(target as usize as *mut std::ffi::c_void);
        let ref_scale = Self::primary_scale(&Self::raw_monitors()?);
        let x = (logical_x * ref_scale).round() as i32;
        let y = (logical_y * ref_scale).round() as i32;
        let coordinates = u32::from(x as u16) | (u32::from(y as u16) << 16);
        let wheel_delta = usize::from(delta as u16) << 16;
        let message = if horizontal {
            WM_MOUSEHWHEEL
        } else {
            WM_MOUSEWHEEL
        };
        // SAFETY: The wheel message carries packed integers, and we validate the target HWND.
        unsafe {
            let mut pid = 0;
            if GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0 || pid == GetCurrentProcessId() {
                return Err(PlatformError::WindowOp(
                    "scroll target is unavailable".into(),
                ));
            }
            PostMessageW(
                hwnd,
                message,
                WPARAM(wheel_delta),
                LPARAM(coordinates as isize),
            )
            .map_err(|err| PlatformError::WindowOp(err.to_string()))
        }
    }

    fn get_foreground_window(&self) -> Option<u64> {
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.0.is_null() {
                None
            } else {
                Some(hwnd.0 as usize as u64)
            }
        }
    }

    fn restore_foreground_window(&self, handle: u64) {
        if handle == 0 {
            return;
        }
        unsafe {
            let hwnd = HWND(handle as usize as *mut std::ffi::c_void);
            if IsWindowVisible(hwnd).as_bool() {
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }

    fn open_url(&self, url: &str) -> PlatformResult<()> {
        let url = HSTRING::from(url);
        // SAFETY: ShellExecute receives a valid, null-terminated URL. Balance COM initialization
        // only if this call added a reference to the thread's apartment.
        let result = unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let result = ShellExecuteW(
                HWND::default(),
                w!("open"),
                &url,
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
            if com.is_ok() {
                CoUninitialize();
            }
            result.0 as isize
        };
        if result > 32 {
            Ok(())
        } else {
            Err(PlatformError::WindowOp(format!(
                "ShellExecuteW error {result}"
            )))
        }
    }

    fn set_window_click_through(&self, native_handle: isize, enabled: bool) -> PlatformResult<()> {
        if native_handle == 0 {
            return Err(PlatformError::WindowOp("null HWND".into()));
        }
        unsafe {
            let hwnd = HWND(native_handle as *mut std::ffi::c_void);
            let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let updated = if enabled {
                current | (WS_EX_TRANSPARENT.0 as isize) | (WS_EX_LAYERED.0 as isize)
            } else {
                current & !(WS_EX_TRANSPARENT.0 as isize)
            };
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, updated);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
        Ok(())
    }

    fn set_window_opacity(&self, native_handle: isize, opacity: f64) -> PlatformResult<()> {
        if native_handle == 0 {
            return Err(PlatformError::WindowOp("null HWND".into()));
        }
        let clamped = opacity.clamp(0.15, 1.0);
        let alpha = (clamped * 255.0).round().clamp(38.0, 255.0) as u8;
        unsafe {
            let hwnd = HWND(native_handle as *mut std::ffi::c_void);
            let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if alpha < 255 {
                if (current & (WS_EX_LAYERED.0 as isize)) == 0 {
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, current | (WS_EX_LAYERED.0 as isize));
                }
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
            } else if (current & (WS_EX_LAYERED.0 as isize)) != 0 {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            }
        }
        Ok(())
    }

    fn position_overlay_window(
        &self,
        native_handle: isize,
        bounds: PhysicalRect,
    ) -> PlatformResult<()> {
        if native_handle == 0 {
            return Err(PlatformError::WindowOp("null HWND".into()));
        }
        unsafe {
            let hwnd = HWND(native_handle as *mut std::ffi::c_void);
            let w = bounds.width.max(1) as i32;
            let h = bounds.height.max(1) as i32;
            // Apply atomically across negative-coord / mixed-DPI virtual desktop.
            // If crossing monitors triggers WM_DPICHANGED rescaling on the first call,
            // a second SetWindowPos enforces the exact physical virtual screen bounds.
            for _ in 0..2 {
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, bounds.x, bounds.y, w, h, SWP_SHOWWINDOW);
                let mut actual = RECT::default();
                if GetWindowRect(hwnd, &mut actual).is_ok()
                    && actual.left == bounds.x
                    && actual.top == bounds.y
                    && (actual.right - actual.left) == w
                    && (actual.bottom - actual.top) == h
                {
                    break;
                }
            }
        }
        Ok(())
    }

    fn clipboard_write_image(&self, image: &RgbaImage) -> PlatformResult<()> {
        let png_bytes = image.to_png_bytes().map_err(PlatformError::Clipboard)?;
        let dib_bytes = encode_rgba_as_cf_dib(image);

        unsafe {
            open_clipboard_with_retry()?;
            let result = (|| -> PlatformResult<()> {
                EmptyClipboard().map_err(|e| PlatformError::Clipboard(e.to_string()))?;

                // 1. Write PNG format for transparency-aware apps
                let png_fmt = RegisterClipboardFormatW(w!("PNG"));
                if png_fmt != 0 {
                    set_clipboard_bytes(png_fmt, &png_bytes)?;
                }

                // 2. Write CF_DIB (32-bit BGRA) for maximum compatibility with native Windows apps
                set_clipboard_bytes(CF_DIB.0 as u32, &dib_bytes)?;
                Ok(())
            })();
            let _ = CloseClipboard();
            result
        }
    }

    fn clipboard_write_text(&self, text: &str) -> PlatformResult<()> {
        let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes: &[u8] =
            unsafe { std::slice::from_raw_parts(utf16.as_ptr() as *const u8, utf16.len() * 2) };
        unsafe {
            open_clipboard_with_retry()?;
            let result = (|| -> PlatformResult<()> {
                EmptyClipboard().map_err(|e| PlatformError::Clipboard(e.to_string()))?;
                set_clipboard_bytes(CF_UNICODETEXT.0 as u32, bytes)?;
                Ok(())
            })();
            let _ = CloseClipboard();
            result
        }
    }

    fn clipboard_read(&self) -> PlatformResult<Option<ClipboardPayload>> {
        unsafe {
            open_clipboard_with_retry()?;
            let result = (|| -> PlatformResult<Option<ClipboardPayload>> {
                // 1. Try PNG clipboard format first
                let png_fmt = RegisterClipboardFormatW(w!("PNG"));
                if png_fmt != 0 && IsClipboardFormatAvailable(png_fmt).is_ok() {
                    if let Some(bytes) = read_clipboard_bytes(png_fmt) {
                        if let Ok(img) = RgbaImage::from_png_bytes(&bytes) {
                            return Ok(Some(ClipboardPayload::Image(img)));
                        }
                    }
                }

                // 2. Try CF_DIBV5 (used by Chromium, Snipping Tool, Paint, WeChat)
                if IsClipboardFormatAvailable(CF_DIBV5.0 as u32).is_ok() {
                    if let Some(bytes) = read_clipboard_bytes(CF_DIBV5.0 as u32) {
                        if let Some(img) = decode_cf_dib(&bytes) {
                            return Ok(Some(ClipboardPayload::Image(img)));
                        }
                    }
                }

                // 3. Try CF_DIB
                if IsClipboardFormatAvailable(CF_DIB.0 as u32).is_ok() {
                    if let Some(bytes) = read_clipboard_bytes(CF_DIB.0 as u32) {
                        if let Some(img) = decode_cf_dib(&bytes) {
                            return Ok(Some(ClipboardPayload::Image(img)));
                        }
                    }
                }

                // 3. Try CF_HDROP (copied file list for M3 File Pin)
                if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() {
                    if let Ok(handle) = GetClipboardData(CF_HDROP.0 as u32) {
                        if !handle.0.is_null() {
                            let hdrop = HDROP(handle.0);
                            let count = DragQueryFileW(hdrop, u32::MAX, None);
                            let mut paths = Vec::with_capacity(count as usize);
                            for idx in 0..count {
                                let len = DragQueryFileW(hdrop, idx, None);
                                if len > 0 {
                                    let mut buf = vec![0u16; (len + 1) as usize];
                                    let copied =
                                        DragQueryFileW(hdrop, idx, Some(&mut buf)) as usize;
                                    let path = OsString::from_wide(&buf[..copied])
                                        .to_string_lossy()
                                        .into_owned();
                                    if !path.is_empty() {
                                        paths.push(path);
                                    }
                                }
                            }
                            if !paths.is_empty() {
                                return Ok(Some(ClipboardPayload::Files(paths)));
                            }
                        }
                    }
                }

                // 4. Try CF_UNICODETEXT
                if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok() {
                    if let Some(bytes) = read_clipboard_bytes(CF_UNICODETEXT.0 as u32) {
                        if bytes.len() >= 2 {
                            let u16_slice = std::slice::from_raw_parts(
                                bytes.as_ptr() as *const u16,
                                bytes.len() / 2,
                            );
                            let end = u16_slice
                                .iter()
                                .position(|&c| c == 0)
                                .unwrap_or(u16_slice.len());
                            let text = String::from_utf16_lossy(&u16_slice[..end]);
                            if !text.is_empty() {
                                return Ok(Some(ClipboardPayload::Text(text)));
                            }
                        }
                    }
                }

                Ok(None)
            })();
            let _ = CloseClipboard();
            result
        }
    }

    fn recognize_text_offline(
        &self,
        image: &RgbaImage,
        language_hint: &str,
    ) -> PlatformResult<OcrResult> {
        windows_ocr::recognize_text_winrt(image, language_hint)
    }

    fn available_ocr_languages(&self) -> Vec<String> {
        windows_ocr::available_ocr_languages()
    }

    fn list_tts_voices(&self) -> PlatformResult<Vec<TtsVoiceInfo>> {
        windows_tts::list_tts_voices()
    }

    fn speak_text(&self, text: &str, voice: Option<&str>) -> PlatformResult<()> {
        windows_tts::speak_text(text, voice)
    }

    fn stop_speaking(&self) -> PlatformResult<()> {
        windows_tts::stop_speaking()
    }

    fn export_tts_wav(
        &self,
        text: &str,
        voice: Option<&str>,
        out_path: &Path,
    ) -> PlatformResult<usize> {
        windows_tts::export_tts_wav(text, voice, out_path)
    }

    fn list_audio_devices(&self) -> Vec<AudioDeviceInfo> {
        windows_audio::list_audio_devices()
    }

    fn permissions(&self) -> PlatformPermissions {
        PlatformPermissions {
            platform: "windows".to_string(),
            arch: std::env::consts::ARCH.to_string(),
            screen_recording: PermissionState::NotRequired,
            accessibility: PermissionState::NotRequired,
            microphone: PermissionState::NotDetermined,
        }
    }

    fn request_screen_recording_permission(&self) -> PlatformResult<PermissionState> {
        Ok(PermissionState::NotRequired)
    }
}

unsafe fn open_clipboard_with_retry() -> PlatformResult<()> {
    for _ in 0..5 {
        if OpenClipboard(HWND::default()).is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(12));
    }
    Err(PlatformError::Clipboard(
        "OpenClipboard failed (busy)".into(),
    ))
}

unsafe fn set_clipboard_bytes(format: u32, data: &[u8]) -> PlatformResult<()> {
    let hglobal: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, data.len())
        .map_err(|e| PlatformError::Clipboard(format!("GlobalAlloc: {e}")))?;
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        let _ = GlobalFree(hglobal);
        return Err(PlatformError::Clipboard("GlobalLock returned null".into()));
    }
    ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
    let _ = GlobalUnlock(hglobal);

    if SetClipboardData(format, HANDLE(hglobal.0)).is_err() {
        let _ = GlobalFree(hglobal);
        return Err(PlatformError::Clipboard("SetClipboardData failed".into()));
    }
    Ok(())
}

unsafe fn read_clipboard_bytes(format: u32) -> Option<Vec<u8>> {
    let handle = GetClipboardData(format).ok()?;
    if handle.0.is_null() {
        return None;
    }
    let hglobal = HGLOBAL(handle.0);
    let size = GlobalSize(hglobal);
    if size == 0 {
        return None;
    }
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        return None;
    }
    let slice = std::slice::from_raw_parts(ptr as *const u8, size);
    let out = slice.to_vec();
    let _ = GlobalUnlock(hglobal);
    Some(out)
}

fn encode_rgba_as_cf_dib(img: &RgbaImage) -> Vec<u8> {
    let header_size = size_of::<BITMAPINFOHEADER>();
    let pixel_bytes = (img.width as usize) * (img.height as usize) * 4;
    let mut out = Vec::with_capacity(header_size + pixel_bytes);

    let header = BITMAPINFOHEADER {
        biSize: header_size as u32,
        biWidth: img.width as i32,
        // Positive height = standard bottom-up DIB for maximum Win32 app compatibility
        biHeight: img.height as i32,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: pixel_bytes as u32,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };

    let header_bytes = unsafe {
        std::slice::from_raw_parts(&header as *const BITMAPINFOHEADER as *const u8, header_size)
    };
    out.extend_from_slice(header_bytes);

    let w = img.width as usize;
    let h = img.height as usize;
    for y in (0..h).rev() {
        let row = &img.pixels[y * w * 4..(y + 1) * w * 4];
        for x in 0..w {
            let i = x * 4;
            // RGBA -> BGRA
            out.push(row[i + 2]);
            out.push(row[i + 1]);
            out.push(row[i]);
            out.push(row[i + 3]);
        }
    }
    out
}

fn decode_cf_dib(bytes: &[u8]) -> Option<RgbaImage> {
    if bytes.len() < size_of::<BITMAPINFOHEADER>() {
        return None;
    }
    // Wrap DIB with a 14-byte BMP file header and delegate decoding to `image` crate
    // so 24bpp, 32bpp, BI_BITFIELDS, top-down, and bottom-up DIBs all work cleanly.
    let header_size = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if header_size < 40 || header_size > bytes.len() {
        return None;
    }
    let compression = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let bit_count = u16::from_le_bytes([bytes[14], bytes[15]]);
    let clr_used = u32::from_le_bytes([bytes[32], bytes[33], bytes[34], bytes[35]]) as usize;
    let color_table_bytes = if clr_used > 0 {
        clr_used * 4
    } else if bit_count <= 8 {
        (1usize << bit_count) * 4
    } else if compression == 3 && header_size == 40 {
        12
    } else {
        0
    };
    let pixel_offset = (14 + header_size + color_table_bytes) as u32;
    let file_size = (14 + bytes.len()) as u32;

    let mut bmp = Vec::with_capacity(file_size as usize);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&pixel_offset.to_le_bytes());
    bmp.extend_from_slice(bytes);

    let dyn_img = image::load_from_memory_with_format(&bmp, image::ImageFormat::Bmp).ok()?;
    let rgba = dyn_img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut raw = rgba.into_raw();
    // Many Windows apps place 32-bit XRGB DIBs with alpha=0 on every pixel; normalize to opaque.
    let all_zero_alpha = !raw.is_empty() && raw.as_chunks::<4>().0.iter().all(|px| px[3] == 0);
    if all_zero_alpha {
        for px in raw.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }
    Some(RgbaImage::new(w, h, raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn black_frame_detector_distinguishes_blank_and_lit_frames() {
        let all_black = vec![0u8; 64 * 64 * 4];
        assert!(is_image_completely_black(&all_black));

        let mut opaque_black = vec![0u8; 64 * 64 * 4];
        for px in opaque_black.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        assert!(is_image_completely_black(&opaque_black));

        opaque_black[400] = 18;
        assert!(!is_image_completely_black(&opaque_black));
        assert!(is_image_completely_black(&[]));
    }

    #[test]
    fn dib_round_trip_preserves_dimensions_and_rgb() {
        let mut src = RgbaImage::new_filled(8, 6, [12, 180, 240, 255]);
        src.set_pixel(0, 0, [255, 0, 0, 255]);
        src.set_pixel(7, 5, [0, 255, 0, 255]);

        let dib = encode_rgba_as_cf_dib(&src);
        let decoded = decode_cf_dib(&dib).expect("decode DIB");
        assert_eq!(decoded.width, 8);
        assert_eq!(decoded.height, 6);
        assert_eq!(decoded.get_pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(decoded.get_pixel(7, 5), Some([0, 255, 0, 255]));
        assert_eq!(decoded.get_pixel(3, 3), Some([12, 180, 240, 255]));
    }

    #[test]
    fn windows_enumerate_monitors_and_windows_smoke() {
        let backend = WindowsBackend::new();
        let monitors = backend.enumerate_monitors().expect("enumerate_monitors");
        assert!(!monitors.is_empty(), "expected at least one display");
        for m in &monitors {
            assert!(m.physical_width > 0 && m.physical_height > 0);
            assert!(m.scale_factor > 0.0);
        }
        let _windows = backend
            .enumerate_visible_windows()
            .expect("enumerate_visible_windows");
    }

    #[test]
    #[ignore = "requires an unlocked interactive Windows desktop session"]
    fn live_windows_capture_all_monitors() {
        let backend = WindowsBackend::new();
        let monitors = backend.enumerate_monitors().expect("enumerate_monitors");
        let t0 = std::time::Instant::now();
        let snapshots = backend
            .capture_all_monitors()
            .expect("capture_all_monitors");
        let snap_ms = t0.elapsed().as_millis();

        assert_eq!(snapshots.len(), monitors.len());
        for snap in &snapshots {
            assert_eq!(snap.image.width, snap.monitor.physical_width);
            assert_eq!(snap.image.height, snap.monitor.physical_height);
            assert_eq!(
                snap.image.pixels.len(),
                (snap.image.width as usize) * (snap.image.height as usize) * 4
            );
        }
        println!(
            "[LIVE CAPTURE] captured {} monitor(s) in {} ms",
            snapshots.len(),
            snap_ms
        );
    }
}
