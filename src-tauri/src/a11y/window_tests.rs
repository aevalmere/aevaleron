//! The bridge against a real window and the real UI Automation: a hidden
//! page window holding one of every kind of control, read and driven from
//! another thread through IUIAutomation, as a screen reader does.
//!
//! The test owns the UI thread (it runs the message loop), so it is
//! ignored in the normal run and run alone:
//!
//!   cargo test --lib ui::a11y::window_tests::a_reader_walks_and_drives_a_hidden_window
//!       -- --ignored --exact --test-threads=1 --nocapture

use std::sync::mpsc;
use std::time::{Duration, Instant};

use slint::ComponentHandle;
use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility as uia;
use windows::Win32::UI::Accessibility::{IUIAutomation, IUIAutomationElement};

use crate::shell::platform::{self, Spec};

use super::tree::Role;

/// One of every kind of control the pages use, with the accessible
/// properties the pages give theirs.
///
/// The macro warns that no edition is set. The app's build sets none either
/// (build.rs), and this page has to compile as the app's pages do.
#[allow(deprecated)]
mod page {
    slint::slint! {
        export component A11yPage inherits Window {
            in-out property <int> saves: 0;
            in-out property <bool> on: false;
            in-out property <float> level: 2;
            in-out property <string> typed <=> field.text;
            in-out property <bool> open: false;
            in-out property <string> picked: "Beta";
            in-out property <int> edits: 0;
            out property <bool> field-focused: field.has-focus;
            out property <bool> save-focused: save-fs.has-focus;
            in property <styled-text> prose;

            width: 400px;
            height: 300px;

            Rectangle {
                x: 10px;
                y: 10px;
                width: 100px;
                height: 30px;
                accessible-role: button;
                accessible-label: "Save";
                accessible-description: "Keeps what you changed";
                accessible-action-default => {
                    root.saves += 1;
                }
                save-fs := FocusScope { }
            }

            Text {
                x: 120px;
                y: 10px;
                width: 150px;
                height: 30px;
                text: "Saved " + root.saves + " times";
            }

            Rectangle {
                x: 10px;
                y: 50px;
                width: 40px;
                height: 24px;
                accessible-role: switch;
                accessible-label: "Start with Windows";
                accessible-checkable: true;
                accessible-checked: root.on;
                accessible-action-default => {
                    root.on = !root.on;
                }
            }

            Rectangle {
                x: 10px;
                y: 90px;
                width: 200px;
                height: 24px;
                accessible-role: slider;
                accessible-label: "Glass";
                accessible-value: root.level;
                accessible-value-minimum: 0;
                accessible-value-maximum: 4;
                accessible-value-step: 1;
                accessible-action-increment => {
                    root.level += 1;
                }
                accessible-action-decrement => {
                    root.level -= 1;
                }
                accessible-action-set-value(v) => {
                    root.level = v.to-float();
                }
            }

            Rectangle {
                x: 10px;
                y: 130px;
                width: 200px;
                height: 30px;
                accessible-role: text-input;
                accessible-label: "Filter";
                accessible-placeholder-text: "Filter models";
                field := TextInput {
                    text: "gpt";
                    accessible-role: none;
                    edited => {
                        root.edits += 1;
                    }
                }
            }

            // An icon, drawn as text in the icon font: not words.
            Text {
                x: 290px;
                y: 50px;
                text: "\u{e721}";
            }

            // Text a person can select: a read-only field with no name.
            TextInput {
                x: 230px;
                y: 90px;
                width: 160px;
                height: 20px;
                read-only: true;
                text: "Words to select";
            }

            // An answer's prose.
            StyledText {
                x: 230px;
                y: 130px;
                width: 160px;
                height: 30px;
                text: root.prose;
            }

            Rectangle {
                visible: false;
                x: 10px;
                y: 170px;
                width: 100px;
                height: 30px;
                accessible-role: button;
                accessible-label: "Hidden";
            }

            Rectangle {
                x: 10px;
                y: 170px;
                width: 200px;
                height: 60px;
                accessible-role: list;
                accessible-label: "Models";
                for name[i] in ["Alpha", "Beta"]: Rectangle {
                    y: i * 30px;
                    height: 30px;
                    accessible-role: list-item;
                    accessible-label: name;
                    accessible-item-selected: root.picked == name;
                    accessible-item-index: i;
                    accessible-item-count: 2;
                    accessible-action-default => {
                        root.picked = name;
                    }
                }
            }

            Flickable {
                x: 220px;
                y: 170px;
                width: 100px;
                height: 60px;
                content-height: 400px;
                Rectangle {
                    y: 300px;
                    height: 30px;
                    accessible-role: button;
                    accessible-label: "Far down";
                }
            }

            Rectangle {
                x: 10px;
                y: 240px;
                width: 150px;
                height: 30px;
                accessible-role: button;
                accessible-label: "More";
                accessible-expandable: true;
                accessible-expanded: root.open;
                accessible-action-expand => {
                    root.open = !root.open;
                }
            }
        }
    }
}

use page::A11yPage;

const UI_WAIT: Duration = Duration::from_secs(20);

fn on_ui<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    let (tx, rx) = mpsc::channel();
    platform::post(Box::new(move || {
        let _ = tx.send(f());
    }))
    .expect("the UI thread takes tasks");
    rx.recv_timeout(UI_WAIT).expect("the UI thread answered")
}

thread_local! {
    static PAGE: std::cell::RefCell<Option<A11yPage>> = const { std::cell::RefCell::new(None) };
    static KEEPER: std::cell::RefCell<Option<crate::ui::BlankWindow>> =
        const { std::cell::RefCell::new(None) };
}

fn spec(label: &str, size: (i32, i32)) -> Spec {
    Spec {
        label: label.into(),
        layered: false,
        rect: (0, 0, size.0, size.1),
        maximizable: false,
        no_activate: true,
        title: "Accessibility test".into(),
    }
}

/// Reads a property of the page on the UI thread.
fn page<R: Send + 'static>(f: impl FnOnce(&A11yPage) -> R + Send + 'static) -> R {
    on_ui(move || PAGE.with(|p| f(p.borrow().as_ref().expect("the page"))))
}

/// Waits until the page says so; the page changes a moment after a reader
/// asks, on the UI thread.
fn until(what: &str, f: impl Fn(&A11yPage) -> bool + Send + Clone + 'static) {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let g = f.clone();
        if page(move |p| g(p)) {
            return;
        }
        assert!(Instant::now() < end, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Reader {
    uia: IUIAutomation,
    root: IUIAutomationElement,
}

impl Reader {
    fn new(hwnd: isize) -> Reader {
        // SAFETY: COM on this thread, then the standard UI Automation
        // client object and the element of our own window.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let uia: IUIAutomation =
                CoCreateInstance(&uia::CUIAutomation, None, CLSCTX_INPROC_SERVER)
                    .expect("UI Automation");
            let root = uia
                .ElementFromHandle(HWND(hwnd as _))
                .expect("the window's element");
            Reader { uia, root }
        }
    }

    /// Every element under the window: (name, control type, element).
    fn all(&self) -> Vec<(String, i32, IUIAutomationElement)> {
        // SAFETY: calls on live UI Automation objects.
        unsafe {
            let cond = self.uia.CreateTrueCondition().expect("a condition");
            let found = self
                .root
                .FindAll(uia::TreeScope_Descendants, &cond)
                .expect("the descendants");
            (0..found.Length().expect("a length"))
                .filter_map(|i| found.GetElement(i).ok())
                .map(|e| {
                    let name = e.CurrentName().map(|n| n.to_string()).unwrap_or_default();
                    let kind = e.CurrentControlType().map(|k| k.0).unwrap_or(0);
                    (name, kind, e)
                })
                .collect()
        }
    }

    fn find(&self, name: &str) -> IUIAutomationElement {
        self.all()
            .into_iter()
            .find(|(n, _, _)| n == name)
            .map(|(_, _, e)| e)
            .unwrap_or_else(|| panic!("no element called {name}"))
    }
}

fn pattern<I: Interface>(e: &IUIAutomationElement, id: uia::UIA_PATTERN_ID) -> I {
    // SAFETY: a call on a live element.
    unsafe { e.GetCurrentPatternAs::<I>(id) }.expect("the pattern")
}

fn drive(hwnd: isize) {
    // What the UI thread itself sees: the copy, before any reader asked.
    let outline = on_ui(move || super::copy_now(hwnd).expect("a copy").outline());
    println!("{outline}");
    let copy = on_ui(move || super::copy_now(hwnd).expect("a copy"));
    let named = |name: &str| {
        copy.nodes()
            .iter()
            .find(|n| n.name == name)
            .unwrap_or_else(|| panic!("no node called {name}\n{outline}"))
            .clone()
    };
    assert_eq!(named("Save").role, Role::Button);
    assert!(named("Save").can.press);
    assert_eq!(named("Save").description, "Keeps what you changed");
    assert_eq!(named("Saved 0 times").role, Role::Text);
    assert_eq!(named("Start with Windows").checked, Some(false));
    let glass = named("Glass");
    assert_eq!(
        (glass.number, glass.min, glass.max, glass.step),
        (Some(2.0), Some(0.0), Some(4.0), Some(1.0))
    );
    let filter = named("Filter");
    assert_eq!(filter.role, Role::TextInput);
    assert_eq!(filter.value.as_deref(), Some("gpt"));
    assert_eq!(filter.placeholder, "Filter models");
    assert!(
        copy.nodes()
            .iter()
            .filter(|n| n.role == Role::TextInput)
            .count()
            == 1,
        "the field is one node, not the box and its input\n{outline}"
    );
    assert!(
        !copy.nodes().iter().any(|n| n.name == "Hidden"),
        "what is not shown is not in the tree\n{outline}"
    );
    let far = named("Far down");
    assert!(far.offscreen, "scrolled out of view, still reachable");
    let models = named("Models");
    assert_eq!(models.children.len(), 2);
    assert_eq!(named("Beta").selected, Some(true));
    assert_eq!(named("Beta").position, (2, 2));
    assert_eq!(named("Beta").parent, Some(models.id));
    assert_eq!(named("More").expanded, Some(false));
    // An icon is passed over; selectable words and styled prose are text.
    assert!(
        !copy.nodes().iter().any(|n| n.name.contains('\u{e721}')),
        "an icon glyph is not read out\n{outline}"
    );
    let words = named("Words to select");
    assert_eq!((words.role, words.value.clone()), (Role::Text, None));
    assert_eq!(named("Styled words, with a link.").role, Role::Text);
    assert!(copy.problems().is_empty(), "{:?}", copy.problems());
    // The boxes are the items' own, in the window's pixels.
    let scale = on_ui(|| {
        PAGE.with(|p| {
            p.borrow()
                .as_ref()
                .expect("the page")
                .window()
                .scale_factor()
        })
    });
    let save = named("Save").rect;
    let s = f64::from(scale);
    assert!((save.x - 10.0 * s).abs() < 1.0 && (save.y - 10.0 * s).abs() < 1.0);
    assert!((save.w - 100.0 * s).abs() < 1.0 && (save.h - 30.0 * s).abs() < 1.0);
    let beta = named("Beta").rect;
    assert!(
        (beta.x - 10.0 * s).abs() < 1.0 && (beta.y - 200.0 * s).abs() < 1.0,
        "{beta:?}"
    );
    assert!(!on_ui(move || super::hook::served(hwnd)));

    // A reader, on this thread, through UI Automation itself.
    let reader = Reader::new(hwnd);
    assert!(
        on_ui(move || super::hook::served(hwnd)),
        "WM_GETOBJECT was answered"
    );
    let all = reader.all();
    let names: Vec<&str> = all.iter().map(|(n, _, _)| n.as_str()).collect();
    println!("UI Automation sees: {names:?}");
    for want in [
        "Save",
        "Saved 0 times",
        "Start with Windows",
        "Glass",
        "Filter",
        "Models",
        "Alpha",
        "Beta",
        "Far down",
        "More",
        "Words to select",
        "Styled words, with a link.",
    ] {
        assert!(
            names.contains(&want),
            "UI Automation does not see {want}: {names:?}"
        );
    }
    assert!(!names.contains(&"Hidden"));
    let kind = |name: &str| all.iter().find(|(n, _, _)| n == name).map(|(_, k, _)| *k);
    assert_eq!(kind("Save"), Some(uia::UIA_ButtonControlTypeId.0));
    assert_eq!(kind("Saved 0 times"), Some(uia::UIA_TextControlTypeId.0));
    assert_eq!(kind("Glass"), Some(uia::UIA_SliderControlTypeId.0));
    assert_eq!(kind("Filter"), Some(uia::UIA_EditControlTypeId.0));
    assert_eq!(kind("Words to select"), Some(uia::UIA_TextControlTypeId.0));
    assert_eq!(kind("Models"), Some(uia::UIA_ListControlTypeId.0));
    assert_eq!(kind("Beta"), Some(uia::UIA_ListItemControlTypeId.0));

    // SAFETY: calls on live UI Automation objects, here to the end.
    unsafe {
        // Its box on the screen is inside the window's.
        let win = reader
            .root
            .CurrentBoundingRectangle()
            .expect("the window's box");
        let b = reader
            .find("Save")
            .CurrentBoundingRectangle()
            .expect("a box");
        assert!(b.right > b.left && b.bottom > b.top, "{b:?}");
        assert!(b.left >= win.left && b.top >= win.top, "{b:?} in {win:?}");
        assert_eq!(
            reader
                .find("Save")
                .CurrentHelpText()
                .expect("help")
                .to_string(),
            "Keeps what you changed"
        );

        // Press: the page's own action runs, and the label that counts
        // presses reads the new words through the same reader.
        let invoke: uia::IUIAutomationInvokePattern =
            pattern(&reader.find("Save"), uia::UIA_InvokePatternId);
        invoke.Invoke().expect("pressed");
        until("the press reached the page", |p| p.get_saves() == 1);
        let end = Instant::now() + Duration::from_secs(5);
        while !reader.all().iter().any(|(n, _, _)| n == "Saved 1 times") {
            assert!(Instant::now() < end, "the reader never saw the new words");
            std::thread::sleep(Duration::from_millis(30));
        }

        // Switch.
        let switch = reader.find("Start with Windows");
        let toggle: uia::IUIAutomationTogglePattern = pattern(&switch, uia::UIA_TogglePatternId);
        assert_eq!(
            toggle.CurrentToggleState().expect("state"),
            uia::ToggleState_Off
        );
        toggle.Toggle().expect("switched");
        until("the switch went on", |p| p.get_on());
        let end = Instant::now() + Duration::from_secs(5);
        while toggle.CurrentToggleState().expect("state") != uia::ToggleState_On {
            assert!(Instant::now() < end, "the reader never saw the switch on");
            std::thread::sleep(Duration::from_millis(30));
        }

        // Slider: its range, and a number set.
        let range: uia::IUIAutomationRangeValuePattern =
            pattern(&reader.find("Glass"), uia::UIA_RangeValuePatternId);
        assert_eq!(range.CurrentValue().expect("value"), 2.0);
        assert_eq!(range.CurrentMinimum().expect("min"), 0.0);
        assert_eq!(range.CurrentMaximum().expect("max"), 4.0);
        range.SetValue(4.0).expect("set");
        until("the slider moved", |p| p.get_level() == 4.0);
        assert!(range.SetValue(40.0).is_err(), "past the end is refused");

        // Field: read, write (the page hears "edited"), focus.
        let field = reader.find("Filter");
        let value: uia::IUIAutomationValuePattern = pattern(&field, uia::UIA_ValuePatternId);
        assert_eq!(value.CurrentValue().expect("text").to_string(), "gpt");
        value.SetValue(&BSTR::from("claude")).expect("written");
        until("the field took the text", |p| p.get_typed() == "claude");
        until("the page heard the edit", |p| p.get_edits() == 1);
        field.SetFocus().expect("focused");
        until("the keyboard is in the field", |p| p.get_field_focused());
        reader.find("Save").SetFocus().expect("focused");
        until("the keyboard is on the button", |p| p.get_save_focused());

        // A row is chosen.
        let alpha = reader.find("Alpha");
        let item: uia::IUIAutomationSelectionItemPattern =
            pattern(&alpha, uia::UIA_SelectionItemPatternId);
        assert!(!item.CurrentIsSelected().expect("state").as_bool());
        item.Select().expect("chosen");
        until("the row was chosen", |p| p.get_picked() == "Alpha");

        // A section opens.
        let more: uia::IUIAutomationExpandCollapsePattern =
            pattern(&reader.find("More"), uia::UIA_ExpandCollapsePatternId);
        assert_eq!(
            more.CurrentExpandCollapseState().expect("state"),
            uia::ExpandCollapseState_Collapsed
        );
        more.Expand().expect("opened");
        until("the section opened", |p| p.get_open());

        // The point under the middle of the switch is the switch.
        let b = switch.CurrentBoundingRectangle().expect("a box");
        let at = windows::Win32::Foundation::POINT {
            x: (b.left + b.right) / 2,
            y: (b.top + b.bottom) / 2,
        };
        let provider = super::hook::provider_for(hwnd, 0).expect("the window's provider");
        let root: uia::IRawElementProviderFragmentRoot = provider.cast().expect("a root");
        let hit = root
            .ElementProviderFromPoint(f64::from(at.x), f64::from(at.y))
            .expect("a hit");
        let hit: uia::IRawElementProviderSimple = hit.cast().expect("a provider");
        let name = hit
            .GetPropertyValue(uia::UIA_NamePropertyId)
            .expect("a name");
        assert_eq!(
            name.Anonymous.Anonymous.Anonymous.bstrVal.to_string(),
            "Start with Windows"
        );

        // Words spoken through the window's own provider go out.
        assert!(
            on_ui(move || super::say(hwnd, "Saved.", false))
                || !uia::UiaClientsAreListening().as_bool(),
            "a served window speaks through its own provider"
        );
    }

    // The window goes: the reader is told, not left with a dead element.
    on_ui(|| {
        if let Some(p) = PAGE.with(|p| p.borrow_mut().take()) {
            let _ = p.hide();
        }
    });
    on_ui(move || platform::destroy_window(hwnd));
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        on_ui(move || super::copy_now(hwnd).is_none()),
        "the window's record is gone"
    );
}

struct EndLoop;

impl Drop for EndLoop {
    fn drop(&mut self) {
        platform::request_exit(0);
    }
}

#[test]
#[ignore = "owns the UI thread; run it alone, see the module docs"]
fn a_reader_walks_and_drives_a_hidden_window() {
    platform::init();
    let (keeper, _) = crate::ui::create(spec("a11y-keeper", (1, 1)), crate::ui::BlankWindow::new)
        .expect("the keeper");
    KEEPER.with(|k| *k.borrow_mut() = Some(keeper));
    let (page, hwnd) =
        crate::ui::create(spec("a11y-page", (400, 300)), A11yPage::new).expect("the page");
    page.set_prose(
        slint::StyledText::from_markdown("Styled **words**, with a [link](https://example.com).")
            .expect("markdown"),
    );
    PAGE.with(|p| *p.borrow_mut() = Some(page));

    let driver = std::thread::spawn(move || {
        let _end = EndLoop;
        drive(hwnd);
    });
    platform::run_loop();
    let outcome = driver.join();
    PAGE.with(|p| p.borrow_mut().take());
    if let Some(k) = KEEPER.with(|k| k.borrow_mut().take()) {
        let _ = k.hide();
    }
    if let Err(e) = outcome {
        std::panic::resume_unwind(e);
    }
}
