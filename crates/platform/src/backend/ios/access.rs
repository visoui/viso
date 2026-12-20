//! The iOS accessibility bridge: the root view is a
//! UIAccessibility container holding one element per announced node.
//!
//! The bridge folds each [`SemanticsDelta`] the facade publishes into a
//! [`TreeMirror`] and keeps a `UIAccessibilityElement` per node id,
//! which keeps VoiceOver's cursor in place across updates. A node's bounds are
//! in the space its own and its ancestors' transforms define; each element's
//! frame is that box composed into the view, set again only when the node
//! changed or the transforms above it did, so a scroll moves the frames of the
//! rows under the content without their nodes being resent. The first time an
//! assistive technology asks the view for its elements the bridge queues
//! [`AccessRequest::Activated`] and answers with none; the facade's next frame
//! sends the tree, and a layout-changed notification makes the technology ask
//! again. Layout containers are left out: UIKit reads a flat list in document
//! order. Activating or adjusting an element queues the action like any
//! input.

use std::collections::{HashMap, HashSet};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSString};
use objc2_ui_kit::{
    NSObjectUIAccessibilityAction, UIAccessibilityCustomAction, UIAccessibilityElement,
    UIAccessibilityIsSwitchControlRunning, UIAccessibilityIsVoiceOverRunning,
    UIAccessibilityLayoutChangedNotification, UIAccessibilityPageScrolledNotification,
    UIAccessibilityPostNotification, UIAccessibilityScrollDirection,
    UIAccessibilityTraitAdjustable, UIAccessibilityTraitButton, UIAccessibilityTraitImage,
    UIAccessibilityTraitLink, UIAccessibilityTraitNotEnabled, UIAccessibilityTraitSearchField,
    UIAccessibilityTraitSelected, UIAccessibilityTraitStaticText, UIAccessibilityTraits,
    UIResponder,
};

use super::view::VisoView;
use super::{LOOP, WINDOW, drive, guarded, push};
use crate::access_mirror::TreeMirror;
use crate::accessibility::{
    AccessAction, AccessNode, AccessRequest, SemanticsDelta, SemanticsId, SemanticsRect,
    SemanticsRole, SemanticsTransform,
};
use crate::backend::ios_translate::{
    ElementKind, announced, element_kind, page_status, scroll_actions, shows_selected, spoken_value,
};
use crate::event::RawEvent;

/// A node's element and the screen transform its frame was last set with.
struct Placed {
    element: Retained<AccessElement>,
    at: SemanticsTransform,
}

/// The bridge's state, in the loop.
pub(super) struct Access {
    /// An assistive technology asked for the elements, so the facade
    /// publishes.
    active: bool,
    mirror: TreeMirror,
    elements: HashMap<SemanticsId, Placed>,
    /// The announced elements in document order, as handed to UIKit.
    order: Option<Retained<NSArray>>,
    /// The viewport a scroll asked to turn a page, and whether up or down,
    /// until a delta shows it turned.
    paging: Option<(SemanticsId, bool)>,
}

impl Access {
    pub(super) fn new() -> Self {
        Self {
            active: false,
            mirror: TreeMirror::new(),
            elements: HashMap::new(),
            order: None,
            paging: None,
        }
    }

    /// Fold `delta` in and bring the elements up to date: the list again
    /// when what holds what changed, else just the changed nodes' elements
    /// and those under one that moved. Returns the focused element when the
    /// focus moved, what to say when a viewport a scroll asked for turned
    /// its page, and whether the list changed.
    fn apply(
        &mut self,
        view: &VisoView,
        delta: SemanticsDelta,
        scale: f64,
    ) -> (Option<Retained<AccessElement>>, Option<String>, bool) {
        let changes = self.mirror.apply(delta);
        let changed: HashSet<SemanticsId> = changes.changed.into_iter().collect();
        let status = match self.paging {
            Some((id, vertical)) if changed.contains(&id) => {
                self.paging = None;
                self.mirror
                    .get(id)
                    .and_then(|node| page_status(node, vertical))
            }
            _ => None,
        };
        let Self {
            mirror, elements, ..
        } = self;
        for id in &changes.removed {
            elements.remove(id);
        }
        // A node turning announced or not changes the list as much as one
        // coming or going.
        let relisted = changes.restructured
            || self.order.is_none()
            || changed.iter().any(|id| {
                mirror
                    .get(*id)
                    .is_some_and(|node| announced(node.role) != elements.contains_key(id))
            });
        if !relisted {
            let mut refresh = |node: &AccessNode, at: SemanticsTransform, resent: bool| {
                let Some(placed) = elements.get_mut(&node.id) else {
                    return;
                };
                if resent {
                    placed.element.describe(node);
                }
                if resent || placed.at != at {
                    placed.at = at;
                    placed.element.place(at.rect(node.bounds), scale);
                }
            };
            for &id in &changes.moved {
                mirror.walk_placed_from(id, |node, _, at| {
                    refresh(node, at, changed.contains(&node.id))
                });
            }
            for &id in &changed {
                if changes.moved.contains(&id) {
                    continue;
                }
                if let Some(node) = mirror.get(id) {
                    refresh(node, mirror.placed(id), true);
                }
            }
            let focus = changes
                .focus_moved
                .then(|| Some(self.elements.get(&self.mirror.focus())?.element.clone()))
                .flatten();
            return (focus, status, false);
        }
        let mut order = Vec::with_capacity(elements.len());
        mirror.walk_placed(|node, _, at| {
            let id = node.id;
            if !announced(node.role) {
                elements.remove(&id);
                return;
            }
            let mut fresh = false;
            let placed = elements.entry(id).or_insert_with(|| {
                fresh = true;
                Placed {
                    element: AccessElement::new(view, id),
                    at,
                }
            });
            let resent = fresh || changed.contains(&id);
            if resent {
                placed.element.describe(node);
            }
            if resent || placed.at != at {
                placed.at = at;
                placed.element.place(at.rect(node.bounds), scale);
            }
            order.push(placed.element.clone());
        });
        let refs: Vec<&AnyObject> = order.iter().map(|e| -> &AnyObject { e }).collect();
        self.order = Some(NSArray::from_slice(&refs));
        let focus = changes
            .focus_moved
            .then(|| {
                let placed = self.elements.get(&self.mirror.focus())?;
                Some(placed.element.clone())
            })
            .flatten();
        (focus, status, true)
    }
}

/// The view's elements for UIKit. The first ask activates the bridge.
pub(super) fn elements() -> Option<Retained<NSArray>> {
    let (order, activate) = LOOP.with(|l| {
        let Ok(mut access) = l.access.try_borrow_mut() else {
            return (None, false);
        };
        let activate = !access.active;
        access.active = true;
        (access.order.clone(), activate)
    });
    if activate {
        send(AccessRequest::Activated);
    }
    order
}

/// Publish `delta` if an assistive technology has asked for the elements.
pub(super) fn update(view: &VisoView, delta: SemanticsDelta) {
    let scale = view.contentScaleFactor();
    let Some((focus, status, relisted)) = LOOP.with(|l| {
        let mut access = l.access.borrow_mut();
        access.active.then(|| access.apply(view, delta, scale))
    }) else {
        return;
    };
    // UIKit reads a changed element's facts as they are; the list changing
    // or the focus moving is what it is told of.
    if relisted || focus.is_some() {
        let focus: Option<&AnyObject> = focus.as_deref().map(|e| -> &AnyObject { e });
        // SAFETY: the layout-changed notification takes the element to move
        // the cursor to, or nil; the constant is an immutable UIKit value.
        unsafe { UIAccessibilityPostNotification(UIAccessibilityLayoutChangedNotification, focus) };
    }
    if let Some(status) = status {
        let status = NSString::from_str(&status);
        let status: &AnyObject = &status;
        // SAFETY: the page-scrolled notification takes the string to speak;
        // the constant is an immutable UIKit value.
        unsafe {
            UIAccessibilityPostNotification(UIAccessibilityPageScrolledNotification, Some(status));
        };
    }
}

/// Stop publishing once no assistive technology that reads the elements
/// runs; the next ask activates the bridge again.
pub(super) fn assistive_technology_changed() {
    if UIAccessibilityIsVoiceOverRunning() || UIAccessibilityIsSwitchControlRunning() {
        return;
    }
    let was_active = LOOP.with(|l| {
        let mut access = l.access.borrow_mut();
        std::mem::replace(&mut *access, Access::new()).active
    });
    if was_active {
        send(AccessRequest::Deactivated);
    }
}

fn send(request: AccessRequest) {
    push(RawEvent::Accessibility {
        window: WINDOW,
        request,
    });
    drive();
}

/// The UIKit traits a node's element announces.
fn traits(node: &AccessNode) -> UIAccessibilityTraits {
    // SAFETY: the trait constants are immutable UIKit values.
    let (button, adjustable, text, image, link, selected, not_enabled, search) = unsafe {
        (
            UIAccessibilityTraitButton,
            UIAccessibilityTraitAdjustable,
            UIAccessibilityTraitStaticText,
            UIAccessibilityTraitImage,
            UIAccessibilityTraitLink,
            UIAccessibilityTraitSelected,
            UIAccessibilityTraitNotEnabled,
            UIAccessibilityTraitSearchField,
        )
    };
    let mut traits = match element_kind(node) {
        ElementKind::Button => button,
        ElementKind::Adjustable => adjustable,
        ElementKind::StaticText => text,
        ElementKind::Image => image,
        ElementKind::Link => link,
        ElementKind::Plain => 0,
    };
    if shows_selected(node) {
        traits |= selected;
    }
    if node.state.disabled {
        traits |= not_enabled;
    }
    if node.role == SemanticsRole::SearchField {
        traits |= search;
    }
    traits
}

define_class!(
    // SAFETY: UIAccessibilityElement is designed to be subclassed; the
    // element is initialized through its designated initializer in `new` and
    // has no `Drop` impl.
    #[unsafe(super(UIAccessibilityElement, UIResponder, objc2::runtime::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "VisoAccessElement"]
    #[ivars = SemanticsId]
    pub(super) struct AccessElement;

    unsafe impl NSObjectProtocol for AccessElement {}

    impl AccessElement {
        #[unsafe(method(accessibilityActivate))]
        fn activate(&self) -> bool {
            // Without a click handler UIKit falls back to a tap at the
            // element's center, which reaches the view as a touch.
            self.perform(AccessAction::Click)
        }

        #[unsafe(method(accessibilityIncrement))]
        fn increment(&self) {
            self.perform(AccessAction::Increment);
        }

        #[unsafe(method(accessibilityDecrement))]
        fn decrement(&self) {
            self.perform(AccessAction::Decrement);
        }

        #[unsafe(method(accessibilityScroll:))]
        fn scroll(&self, direction: UIAccessibilityScrollDirection) -> bool {
            self.turn_page(direction.0)
        }

        #[unsafe(method(visoRefresh:))]
        fn refresh(&self, _action: &AnyObject) -> bool {
            self.perform(AccessAction::Refresh)
        }

        #[unsafe(method(visoRemove:))]
        fn remove(&self, _action: &AnyObject) -> bool {
            self.perform(AccessAction::Remove)
        }
    }
);

impl AccessElement {
    fn new(view: &VisoView, target: SemanticsId) -> Retained<Self> {
        let this = Self::alloc(view.mtm()).set_ivars(target);
        // SAFETY: `initWithAccessibilityContainer:` is the designated
        // initializer; the container is the live view, which the element
        // references weakly.
        let element: Retained<Self> =
            unsafe { msg_send![super(this), initWithAccessibilityContainer: view] };
        element.setIsAccessibilityElement(true);
        element
    }

    /// Copy `node`'s label, hint, value and traits.
    fn describe(&self, node: &AccessNode) {
        let text = |text: Option<&str>| text.map(NSString::from_str);
        self.setAccessibilityLabel(text(node.label.as_deref()).as_deref());
        self.setAccessibilityHint(text(node.description.as_deref()).as_deref());
        self.setAccessibilityValue(text(spoken_value(node).as_deref()).as_deref());
        self.setAccessibilityTraits(traits(node));
        let custom = [
            (AccessAction::Refresh, "Refresh", objc2::sel!(visoRefresh:)),
            (AccessAction::Remove, "Remove", objc2::sel!(visoRemove:)),
        ];
        let offered: Vec<_> = custom
            .into_iter()
            .filter(|(action, ..)| node.actions.contains(*action))
            .map(|(_, name, selector)| {
                let name = NSString::from_str(name);
                let target: &AnyObject = self;
                // SAFETY: the target is this element, which UIKit holds
                // weakly and which answers `visoRefresh:` and `visoRemove:`
                // with the signature UIKit calls (the action as its one
                // argument, a BOOL back).
                unsafe {
                    UIAccessibilityCustomAction::initWithName_target_selector(
                        UIAccessibilityCustomAction::alloc(self.mtm()),
                        &name,
                        Some(target),
                        selector,
                    )
                }
            })
            .collect();
        let actions = (!offered.is_empty()).then(|| NSArray::from_retained_slice(&offered));
        self.setAccessibilityCustomActions(actions.as_deref(), self.mtm());
    }

    /// Set the frame to `on_screen`, a box in physical pixels in the view;
    /// the frame is in points.
    fn place(&self, on_screen: SemanticsRect, scale: f64) {
        let b = on_screen;
        let frame = CGRect {
            origin: CGPoint::new(f64::from(b.x) / scale, f64::from(b.y) / scale),
            size: CGSize::new(f64::from(b.width) / scale, f64::from(b.height) / scale),
        };
        self.setAccessibilityFrameInContainerSpace(frame);
    }

    /// Turn a page of the nearest viewport about this element that can
    /// still move as a scroll in `direction` asks; `false`, so VoiceOver
    /// says it went no further, when none can.
    fn turn_page(&self, direction: isize) -> bool {
        let from = *self.ivars();
        let found = LOOP.with(|l| {
            let mut access = l.access.try_borrow_mut().ok()?;
            let (target, action) = scroll_actions(direction)
                .iter()
                .find_map(|&action| Some((access.mirror.offering(from, action)?, action)))?;
            let vertical = matches!(action, AccessAction::ScrollUp | AccessAction::ScrollDown);
            access.paging = Some((target, vertical));
            Some(AccessRequest::Action { target, action })
        });
        match found {
            Some(request) => {
                guarded(|| send(request));
                true
            }
            None => false,
        }
    }

    /// Queue `action` on this element's node if the node supports it.
    fn perform(&self, action: AccessAction) -> bool {
        let target = *self.ivars();
        let supports = LOOP.with(|l| {
            l.access
                .try_borrow()
                .ok()
                .and_then(|access| {
                    access
                        .mirror
                        .get(target)
                        .map(|n| n.actions.contains(action))
                })
                .unwrap_or(false)
        });
        if supports {
            guarded(|| send(AccessRequest::Action { target, action }));
        }
        supports
    }
}
