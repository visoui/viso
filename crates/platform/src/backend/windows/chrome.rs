//! A self-drawn caption: the client area reaches the window's top edge, so
//! the app draws its caption there, while the frame keeps its resize
//! borders, its shadow and snapping. The app's draggable regions hit-test
//! as the caption, so the system moves, maximizes on a double click and
//! opens its menu there; its maximize button hit-tests as the system's, so
//! Windows 11 shows its snap layouts over it, and its hover and press are
//! handed on to the app as pointer input.

use ::windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use ::windows::Win32::Graphics::Gdi::ScreenToClient;
use ::windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;
use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, HTCAPTION, HTCLIENT, HTMAXBUTTON, HTTOP, IsZoomed, NCCALCSIZE_PARAMS,
    SM_CXPADDEDBORDER, SM_CYFRAME, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SetWindowPos, WM_NCCALCSIZE, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN,
    WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE,
};

use super::WindowState;
use crate::control::WindowChrome;
use crate::event::{PointerButtons, PointerPhase};

/// The resize border along the window's top, in physical pixels.
fn top_border(dpi: u32) -> i32 {
    // SAFETY: plain metric queries.
    unsafe {
        GetSystemMetricsForDpi(SM_CYFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

fn self_drawn(state: &WindowState) -> bool {
    state.chrome.get() == WindowChrome::SelfDrawn
}

/// Whether the window is maximized and not fullscreen: the system then
/// places its frame past the screen's edges.
fn maximized(state: &WindowState, hwnd: HWND) -> bool {
    // SAFETY: a plain state query of our own live window.
    unsafe { IsZoomed(hwnd) }.as_bool() && state.fullscreen.borrow().is_none()
}

/// Ask the system to measure the frame again, after the window is made.
pub(super) fn frame_changed(state: &WindowState, hwnd: HWND) {
    if self_drawn(state) {
        // SAFETY: a frame recalculation of our own live window.
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }
}

/// `WM_NCCALCSIZE`: the system's frame less its caption. A maximized window
/// keeps its top inside the screen.
pub(super) fn calc_size(
    state: &WindowState,
    hwnd: HWND,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    if !self_drawn(state) || wparam.0 == 0 {
        return None;
    }
    // SAFETY: with `wparam` set, `lparam` points at this message's
    // `NCCALCSIZE_PARAMS`, which the default procedure fills in place and
    // which outlives the call.
    unsafe {
        let params = lparam.0 as *mut NCCALCSIZE_PARAMS;
        let top = (*params).rgrc[0].top;
        let done = DefWindowProcW(hwnd, WM_NCCALCSIZE, wparam, lparam);
        if done.0 != 0 {
            return Some(done);
        }
        (*params).rgrc[0].top = top;
        if maximized(state, hwnd) {
            (*params).rgrc[0].top += top_border(state.dpi.get());
        }
    }
    Some(LRESULT(0))
}

/// The client point of a screen point packed in `lparam`.
fn client_point(hwnd: HWND, lparam: LPARAM) -> POINT {
    let v = lparam.0 as usize;
    let mut pt = POINT {
        x: i32::from((v & 0xFFFF) as u16 as i16),
        y: i32::from(((v >> 16) & 0xFFFF) as u16 as i16),
    };
    // SAFETY: converting a screen point for our own live window.
    let _ = unsafe { ScreenToClient(hwnd, &mut pt) };
    pt
}

/// `WM_NCHITTEST`: the system's borders, a top resize band over the
/// client, the app's maximize button and draggable regions, and the client.
pub(super) fn hit_test(
    state: &WindowState,
    hwnd: HWND,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    if !self_drawn(state) {
        return None;
    }
    // SAFETY: the default hit test of our own live window.
    let system = unsafe { DefWindowProcW(hwnd, WM_NCHITTEST, wparam, lparam) };
    if system.0 != HTCLIENT as isize {
        return Some(system);
    }
    let pt = client_point(hwnd, lparam);
    let hit = |code: u32| Some(LRESULT(code as isize));
    if pt.y < top_border(state.dpi.get())
        && !maximized(state, hwnd)
        && state.fullscreen.borrow().is_none()
    {
        return hit(HTTOP);
    }
    let (x, y) = state.logical_point(pt.x, pt.y);
    let within =
        |r: &crate::LogicalRect| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
    if state.maximize.get().as_ref().is_some_and(within) {
        return hit(HTMAXBUTTON);
    }
    if state.drag.borrow().iter().any(within) {
        return hit(HTCAPTION);
    }
    hit(HTCLIENT)
}

/// The mouse over the non-client maximize button: handed to the app as
/// pointer input at the button, so it shows its hover and hears its press,
/// and kept from the system, which would draw a button of its own.
pub(super) fn nc_mouse(
    state: &WindowState,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    if !self_drawn(state) {
        return None;
    }
    let on_button = wparam.0 as u32 == HTMAXBUTTON;
    match msg {
        WM_NCMOUSELEAVE => {
            state.nc_tracking.set(false);
            if state.over_maximize.replace(false) {
                let (x, y) = state.last_mouse.get();
                let at = state.physical_point(x, y);
                super::proc::mouse(state, at.x, at.y, state.buttons.get(), PointerPhase::Left);
            }
            None
        }
        WM_NCMOUSEMOVE if on_button => {
            if !state.nc_tracking.get() {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                // SAFETY: `track` is fully initialized for our own live window.
                if unsafe { TrackMouseEvent(&mut track) }.is_ok() {
                    state.nc_tracking.set(true);
                }
            }
            state.over_maximize.set(true);
            let pt = client_point(hwnd, lparam);
            super::proc::mouse(state, pt.x, pt.y, state.buttons.get(), PointerPhase::Moved);
            Some(LRESULT(0))
        }
        // Off the button, still outside the client: the app sees the
        // pointer move away from it.
        WM_NCMOUSEMOVE if state.over_maximize.replace(false) => {
            let pt = client_point(hwnd, lparam);
            super::proc::mouse(state, pt.x, pt.y, state.buttons.get(), PointerPhase::Moved);
            None
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if on_button => {
            let pt = client_point(hwnd, lparam);
            // The press captures the mouse: its release comes as client
            // input wherever it lands.
            super::proc::button(state, hwnd, pt.x, pt.y, PointerButtons::PRIMARY, true);
            Some(LRESULT(0))
        }
        WM_NCLBUTTONUP if on_button => {
            let pt = client_point(hwnd, lparam);
            super::proc::button(state, hwnd, pt.x, pt.y, PointerButtons::PRIMARY, false);
            Some(LRESULT(0))
        }
        _ => None,
    }
}
