//! The status item, its menu and what it shows. Everything here is on the main thread; a picked
//! row is handled a turn later on the main queue, which runs while the menu is open, so nothing
//! is rebuilt under the view that was clicked.

use super::views;
use super::{Row, closes, lines};
use dispatch2::DispatchQueue;
use objc2::AllocAnyThread;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSCellImagePosition, NSFont, NSFontWeightRegular, NSImage, NSMenu, NSMenuDelegate, NSMenuItem,
    NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSObject, NSObjectProtocol, NSSize, NSString};
use std::cell::RefCell;
use std::rc::Rc;

/// The status item, its menu and the rows it shows.
struct State {
    /// Kept, or the icon leaves the menu bar.
    _item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    /// Kept: a menu does not retain its delegate.
    _delegate: Retained<Delegate>,
    rows: Vec<Row>,
    /// The group whose choices show, until the menu closes.
    open: Option<String>,
    on_pick: Rc<dyn Fn(&str)>,
    on_open: Rc<dyn Fn()>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "UtterMenuDelegate"]
    struct Delegate;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: the methods' signatures are NSMenuDelegate's.
    unsafe impl NSMenuDelegate for Delegate {
        #[unsafe(method(menuWillOpen:))]
        fn menu_will_open(&self, _menu: &NSMenu) {
            let on_open =
                STATE.with_borrow(|state| state.as_ref().map(|state| state.on_open.clone()));
            if let Some(on_open) = on_open {
                on_open();
            }
        }

        #[unsafe(method(menuDidClose:))]
        fn menu_did_close(&self, _menu: &NSMenu) {
            // Every opening starts with the groups closed.
            STATE.with_borrow_mut(|state| {
                if let Some(state) = state
                    && state.open.take().is_some()
                {
                    render(state);
                }
            });
        }
    }
);

pub(super) fn create(
    icon_png: &[u8],
    tooltip: &str,
    on_pick: Box<dyn Fn(&str)>,
    on_open: Box<dyn Fn()>,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::warn!("menu bar icon not made: not on the main thread");
        return;
    };
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        let icon = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(icon_png));
        if let Some(icon) = &icon {
            // 18 pt tall, its width in proportion, a template the menu bar colours (as Tauri's
            // tray-icon draws it).
            let size = icon.size();
            icon.setSize(NSSize::new(size.width / (size.height / 18.0), 18.0));
            icon.setTemplate(true);
        }
        button.setImage(icon.as_deref());
        button.setImagePosition(NSCellImagePosition::ImageLeft);
        button.setToolTip(Some(&NSString::from_str(tooltip)));
        // Digits of one width, so a running time beside the icon does not shift each second.
        // SAFETY: an AppKit constant, read only.
        let regular = unsafe { NSFontWeightRegular };
        button.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            13.0, regular,
        )));
    }
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    // SAFETY: NSObject's initialiser, on a freshly allocated object.
    let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(mtm), init] };
    menu.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    item.setMenu(Some(&menu));
    STATE.with_borrow_mut(|state| {
        *state = Some(State {
            _item: item,
            menu,
            _delegate: delegate,
            rows: Vec::new(),
            open: None,
            on_pick: Rc::from(on_pick),
            on_open: Rc::from(on_open),
        });
    });
}

pub(super) fn show(rows: Vec<Row>) {
    STATE.with_borrow_mut(|state| {
        let Some(state) = state else {
            return;
        };
        state.rows = rows;
        let open = state.open.as_deref();
        if open.is_some_and(|open| {
            !state
                .rows
                .iter()
                .any(|row| matches!(row, Row::Group { id, .. } if id == open))
        }) {
            state.open = None;
        }
        render(state);
    });
}

/// Builds the menu's items again from what `state` shows.
fn render(state: &State) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    state.menu.removeAllItems();
    for line in lines(&state.rows, state.open.as_deref()) {
        let view = views::view(mtm, &line);
        let item = NSMenuItem::new(mtm);
        // Disabled, so a click is the row's and does not close the menu.
        item.setEnabled(false);
        item.setView(Some(&view));
        state.menu.addItem(&item);
    }
}

/// A row was clicked: its group opens or closes, or the app is told, a turn later.
pub(super) fn picked(id: String) {
    DispatchQueue::main().exec_async(move || {
        // What to do once the state is let go: closing the menu calls the delegate.
        let next = STATE.with_borrow_mut(|state| {
            let state = state.as_mut()?;
            if state
                .rows
                .iter()
                .any(|row| matches!(row, Row::Group { id: group, .. } if *group == id))
            {
                state.open = if state.open.as_deref() == Some(id.as_str()) {
                    None
                } else {
                    Some(id.clone())
                };
                render(state);
                return None;
            }
            let menu = closes(&state.rows, &id).then(|| state.menu.clone());
            Some((menu, state.on_pick.clone()))
        });
        if let Some((menu, on_pick)) = next {
            if let Some(menu) = menu {
                menu.cancelTrackingWithoutAnimation();
            }
            on_pick(&id);
        }
    });
}
