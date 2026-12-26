//! The menu's rows as AppKit views, laid out by hand in a flipped view 300 pt wide. Their look is
//! Llama-macOS's menu (`Llama/Menu/Theme.swift`, `Layout.swift`, `ItemView.swift`; MIT License,
//! Copyright (c) 2025 Emanuil Rusev): 13 and 11 pt type, ink at 85, 45 and 32 %, a rounded hover
//! fill inset from the menu's edge and outlined chips. Rows are words only, no icons: the header
//! says what Utter is doing in big light type, a choice in use sits in grey at a group's right
//! end, and the footer is word buttons. Recording and problems are the overlay's burnt orange.

use super::{Choice, Line, Row, Tint, Tone, Trailing};
use block2::RcBlock;
use objc2::AllocAnyThread;
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityButtonRole, NSAppearance, NSAppearanceNameAqua,
    NSAppearanceNameDarkAqua, NSBezierPath, NSBox, NSBoxType, NSClickGestureRecognizer, NSColor,
    NSEvent, NSFont, NSFontWeight, NSFontWeightLight, NSFontWeightMedium, NSFontWeightRegular,
    NSImage, NSImageSymbolConfiguration, NSImageView, NSLineBreakMode, NSResponder, NSTextField,
    NSTitlePosition, NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_foundation::{NSArray, NSObject, NSPoint, NSRect, NSSize, NSString};
use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

/// The menu's width.
pub(super) const WIDTH: f64 = 300.0;
/// From the menu's edge to a row's hover fill, and from the fill to the row's content.
const OUTER: f64 = 5.0;
const INNER: f64 = 8.0;
/// Where content starts and ends.
const LEFT: f64 = OUTER + INNER;
const RIGHT: f64 = WIDTH - OUTER - INNER;
/// Where an open group's choices start, in from its title.
const CHOICE: f64 = LEFT + 12.0;
/// An item's height with one line, and with a detail under its title.
const ITEM: f64 = 30.0;
const ITEM_WITH_DETAIL: f64 = 36.0;

/// How a row answers the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    /// Nothing to click.
    Still,
    /// A rounded fill under the pointer.
    Row,
    /// Plain words, filled under the pointer.
    Button,
}

pub(super) struct RowIvars {
    id: String,
    style: Style,
    hover: Cell<bool>,
    tracking: RefCell<Option<Retained<NSTrackingArea>>>,
}

define_class!(
    // SAFETY: NSView has no subclassing requirements; every override calls super where AppKit
    // expects it, and the class has no Drop.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RowIvars]
    #[name = "UtterMenuRow"]
    pub(super) struct RowView;

    impl RowView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            // SAFETY: super's implementation of the same method.
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
            if !self.answers() {
                return;
            }
            if let Some(old) = self.ivars().tracking.take() {
                self.removeTrackingArea(&old);
            }
            let options = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::ActiveAlways
                | NSTrackingAreaOptions::InVisibleRect;
            // SAFETY: the owner is this view, which answers mouseEntered: and mouseExited:; no
            // user info.
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    self.bounds(),
                    options,
                    Some(self),
                    None,
                )
            };
            self.addTrackingArea(&area);
            *self.ivars().tracking.borrow_mut() = Some(area);
            self.follow_pointer();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            // SAFETY: super's implementation of the same method.
            let _: () = unsafe { msg_send![super(self), viewDidMoveToWindow] };
            self.follow_pointer();
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.set_hover(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.set_hover(false);
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let hover = self.ivars().hover.get();
            THEME.with(|theme| match self.ivars().style {
                Style::Row if hover => {
                    let bounds = self.bounds();
                    let fill = NSRect::new(
                        NSPoint::new(OUTER, 0.0),
                        NSSize::new(bounds.size.width - 2.0 * OUTER, bounds.size.height),
                    );
                    theme.hover.setFill();
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(fill, 6.0, 6.0).fill();
                }
                Style::Button if hover => {
                    theme.hover.setFill();
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(self.bounds(), 6.0, 6.0)
                        .fill();
                }
                _ => {}
            });
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            // SAFETY: super's implementation of the same method.
            let _: () = unsafe { msg_send![super(self), viewDidChangeEffectiveAppearance] };
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(clicked:))]
        fn clicked(&self, _recognizer: &NSClickGestureRecognizer) {
            super::macos::picked(self.ivars().id.clone());
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn press(&self) -> bool {
            if self.answers() {
                super::macos::picked(self.ivars().id.clone());
            }
            self.answers()
        }
    }
);

impl RowView {
    fn new(mtm: MainThreadMarker, id: &str, style: Style, height: f64) -> Retained<Self> {
        let style = if id.is_empty() { Style::Still } else { style };
        let this = Self::alloc(mtm).set_ivars(RowIvars {
            id: id.to_owned(),
            style,
            hover: Cell::new(false),
            tracking: RefCell::new(None),
        });
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, height));
        // SAFETY: NSView's designated initialiser, on a freshly allocated view.
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        if this.answers() {
            // SAFETY: the target is this view, which answers clicked:; a recognizer does not
            // retain its target, and the view owns the recognizer, so there is no cycle.
            let click = unsafe {
                NSClickGestureRecognizer::initWithTarget_action(
                    NSClickGestureRecognizer::alloc(mtm),
                    Some(&this),
                    Some(sel!(clicked:)),
                )
            };
            click.setButtonMask(1);
            this.addGestureRecognizer(&click);
            this.setAccessibilityElement(true);
            // SAFETY: an AppKit constant, read only.
            this.setAccessibilityRole(Some(unsafe { NSAccessibilityButtonRole }));
        }
        this
    }

    fn answers(&self) -> bool {
        self.ivars().style != Style::Still
    }

    fn set_hover(&self, hover: bool) {
        let hover = hover && matches!(self.ivars().style, Style::Row | Style::Button);
        if self.ivars().hover.replace(hover) != hover {
            self.setNeedsDisplay(true);
        }
    }

    /// Hovered when the pointer is over it now: a tracking area made under a still pointer, or a
    /// view that moved under it, gets no entered or exited event.
    fn follow_pointer(&self) {
        let Some(window) = self.window() else {
            return;
        };
        let at = self.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
        let bounds = self.bounds();
        let inside = at.x >= bounds.origin.x
            && at.y >= bounds.origin.y
            && at.x < bounds.origin.x + bounds.size.width
            && at.y < bounds.origin.y + bounds.size.height;
        self.set_hover(inside);
    }

    fn set_label(&self, label: &str) {
        self.setAccessibilityLabel(Some(&NSString::from_str(label)));
    }
}

/// The colours, each one for light and one for dark.
struct Theme {
    ink: Retained<NSColor>,
    ink2: Retained<NSColor>,
    ink3: Retained<NSColor>,
    /// A chip's words.
    icon: Retained<NSColor>,
    hover: Retained<NSColor>,
    border: Retained<NSColor>,
    separator: Retained<NSColor>,
    /// Recording and problems: the overlay's burnt orange, lighter on a dark menu.
    attention: Retained<NSColor>,
    /// A switch's track, on and off, and its knob.
    switch_on: Retained<NSColor>,
    switch_off: Retained<NSColor>,
    knob: Retained<NSColor>,
}

thread_local! {
    /// Made once, on the main thread, which is the only one that draws the menu.
    static THEME: Theme = Theme::new();
}

impl Theme {
    fn new() -> Self {
        let black = |alpha| NSColor::colorWithWhite_alpha(0.0, alpha);
        let white = |alpha| NSColor::colorWithWhite_alpha(1.0, alpha);
        let both = |light: f64, dark: f64| dynamic(black(light), white(dark));
        let rgb = |r: f64, g: f64, b: f64| NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0);
        Self {
            ink: both(0.85, 0.85),
            ink2: both(0.45, 0.45),
            ink3: both(0.32, 0.32),
            icon: both(0.65, 0.65),
            hover: both(0.06, 0.11),
            border: both(0.15, 0.25),
            separator: both(0.1, 0.15),
            // #b4501e, the pills' --attention; #e3875a on dark.
            attention: dynamic(
                rgb(180.0 / 255.0, 80.0 / 255.0, 30.0 / 255.0),
                rgb(227.0 / 255.0, 135.0 / 255.0, 90.0 / 255.0),
            ),
            switch_on: NSColor::systemGreenColor(),
            switch_off: both(0.15, 0.25),
            knob: NSColor::whiteColor(),
        }
    }
}

/// A colour that is `light` in a light appearance and `dark` in a dark one.
fn dynamic(light: Retained<NSColor>, dark: Retained<NSColor>) -> Retained<NSColor> {
    let provider = RcBlock::new(
        move |appearance: NonNull<NSAppearance>| -> NonNull<NSColor> {
            // SAFETY: AppKit passes a live appearance for the length of the call.
            let appearance = unsafe { appearance.as_ref() };
            // SAFETY: AppKit constants, read only.
            let (dark_name, light_name) =
                unsafe { (NSAppearanceNameDarkAqua, NSAppearanceNameAqua) };
            let is_dark = appearance
                .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&[dark_name, light_name]))
                .is_some_and(|name| &*name == dark_name);
            // The block owns both colours, so the one returned outlives the call.
            NonNull::from(if is_dark { &*dark } else { &*light })
        },
    );
    // SAFETY: the provider returns one of the two colours it owns, both live NSColors.
    unsafe { NSColor::colorWithName_dynamicProvider(None, &provider) }
}

fn weight(weight: &'static NSFontWeight) -> NSFontWeight {
    *weight
}

/// A label's font weight.
#[derive(Clone, Copy)]
enum Cut {
    /// The header's big words, with digits of one width so a running clock does not shift.
    Light,
    Regular,
    Medium,
}

/// A one-line label at `at`, `width` wide, cut with "…" when longer.
fn label(
    mtm: MainThreadMarker,
    text: &str,
    size: f64,
    cut: Cut,
    color: &NSColor,
    at: NSPoint,
    width: f64,
) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    // SAFETY: AppKit constants, read only.
    let font = unsafe {
        match cut {
            Cut::Light => {
                NSFont::monospacedDigitSystemFontOfSize_weight(size, weight(&NSFontWeightLight))
            }
            Cut::Regular => NSFont::systemFontOfSize_weight(size, weight(&NSFontWeightRegular)),
            Cut::Medium => NSFont::systemFontOfSize_weight(size, weight(&NSFontWeightMedium)),
        }
    };
    field.setFont(Some(&font));
    field.setTextColor(Some(color));
    // Measured in its own font, before it may truncate: a truncating label reports only the room
    // it needs for "…".
    field.sizeToFit();
    let fits = field.frame().size.width.ceil();
    field.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    let height = match size {
        20.0.. => (size * 1.2).ceil(),
        13.0.. => 17.0,
        _ => 14.0,
    };
    field.setFrame(NSRect::new(at, NSSize::new(fits.min(width), height)));
    field
}

/// A filled or outlined rounded box.
fn shape(
    mtm: MainThreadMarker,
    frame: NSRect,
    radius: f64,
    fill: Option<&NSColor>,
    edge: Option<&NSColor>,
) -> Retained<NSBox> {
    let shape = NSBox::new(mtm);
    shape.setBoxType(NSBoxType::Custom);
    shape.setTitlePosition(NSTitlePosition::NoTitle);
    shape.setCornerRadius(radius);
    shape.setFillColor(fill.unwrap_or(&NSColor::clearColor()));
    match edge {
        Some(edge) => {
            shape.setBorderColor(edge);
            shape.setBorderWidth(1.0);
        }
        None => shape.setBorderWidth(0.0),
    }
    shape.setFrame(frame);
    shape
}

/// An SF Symbol, tinted.
fn symbol(
    mtm: MainThreadMarker,
    name: &str,
    size: f64,
    color: &NSColor,
    frame: NSRect,
) -> Retained<NSImageView> {
    let view = NSImageView::new(mtm);
    view.setImage(
        NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(name),
            None,
        )
        .as_deref(),
    );
    // SAFETY: an AppKit constant, read only.
    let regular = weight(unsafe { &NSFontWeightRegular });
    view.setSymbolConfiguration(Some(
        &NSImageSymbolConfiguration::configurationWithPointSize_weight(size, regular),
    ));
    view.setContentTintColor(Some(color));
    view.setFrame(frame);
    view
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

/// The view a line is drawn with.
pub(super) fn view(mtm: MainThreadMarker, line: &Line<'_>) -> Retained<RowView> {
    THEME.with(|theme| match line {
        Line::Choice(choice) => choice_view(mtm, theme, choice),
        Line::Row(row, open) => match row {
            Row::Header {
                title,
                tone,
                status,
            } => header(mtm, theme, title, *tone, status),
            Row::Section(title) => {
                let view = RowView::new(mtm, "", Style::Still, 20.0);
                let words = label(
                    mtm,
                    title,
                    11.0,
                    Cut::Medium,
                    &theme.ink2,
                    NSPoint::new(LEFT, 4.0),
                    RIGHT - LEFT,
                );
                view.addSubview(&words);
                view
            }
            Row::Item {
                id,
                tint,
                title,
                chip,
                detail,
                trailing,
                ..
            } => item(
                mtm,
                theme,
                id,
                *tint,
                title,
                chip.as_deref(),
                detail.as_deref(),
                trailing,
            ),
            Row::Group {
                id, title, detail, ..
            } => {
                let chevron = if *open {
                    "chevron.down"
                } else {
                    "chevron.right"
                };
                // One line: the title, then what is picked and the chevron at the right end.
                let view = item(
                    mtm,
                    theme,
                    id,
                    Tint::Plain,
                    title,
                    None,
                    None,
                    &Trailing::None,
                );
                let chevron_at = RIGHT - 12.0;
                view.addSubview(&symbol(
                    mtm,
                    chevron,
                    10.0,
                    &theme.ink2,
                    rect(chevron_at, (ITEM - 12.0) / 2.0, 12.0, 12.0),
                ));
                // Past the title's room: the title is short ("Microphone").
                let room = chevron_at - 6.0 - (LEFT + 90.0);
                let picked = label(
                    mtm,
                    detail,
                    12.0,
                    Cut::Regular,
                    &theme.ink2,
                    NSPoint::new(0.0, (ITEM - 14.0) / 2.0),
                    room,
                );
                let width = picked.frame().size.width;
                picked.setFrameOrigin(NSPoint::new(chevron_at - 6.0 - width, (ITEM - 14.0) / 2.0));
                view.addSubview(&picked);
                view
            }
            Row::Switch { id, title, on } => switch(mtm, theme, id, title, *on),
            Row::Separator => {
                let view = RowView::new(mtm, "", Style::Still, 11.0);
                view.addSubview(&shape(
                    mtm,
                    rect(LEFT, 5.0, RIGHT - LEFT, 1.0),
                    0.0,
                    Some(&theme.separator),
                    None,
                ));
                view
            }
            Row::Footer {
                start,
                version,
                detail,
                end,
            } => footer(mtm, theme, start, version, detail, end),
        },
    })
}

/// What Utter is doing in 24 pt light type, burnt orange while recording or with a problem, and a
/// quieter line under it; no icon and no name.
fn header(
    mtm: MainThreadMarker,
    theme: &Theme,
    title: &str,
    tone: Tone,
    status: &str,
) -> Retained<RowView> {
    const TOP: f64 = 8.0;
    const BIG: f64 = 24.0;
    let height = if status.is_empty() { 48.0 } else { 64.0 };
    let view = RowView::new(mtm, "", Style::Still, height);
    let color = match tone {
        Tone::Recording | Tone::Problem => &theme.attention,
        Tone::Ready | Tone::Busy => &theme.ink,
    };
    let big = label(
        mtm,
        title,
        BIG,
        Cut::Light,
        color,
        NSPoint::new(LEFT, TOP),
        RIGHT - LEFT,
    );
    let under = TOP + big.frame().size.height + 3.0;
    view.addSubview(&big);
    if !status.is_empty() {
        view.addSubview(&label(
            mtm,
            status,
            12.0,
            Cut::Regular,
            &theme.ink2,
            NSPoint::new(LEFT, under),
            RIGHT - LEFT,
        ));
    }
    view
}

#[allow(clippy::too_many_arguments)]
fn item(
    mtm: MainThreadMarker,
    theme: &Theme,
    id: &str,
    tint: Tint,
    title: &str,
    chip: Option<&str>,
    detail: Option<&str>,
    trailing: &Trailing,
) -> Retained<RowView> {
    let height = if detail.is_some() {
        ITEM_WITH_DETAIL
    } else {
        ITEM
    };
    let view = RowView::new(mtm, id, Style::Row, height);
    view.set_label(title);
    let ink = match tint {
        Tint::Plain => &theme.ink,
        Tint::Attention => &theme.attention,
    };
    // Where a 14 pt mark at the end sits, centred on the row.
    let mark = (height - 14.0) / 2.0;
    // The trailing end first, so the words know their room.
    let mut end = RIGHT;
    match trailing {
        Trailing::None => end -= 20.0,
        Trailing::Check(checked) => {
            if *checked {
                view.addSubview(&symbol(
                    mtm,
                    "checkmark",
                    12.0,
                    &theme.ink,
                    rect(RIGHT - 14.0, mark, 14.0, 14.0),
                ));
            }
            end -= 20.0;
        }
        Trailing::Away => {
            view.addSubview(&symbol(
                mtm,
                "arrow.up.right",
                11.0,
                &theme.ink2,
                rect(RIGHT - 14.0, mark, 14.0, 14.0),
            ));
            end -= 20.0;
        }
        Trailing::Note(words) => {
            let note = label(
                mtm,
                words,
                12.0,
                Cut::Regular,
                &theme.ink2,
                NSPoint::new(0.0, (height - 14.0) / 2.0),
                100.0,
            );
            let width = note.frame().size.width;
            note.setFrameOrigin(NSPoint::new(RIGHT - width, (height - 14.0) / 2.0));
            view.addSubview(&note);
            end -= width + 8.0;
        }
    }
    let top = if detail.is_some() {
        2.0
    } else {
        (ITEM - 17.0) / 2.0
    };
    let words = label(
        mtm,
        title,
        13.0,
        Cut::Regular,
        ink,
        NSPoint::new(LEFT, top),
        end - LEFT,
    );
    let after = LEFT + words.frame().size.width;
    view.addSubview(&words);
    if let Some(chip) = chip {
        let text = label(
            mtm,
            chip,
            11.0,
            Cut::Regular,
            &theme.icon,
            NSPoint::new(0.0, 0.0),
            end - after - 16.0,
        );
        let width = text.frame().size.width + 10.0;
        if after + 6.0 + width <= end {
            view.addSubview(&shape(
                mtm,
                rect(after + 6.0, top + 1.0, width, 16.0),
                5.0,
                None,
                Some(&theme.border),
            ));
            text.setFrameOrigin(NSPoint::new(after + 11.0, top + 2.0));
            view.addSubview(&text);
        }
    }
    if let Some(detail) = detail {
        view.addSubview(&label(
            mtm,
            detail,
            11.0,
            Cut::Regular,
            &theme.ink2,
            NSPoint::new(LEFT, 19.0),
            end - LEFT,
        ));
    }
    view
}

fn choice_view(mtm: MainThreadMarker, theme: &Theme, choice: &Choice) -> Retained<RowView> {
    let height = if choice.detail.is_some() {
        ITEM_WITH_DETAIL
    } else {
        24.0
    };
    let view = RowView::new(mtm, &choice.id, Style::Row, height);
    view.set_label(&choice.title);
    // In from the group's title, a size smaller and quiet, the one in use in ink with its check.
    // One with a second line has its title in ink, so the two lines read apart.
    let color = if choice.checked || choice.detail.is_some() {
        &theme.ink
    } else {
        &theme.ink2
    };
    let start = CHOICE;
    let top = if choice.detail.is_some() { 3.0 } else { 4.5 };
    let words = label(
        mtm,
        &choice.title,
        12.0,
        Cut::Regular,
        color,
        NSPoint::new(start, top),
        RIGHT - start - 20.0,
    );
    words.setFrameSize(NSSize::new(words.frame().size.width, 16.0));
    view.addSubview(&words);
    if let Some(detail) = &choice.detail {
        view.addSubview(&label(
            mtm,
            detail,
            11.0,
            Cut::Regular,
            &theme.ink2,
            NSPoint::new(start, 19.0),
            RIGHT - start - 20.0,
        ));
    }
    if choice.checked {
        view.addSubview(&symbol(
            mtm,
            "checkmark",
            11.0,
            &theme.ink,
            rect(RIGHT - 14.0, 5.0, 14.0, 14.0),
        ));
    }
    view
}

/// A row with a switch at the right end: a green track with the knob right when on, a grey one
/// with the knob left when off, as macOS draws one.
fn switch(
    mtm: MainThreadMarker,
    theme: &Theme,
    id: &str,
    title: &str,
    on: bool,
) -> Retained<RowView> {
    const TRACK: (f64, f64) = (28.0, 16.0);
    const KNOB: f64 = 12.0;
    let view = item(
        mtm,
        theme,
        id,
        Tint::Plain,
        title,
        None,
        None,
        &Trailing::None,
    );
    view.set_label(&format!("{title}, {}", if on { "on" } else { "off" }));
    let left = RIGHT - TRACK.0;
    let top = (ITEM - TRACK.1) / 2.0;
    let track = if on {
        &theme.switch_on
    } else {
        &theme.switch_off
    };
    view.addSubview(&shape(
        mtm,
        rect(left, top, TRACK.0, TRACK.1),
        TRACK.1 / 2.0,
        Some(track),
        None,
    ));
    let inset = (TRACK.1 - KNOB) / 2.0;
    let knob_at = if on {
        left + TRACK.0 - inset - KNOB
    } else {
        left + inset
    };
    view.addSubview(&shape(
        mtm,
        rect(knob_at, top + inset, KNOB, KNOB),
        KNOB / 2.0,
        Some(&theme.knob),
        None,
    ));
    view
}

/// Word buttons at the left in ink, quieter ones at the right end, and the version just before
/// those.
fn footer(
    mtm: MainThreadMarker,
    theme: &Theme,
    start: &[(String, String)],
    version: &str,
    detail: &str,
    end: &[(String, String)],
) -> Retained<RowView> {
    const HEIGHT: f64 = 34.0;
    const BUTTON: f64 = 24.0;
    const PAD: f64 = 6.0;
    let view = RowView::new(mtm, "", Style::Still, HEIGHT);
    let button = |id: &str, words: &str, color: &NSColor| {
        let text = label(
            mtm,
            words,
            13.0,
            Cut::Regular,
            color,
            NSPoint::new(PAD, (BUTTON - 17.0) / 2.0),
            120.0,
        );
        let width = text.frame().size.width + 2.0 * PAD;
        let button = RowView::new(mtm, id, Style::Button, BUTTON);
        button.addSubview(&text);
        button.set_label(words);
        (button, width)
    };
    // The words of the first button line up with the rows' words.
    let mut left = LEFT - PAD;
    for (id, words) in start {
        let (button, width) = button(id, words, &theme.ink);
        button.setFrame(rect(left, (HEIGHT - BUTTON) / 2.0, width, BUTTON));
        view.addSubview(&button);
        left += width + 2.0;
    }
    let mut right = RIGHT + PAD;
    for (id, words) in end.iter().rev() {
        let (button, width) = button(id, words, &theme.ink2);
        button.setFrame(rect(right - width, (HEIGHT - BUTTON) / 2.0, width, BUTTON));
        view.addSubview(&button);
        right -= width + 2.0;
    }
    let shown = if detail.is_empty() {
        version.to_owned()
    } else {
        format!("{version} · {detail}")
    };
    let words = label(
        mtm,
        &shown,
        11.0,
        Cut::Regular,
        &theme.ink3,
        NSPoint::new(left, (HEIGHT - 14.0) / 2.0),
        (right - left - 4.0).max(0.0),
    );
    let width = words.frame().size.width;
    words.setFrameOrigin(NSPoint::new(
        (right - 4.0 - width).max(left),
        (HEIGHT - 14.0) / 2.0,
    ));
    view.addSubview(&words);
    view
}
