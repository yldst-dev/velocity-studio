use std::sync::Arc;

use gpui_kit::Window;
#[cfg(target_os = "macos")]
use raw_window_handle::HasDisplayHandle;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use vel_gpu::{GpuContext, GpuError, SurfacePresenter};

#[cfg(target_os = "macos")]
static MACOS_UNDERLAY_VIEW_PTR: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(target_os = "macos")]
pub fn create_underlay_presenter(
    ctx: Arc<GpuContext>,
    window: &Window,
) -> Result<(SurfacePresenter, (u32, u32)), GpuError> {
    use std::ptr::NonNull;
    use std::sync::atomic::Ordering;

    use objc2::rc::Retained;
    use objc2::{MainThreadOnly, Message};
    use objc2_app_kit::{NSAutoresizingMaskOptions, NSColor, NSView, NSWindowOrderingMode};
    use objc2_foundation::MainThreadMarker;
    use wgpu::rwh::{AppKitWindowHandle, RawDisplayHandle, RawWindowHandle as WgpuRwh};

    let mtm = MainThreadMarker::new().ok_or_else(|| {
        GpuError::DeviceRequest("Must initialize macOS underlay on main thread".to_string())
    })?;

    let raw_display = HasDisplayHandle::display_handle(window)
        .map_err(|err| GpuError::DeviceRequest(err.to_string()))?
        .as_raw();
    let raw_window = HasWindowHandle::window_handle(window)
        .map_err(|err| GpuError::DeviceRequest(err.to_string()))?
        .as_raw();

    let RawWindowHandle::AppKit(appkit_handle) = raw_window else {
        return Err(GpuError::DeviceRequest(
            "Expected AppKit window handle".to_string(),
        ));
    };

    let gpui_view: &NSView = unsafe {
        appkit_handle
            .ns_view
            .as_ptr()
            .cast::<NSView>()
            .as_ref()
            .ok_or_else(|| GpuError::DeviceRequest("Null NSView pointer".to_string()))?
    };

    let ns_window = gpui_view
        .window()
        .ok_or_else(|| GpuError::DeviceRequest("NSView has no parent NSWindow".to_string()))?;
    ns_window.setOpaque(false);
    ns_window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
        0.0, 0.0, 0.0, 0.0001,
    )));

    let raw_scale = ns_window.backingScaleFactor();
    let scale = if raw_scale.is_finite() {
        raw_scale.clamp(1.0, 8.0)
    } else {
        1.0
    };
    let container_view = ns_window
        .contentView()
        .unwrap_or_else(|| gpui_view.retain());
    let gpui_target_view = unsafe { gpui_view.superview() }.map(|_| gpui_view);

    let layout_rect = container_view.bounds();
    let actual_w = clamp_surface_dim(layout_rect.size.width * scale);
    let actual_h = clamp_surface_dim(layout_rect.size.height * scale);

    container_view.setWantsLayer(true);
    let underlay_view: Retained<NSView> = NSView::initWithFrame(NSView::alloc(mtm), layout_rect);
    underlay_view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    underlay_view.setWantsLayer(true);

    container_view.addSubview_positioned_relativeTo(
        &underlay_view,
        NSWindowOrderingMode::Below,
        gpui_target_view,
    );

    if let Some(layer) = gpui_view.layer() {
        layer.setOpaque(false);
        layer.setZPosition(10.0);
    }

    let underlay_ptr = NonNull::from(&*underlay_view).cast();
    MACOS_UNDERLAY_VIEW_PTR.store(underlay_ptr.as_ptr() as usize, Ordering::Release);

    let wgpu_display = match raw_display {
        raw_window_handle::RawDisplayHandle::AppKit(_) => {
            RawDisplayHandle::AppKit(wgpu::rwh::AppKitDisplayHandle::new())
        }
        _ => RawDisplayHandle::AppKit(wgpu::rwh::AppKitDisplayHandle::new()),
    };
    let underlay_handle = WgpuRwh::AppKit(AppKitWindowHandle::new(underlay_ptr));

    let surface = unsafe {
        ctx.instance
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(wgpu_display),
                raw_window_handle: underlay_handle,
            })
    }
    .map_err(|err| GpuError::DeviceRequest(err.to_string()))?;
    let presenter = SurfacePresenter::new_for_surface(ctx, surface, actual_w, actual_h)?;

    if let Some(layer) = underlay_view.layer() {
        layer.setZPosition(-100.0);
        if let Some(sublayers) = unsafe { layer.sublayers() } {
            for sub in sublayers {
                sub.setZPosition(-100.0);
            }
        }
    }

    Ok((presenter, (actual_w, actual_h)))
}

#[cfg(target_os = "macos")]
pub fn sync_underlay_layout(window: &Window) -> Option<(u32, u32)> {
    use objc2_app_kit::NSView;
    use std::sync::atomic::Ordering;

    let raw_window = HasWindowHandle::window_handle(window).ok()?.as_raw();
    let RawWindowHandle::AppKit(appkit_handle) = raw_window else {
        return None;
    };
    let gpui_view: &NSView = unsafe { appkit_handle.ns_view.as_ptr().cast::<NSView>().as_ref()? };
    let ns_window = gpui_view.window()?;
    let raw_scale = ns_window.backingScaleFactor();
    let scale = if raw_scale.is_finite() {
        raw_scale.clamp(1.0, 8.0)
    } else {
        1.0
    };
    let container_bounds = unsafe { gpui_view.superview() }
        .map(|p| p.bounds())
        .unwrap_or_else(|| gpui_view.bounds());

    let ptr = MACOS_UNDERLAY_VIEW_PTR.load(Ordering::Acquire);
    if ptr != 0 {
        let underlay: &NSView = unsafe { &*(ptr as *const NSView) };
        underlay.setFrame(container_bounds);
        if let Some(layer) = underlay.layer() {
            layer.setZPosition(-100.0);
            if let Some(sublayers) = unsafe { layer.sublayers() } {
                for sub in sublayers {
                    sub.setZPosition(-100.0);
                }
            }
        }
    }
    if let Some(layer) = gpui_view.layer() {
        layer.setOpaque(false);
        layer.setZPosition(10.0);
    }

    let phys_w = clamp_surface_dim(container_bounds.size.width * scale);
    let phys_h = clamp_surface_dim(container_bounds.size.height * scale);
    Some((phys_w, phys_h))
}

#[cfg(target_os = "macos")]
fn clamp_surface_dim(value: f64) -> u32 {
    if value.is_finite() {
        value.round().clamp(1.0, 16_384.0) as u32
    } else {
        1
    }
}

#[cfg(target_os = "windows")]
static WINDOWS_UNDERLAY_HWND: std::sync::atomic::AtomicIsize =
    std::sync::atomic::AtomicIsize::new(0);

#[cfg(target_os = "windows")]
pub fn create_underlay_presenter(
    ctx: Arc<GpuContext>,
    window: &Window,
) -> Result<(SurfacePresenter, (u32, u32)), GpuError> {
    use std::num::NonZeroIsize;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::Ordering;

    use wgpu::rwh::{RawDisplayHandle, RawWindowHandle as WgpuRwh, Win32WindowHandle};
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, GetClientRect, HWND_BOTTOM, SWP_NOACTIVATE, SetWindowPos, WS_CHILD,
        WS_CLIPSIBLINGS, WS_DISABLED, WS_VISIBLE,
    };

    let raw_window = HasWindowHandle::window_handle(window)
        .map_err(|err| GpuError::DeviceRequest(err.to_string()))?
        .as_raw();
    let RawWindowHandle::Win32(parent_handle) = raw_window else {
        return Err(GpuError::DeviceRequest(
            "Expected Win32 window handle".to_string(),
        ));
    };

    let parent_hwnd = parent_handle.hwnd.get() as HWND;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 1280,
        bottom: 720,
    };
    unsafe {
        GetClientRect(parent_hwnd, &mut rect);
    }
    let w = (rect.right - rect.left).max(1) as u32;
    let h = (rect.bottom - rect.top).max(1) as u32;

    let class_name: Vec<u16> = "STATIC\0".encode_utf16().collect();
    let title: Vec<u16> = "\0".encode_utf16().collect();
    let hinstance = unsafe { GetModuleHandleW(null()) };
    let child_hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_DISABLED,
            0,
            0,
            w as i32,
            h as i32,
            parent_hwnd,
            null_mut(),
            hinstance,
            null(),
        )
    };
    let target_hwnd = if child_hwnd.is_null() {
        parent_hwnd
    } else {
        unsafe {
            SetWindowPos(
                child_hwnd,
                HWND_BOTTOM,
                0,
                0,
                w as i32,
                h as i32,
                SWP_NOACTIVATE,
            );
        }
        WINDOWS_UNDERLAY_HWND.store(child_hwnd as isize, Ordering::Release);
        child_hwnd
    };

    let nz_hwnd = NonZeroIsize::new(target_hwnd as isize)
        .ok_or_else(|| GpuError::DeviceRequest("Invalid HWND".to_string()))?;
    let mut child_rwh = Win32WindowHandle::new(nz_hwnd);
    child_rwh.hinstance = NonZeroIsize::new(hinstance as isize);

    let surface = unsafe {
        ctx.instance
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(RawDisplayHandle::Windows(
                    wgpu::rwh::WindowsDisplayHandle::new(),
                )),
                raw_window_handle: WgpuRwh::Win32(child_rwh),
            })
    }
    .map_err(|err| GpuError::DeviceRequest(err.to_string()))?;
    let presenter = SurfacePresenter::new_for_surface(ctx, surface, w, h)?;
    Ok((presenter, (w, h)))
}

#[cfg(target_os = "windows")]
pub fn sync_underlay_layout(window: &Window) -> Option<(u32, u32)> {
    use std::sync::atomic::Ordering;
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClientRect, HWND_BOTTOM, SWP_NOACTIVATE, SetWindowPos,
    };

    let raw_window = HasWindowHandle::window_handle(window).ok()?.as_raw();
    let RawWindowHandle::Win32(win32_handle) = raw_window else {
        return None;
    };
    let parent_hwnd = win32_handle.hwnd.get() as HWND;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if unsafe { GetClientRect(parent_hwnd, &mut rect) } == 0 {
        return None;
    }
    let width = (rect.right - rect.left).max(1);
    let height = (rect.bottom - rect.top).max(1);
    let child_raw = WINDOWS_UNDERLAY_HWND.load(Ordering::Acquire);
    if child_raw != 0 {
        unsafe {
            SetWindowPos(
                child_raw as HWND,
                HWND_BOTTOM,
                0,
                0,
                width,
                height,
                SWP_NOACTIVATE,
            );
        }
    }
    Some((width as u32, height as u32))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn create_underlay_presenter(
    _ctx: Arc<GpuContext>,
    _window: &Window,
) -> Result<(SurfacePresenter, (u32, u32)), GpuError> {
    Err(GpuError::DeviceRequest(
        "Underlay presenter requires macOS or Windows".to_string(),
    ))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn sync_underlay_layout(window: &Window) -> Option<(u32, u32)> {
    let size = window.viewport_size();
    let raw_scale = window.scale_factor();
    let scale = if raw_scale.is_finite() {
        raw_scale.max(1.0)
    } else {
        1.0
    };
    Some((
        (f32::from(size.width) * scale).round().max(1.0) as u32,
        (f32::from(size.height) * scale).round().max(1.0) as u32,
    ))
}
