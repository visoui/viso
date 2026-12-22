//! The scheme the `viso::appearance` natives ask the app to draw in, and the
//! material they ask it to show behind its windows.
//!
//! The app installs a [`HostAppearance`]; every view host built after gets
//! an appearance service forwarding into it. An ask waits there until the
//! app applies it, before the frame's state settles.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use viso_behavior::native::{Appearance, WindowMaterial};
use viso_ui::adaptive::ColorScheme;

thread_local! {
    static INSTALLED: RefCell<Option<Rc<HostAppearance>>> = const { RefCell::new(None) };
}

/// Installs `appearance` as the one the views of this thread built from now
/// on ask; `None` leaves them none, so their appearance natives fail.
pub fn install_appearance(appearance: Option<Rc<HostAppearance>>) {
    INSTALLED.with(|installed| *installed.borrow_mut() = appearance);
}

/// The appearance service of a view host built now, when one is installed.
pub(crate) fn service() -> Option<Box<dyn Appearance>> {
    INSTALLED.with(|installed| {
        let appearance = installed.borrow().clone()?;
        Some(Box::new(Shared(appearance)) as Box<dyn Appearance>)
    })
}

/// The scheme and the window material views asked for between the app's
/// frames.
#[derive(Debug, Default)]
pub struct HostAppearance {
    asked: Cell<Option<Option<ColorScheme>>>,
    material: Cell<Option<WindowMaterial>>,
    blur: Cell<Option<Option<f32>>>,
}

impl HostAppearance {
    /// The scheme asked since the last call, the last ask winning:
    /// `Some(None)` to follow the system again.
    pub fn take_asked(&self) -> Option<Option<ColorScheme>> {
        self.asked.take()
    }

    /// The window material asked since the last call, the last ask winning.
    pub fn take_material(&self) -> Option<WindowMaterial> {
        self.material.take()
    }

    /// The blur radius asked since the last call, the last ask winning:
    /// `Some(None)` for the system's radius again.
    pub fn take_blur(&self) -> Option<Option<f32>> {
        self.blur.take()
    }

    /// Whether an ask waits for the app.
    pub fn is_pending(&self) -> bool {
        let material = self.material.take();
        let pending = material.is_some() || self.asked.get().is_some() || self.blur.get().is_some();
        self.material.set(material);
        pending
    }
}

/// A view host's appearance service.
struct Shared(Rc<HostAppearance>);

impl Appearance for Shared {
    fn set_color_scheme(&mut self, scheme: Option<ColorScheme>) {
        self.0.asked.set(Some(scheme));
    }

    fn set_window_material(&mut self, material: WindowMaterial) {
        self.0.material.set(Some(material));
    }

    fn set_window_blur(&mut self, radius: Option<f32>) {
        self.0.blur.set(Some(radius));
    }
}
