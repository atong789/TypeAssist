//! **Attention** — the one "Jordan has something for you" signal.
//!
//! Any part of the app may raise a [`Signal`] with [`set`]. While anything is
//! raised the menu-bar hand carries a small blue dot, and the menu item that
//! leads to it carries the same dot, which routes the person there. The signal's
//! owner decides when it is raised and when it clears; nothing here knows why.
//! The engine's 1 s tick applies the board to the screen, only on change.
//!
//! **Insights are the only signal wired.** Another one is a new [`Signal`]
//! constant, a [`set`] call from its owner and, if it leads somewhere new, that
//! menu item added to [`MenuDots`] — the drawing, wording and routing stay.
//! Never a count, a "!" or a sound (quiet by default).

use std::collections::BTreeMap;
use std::sync::Mutex;

use tauri::{menu::IconMenuItem, AppHandle, Manager, Runtime};

/// Where a signal leads: a menu item, by id, and the name it is shown under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Target {
    pub menu_id: &'static str,
    pub name: &'static str,
}

pub const PROGRESS: Target = Target {
    menu_id: "progress",
    name: "Progress",
};

/// One reason for the dot. `id` keeps signals apart, so one clearing never
/// clears another that leads to the same place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signal {
    pub id: &'static str,
    pub target: Target,
}

/// An insight not yet shown, newly earned.
pub const INSIGHT: Signal = Signal {
    id: "insight",
    target: PROGRESS,
};

/// The signals raised now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Board(BTreeMap<&'static str, Target>);

impl Board {
    pub fn set(&mut self, signal: Signal, raised: bool) {
        if raised {
            self.0.insert(signal.id, signal.target);
        } else {
            self.0.remove(signal.id);
        }
    }

    /// Whether the hand carries the dot.
    pub fn any(&self) -> bool {
        !self.0.is_empty()
    }

    pub fn leads_to(&self, menu_id: &str) -> bool {
        self.0.values().any(|t| t.menu_id == menu_id)
    }

    fn places(&self) -> String {
        let mut names: Vec<_> = self.0.values().map(|t| t.name).collect();
        names.sort_unstable();
        names.dedup();
        names.join(" and ")
    }

    /// The hover text; `None` when nothing is raised.
    pub fn hover(&self) -> Option<String> {
        self.any()
            .then(|| format!("something new in {}", self.places()))
    }

    /// What the menu-bar icon says to VoiceOver. The picture alone says nothing.
    pub fn description(&self) -> String {
        match self.hover() {
            Some(h) => format!("TenCalmDigits, {h}"),
            None => "TenCalmDigits".into(),
        }
    }
}

/// The app's board (managed state).
#[derive(Default)]
pub struct Attention(Mutex<Board>);

/// Raise or clear one signal. The screen follows within a tick.
pub fn set<R: Runtime>(app: &AppHandle<R>, signal: Signal, raised: bool) {
    if let Some(a) = app.try_state::<Attention>() {
        a.0.lock()
            .unwrap_or_else(|e| e.into_inner())
            .set(signal, raised);
    }
}

pub fn board<R: Runtime>(app: &AppHandle<R>) -> Board {
    app.try_state::<Attention>()
        .map(|a| a.0.lock().unwrap_or_else(|e| e.into_inner()).clone())
        .unwrap_or_default()
}

/// The menu items a signal can lead to (managed state, filled when the menu is
/// built).
pub struct MenuDots<R: Runtime>(pub Vec<(Target, IconMenuItem<R>)>);

/// The titles of the menu entries whose pictures are ours (managed state, filled
/// when the menu is built), so they can be moved into the gutter. macOS puts pictures of its own on some entries, such
/// as Quit; those are left to it.
pub struct OwnPictures(pub Vec<&'static str>);

fn own_pictures<R: Runtime>(app: &AppHandle<R>) -> Vec<&'static str> {
    app.try_state::<OwnPictures>()
        .map(|o| o.0.clone())
        .unwrap_or_default()
}

/// The dot's width and the clear ring around it on the hand, in points.
const DOT_PT: f64 = 5.5;
const DOT_RING_PT: f64 = 1.0;
/// The height the menu-bar icon is drawn at.
const ICON_PT: f64 = 18.0;
/// The side of a mark in the menu's leading gutter, about a checkmark's width.
const GUTTER_PT: f64 = 12.0;
/// `--focus-ring`, the UI blue.
const BLUE: [u8; 3] = [0x0a, 0x84, 0xff];

/// The hand with a round space cleared in its top-right corner, where the blue
/// dot sits. The glyph stays a template (the menu bar colours it); a template
/// can't carry a colour, so the dot itself is a view laid over it
/// ([`place_dot`]).
pub fn with_dot_space(base: tauri::image::Image<'_>) -> tauri::image::Image<'static> {
    let (w, h) = (base.width(), base.height());
    let px = h as f64 / ICON_PT;
    let radius = DOT_PT / 2.0 * px;
    let ring = radius + DOT_RING_PT * px;
    let (cx, cy) = (w as f64 - radius, radius);
    let mut rgba = base.rgba().to_vec();
    for y in 0..h {
        for x in 0..w {
            let d = ((x as f64 + 0.5 - cx).powi(2) + (y as f64 + 0.5 - cy).powi(2)).sqrt();
            let cleared = (ring - d + 0.5).clamp(0.0, 1.0);
            let i = ((y * w + x) * 4 + 3) as usize;
            rgba[i] = (rgba[i] as f64 * (1.0 - cleared)).round() as u8;
        }
    }
    tauri::image::Image::new_owned(rgba, w, h)
}

/// The same dot as a menu entry's mark: in colour, not a template.
pub fn menu_dot() -> tauri::image::Image<'static> {
    const N: u32 = 36;
    let radius = DOT_PT / 2.0 * f64::from(N) / GUTTER_PT;
    let c = f64::from(N) / 2.0;
    let mut rgba = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let d = ((f64::from(x) + 0.5 - c).powi(2) + (f64::from(y) + 0.5 - c).powi(2)).sqrt();
            rgba.extend_from_slice(&BLUE);
            rgba.push(((radius - d + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8);
        }
    }
    tauri::image::Image::new_owned(rgba, N, N)
}

/// Put the board on screen: the hand's dot, label and hover text, and the dot on
/// each menu item a signal leads to. Call after the hand's image is set.
pub fn show<R: Runtime>(app: &AppHandle<R>, tray: &tauri::tray::TrayIcon<R>, board: &Board) {
    let items: Vec<(Target, bool)> = match app.try_state::<MenuDots<R>>() {
        Some(menu) => menu
            .0
            .iter()
            .map(|(target, item)| {
                let lit = board.leads_to(target.menu_id);
                let _ = item.set_icon(lit.then(menu_dot));
                (*target, lit)
            })
            .collect(),
        None => Vec::new(),
    };
    let _ = tray.set_tooltip(board.hover());
    let own = own_pictures(app);
    #[cfg(target_os = "macos")]
    {
        let (lit, description) = (board.any(), board.description());
        let _ = tray.with_inner_tray_icon(move |inner| {
            let Some(mtm) = objc2::MainThreadMarker::new() else {
                return;
            };
            let Some(status) = inner.ns_status_item() else {
                return;
            };
            if let Some(button) = status.button(mtm) {
                use objc2_app_kit::NSAccessibility;
                button.setAccessibilityLabel(Some(&objc2_foundation::NSString::from_str(
                    &description,
                )));
                place_dot(&button, lit, mtm);
            }
            if let Some(menu) = status.menu(mtm) {
                fill_gutter(&menu, &own);
                for (target, lit) in items {
                    describe_item(&menu, target, lit, mtm);
                }
                report_layout(&menu, mtm);
            }
        });
    }
}

/// Put new pictures or entries into the gutter (see [`fill_gutter`]).
pub fn tidy_menu<R: Runtime>(app: &AppHandle<R>) {
    #[cfg(target_os = "macos")]
    if let Some(tray) = app.tray_by_id("main-tray") {
        let own = own_pictures(app);
        let _ = tray.with_inner_tray_icon(move |inner| {
            let Some(mtm) = objc2::MainThreadMarker::new() else {
                return;
            };
            if let Some(menu) = inner.ns_status_item().and_then(|status| status.menu(mtm)) {
                fill_gutter(&menu, &own);
                report_layout(&menu, mtm);
            }
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = app;
}

/// **One leading gutter for the whole menu.** An item's *image* pushes only its
/// own title to the right (and macOS 27 hides it unless asked), so none of ours
/// stays an image: each moves into the state column, which AppKit keeps as one
/// column for every entry — the one the Corrections checkmark already uses. It
/// goes in as the *off*-state picture, so an entry is never announced as ticked.
/// Only the entries named in `own` are touched; pictures macOS adds itself (such
/// as Quit's) are left alone.
#[cfg(target_os = "macos")]
fn fill_gutter(menu: &objc2_app_kit::NSMenu, own: &[&str]) {
    use objc2::{msg_send, rc::Retained};
    use objc2_app_kit::NSImage;
    use objc2_foundation::NSSize;
    for item in menu.itemArray().iter() {
        if !own.contains(&item.title().to_string().as_str()) {
            continue;
        }
        let Some(image) = item.image() else { continue };
        let mark: Retained<NSImage> = unsafe { msg_send![&*image, copy] };
        mark.setSize(NSSize::new(GUTTER_PT, GUTTER_PT));
        item.setOffStateImage(Some(&mark));
        item.setImage(None);
    }
}

/// Where AppKit's own layout puts one entry's text, measured on copies that are
/// laid out and never shown. `mark` = the width its gutter mark claims in the
/// column every entry shares (0 = nothing drawn there). `indent` = how far its
/// title starts right of a plain neighbour's (0 = in line).
#[cfg(target_os = "macos")]
fn measure(item: &objc2_app_kit::NSMenuItem, mtm: objc2::MainThreadMarker) -> (f64, f64) {
    use objc2::{msg_send, rc::Retained, MainThreadOnly};
    use objc2_app_kit::{NSMenu, NSMenuItem};
    use objc2_foundation::NSString;
    const LONG: &str = "A title long enough to set the width of any menu here";
    let copy = |title: &str| -> Retained<NSMenuItem> {
        let c: Retained<NSMenuItem> = unsafe { msg_send![item, copy] };
        c.setTitle(&NSString::from_str(title));
        c.setKeyEquivalent(&NSString::from_str(""));
        c
    };
    let plain = || -> Retained<NSMenuItem> {
        let p: Retained<NSMenuItem> = unsafe { msg_send![NSMenuItem::alloc(mtm), init] };
        p.setTitle(&NSString::from_str(LONG));
        p
    };
    let width = |items: &[Retained<NSMenuItem>]| {
        let m = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(""));
        m.setAutoenablesItems(false);
        for i in items {
            m.addItem(i);
        }
        m.update();
        m.size().width
    };
    let base = width(&[plain()]);
    // Beside a plain entry, a short copy widens the menu only by the shared column.
    let beside = width(&[plain(), copy("x")]);
    // Alone and long, the copy also shows anything that pushes only its own title.
    (beside - base, width(&[copy(LONG)]) - beside)
}

/// One `MENU_ROW` line per entry whenever any of them changes.
#[cfg(target_os = "macos")]
fn report_layout(menu: &objc2_app_kit::NSMenu, mtm: objc2::MainThreadMarker) {
    static LAST: Mutex<String> = Mutex::new(String::new());
    let rows: Vec<String> = menu
        .itemArray()
        .iter()
        .filter(|i| !i.isSeparatorItem())
        .map(|i| {
            let (mark, indent) = measure(&i, mtm);
            format!(
                "MENU_ROW item={:?} mark={mark:.0} indent={indent:.0}",
                i.title().to_string()
            )
        })
        .collect();
    let all = rows.join("\n");
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last != all {
        for r in &rows {
            tracing::info!("{r}");
        }
        *last = all;
    }
}

/// Say the menu item's dot out loud, and log what the item then holds.
#[cfg(target_os = "macos")]
fn describe_item(
    menu: &objc2_app_kit::NSMenu,
    target: Target,
    lit: bool,
    mtm: objc2::MainThreadMarker,
) {
    use objc2_app_kit::NSAccessibility;
    use objc2_foundation::NSString;
    let Some(item) = menu.itemWithTitle(&NSString::from_str(target.name)) else {
        tracing::warn!("MENU_DOT item={} not found", target.menu_id);
        return;
    };
    let label = lit.then(|| NSString::from_str(&format!("{}, something new", target.name)));
    item.setAccessibilityLabel(label.as_deref());
    if !lit {
        item.setOffStateImage(None);
    }
    let (mark, indent) = measure(&item, mtm);
    tracing::info!(
        "MENU_DOT item={} lit={lit} mark={mark:.0} indent={indent:.0}",
        target.menu_id
    );
}

/// Put the blue dot over the icon's top-right corner, or take it away. It goes
/// beneath the tray library's click view, so clicks are unchanged. The log line
/// reports what the button then holds, in points.
#[cfg(target_os = "macos")]
fn place_dot(button: &objc2_app_kit::NSStatusBarButton, dot: bool, mtm: objc2::MainThreadMarker) {
    use objc2::MainThreadOnly;
    use objc2_app_kit::{
        NSBox, NSBoxType, NSColor, NSTitlePosition, NSUserInterfaceItemIdentification,
        NSWindowOrderingMode,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    let id = NSString::from_str("tcd-insight-dot");
    let ours = || {
        button
            .subviews()
            .iter()
            .filter(|v| {
                v.downcast_ref::<NSBox>()
                    .is_some_and(|b| b.identifier().as_deref() == Some(&*id))
            })
            .collect::<Vec<_>>()
    };
    for old in ours() {
        old.removeFromSuperview();
    }
    let bounds = button.bounds();
    let image = button
        .cell()
        .map(|c| c.imageRectForBounds(bounds))
        .unwrap_or(bounds);
    if dot {
        let x = image.origin.x + image.size.width - DOT_PT;
        let y = if button.isFlipped() {
            image.origin.y
        } else {
            image.origin.y + image.size.height - DOT_PT
        };
        let frame = NSRect::new(NSPoint::new(x, y), NSSize::new(DOT_PT, DOT_PT));
        let mark = NSBox::initWithFrame(NSBox::alloc(mtm), frame);
        mark.setBoxType(NSBoxType::Custom);
        mark.setTitlePosition(NSTitlePosition::NoTitle);
        mark.setBorderWidth(0.0);
        mark.setCornerRadius(DOT_PT / 2.0);
        mark.setFillColor(&NSColor::systemBlueColor());
        mark.setIdentifier(Some(&id));
        button.addSubview_positioned_relativeTo(&mark, NSWindowOrderingMode::Below, None);
    }
    let rect = |r: NSRect| {
        format!(
            "{:.1},{:.1},{:.1},{:.1}",
            r.origin.x, r.origin.y, r.size.width, r.size.height
        )
    };
    let held = ours();
    tracing::info!(
        "TRAY_DOT lit={} views={} dot={} image={} button={} flipped={}",
        !held.is_empty(),
        held.len(),
        held.first()
            .map(|v| rect(v.frame()))
            .unwrap_or_else(|| "none".into()),
        rect(image),
        rect(bounds),
        button.isFlipped(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const OTHER: Signal = Signal {
        id: "other",
        target: PROGRESS,
    };
    const ELSEWHERE: Signal = Signal {
        id: "elsewhere",
        target: Target {
            menu_id: "settings",
            name: "Settings",
        },
    };

    #[test]
    fn the_hand_and_only_the_menu_item_it_leads_to_are_marked() {
        let mut b = Board::default();
        assert!(!b.any() && !b.leads_to("progress"));
        assert_eq!(
            (b.description().as_str(), b.hover()),
            ("TenCalmDigits", None)
        );
        b.set(INSIGHT, true);
        assert!(b.any() && b.leads_to("progress") && !b.leads_to("settings"));
        assert_eq!(b.description(), "TenCalmDigits, something new in Progress");
        assert_eq!(b.hover().as_deref(), Some("something new in Progress"));
        b.set(INSIGHT, false);
        assert_eq!(b, Board::default());
    }

    #[test]
    fn another_signal_needs_nothing_new_and_one_clearing_leaves_the_rest() {
        let mut b = Board::default();
        b.set(INSIGHT, true);
        b.set(OTHER, true);
        assert_eq!(b.description(), "TenCalmDigits, something new in Progress");
        b.set(INSIGHT, false);
        assert!(b.leads_to("progress"), "the other still leads there");
        b.set(ELSEWHERE, true);
        assert_eq!(
            b.hover().as_deref(),
            Some("something new in Progress and Settings")
        );
        b.set(OTHER, false);
        assert!(!b.leads_to("progress") && b.leads_to("settings") && b.any());
    }

    #[test]
    fn the_menu_dot_is_a_small_blue_dot() {
        let d = menu_dot();
        let at = |x: u32, y: u32| d.rgba()[((y * d.width() + x) * 4) as usize..][..4].to_vec();
        assert_eq!(at(18, 18), [BLUE[0], BLUE[1], BLUE[2], 255]);
        assert_eq!(at(18, 6)[3], 0, "small: clear well inside the image");
        assert_eq!(at(2, 2)[3], 0);
    }

    #[test]
    fn the_menu_item_the_insight_leads_to_is_registered() {
        let lib = include_str!("lib.rs");
        assert!(lib.contains(
            "app.manage(attention::MenuDots(vec![(attention::PROGRESS, progress.clone())]));"
        ));
        assert!(lib.contains("app.manage(attention::Attention::default());"));
    }
}
