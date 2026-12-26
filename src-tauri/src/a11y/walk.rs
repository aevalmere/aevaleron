//! From Slint's item tree to our copy of it, and from a screen reader's
//! request back to the item. UI thread only.
//!
//! Slint 1.19 feeds AccessKit only inside its winit backend. For a platform
//! of our own (shell::platform) it still gives everything that feed is
//! built from: every item says whether it is accessible, its role, each
//! accessible-* property as a string, which accessible actions it takes,
//! and runs them. Those live in i-slint-core and reach us through
//! slint::private_unstable_api, the door Slint's generated code uses, so
//! this file is the one place that depends on it. The crate is pinned to
//! one Slint release by Cargo.lock; a new release is checked here first.
//!
//! Not reachable through that door, and so not covered: popups made with
//! PopupWindow (the pages draw their menus as plain items, which are
//! covered), and the caret and selection inside a text field (a reader
//! gets the field's whole text, not its lines).

use std::collections::HashMap;

use slint::private_unstable_api::re_exports as sp;
use sp::{AccessibilityAction, AccessibleRole, AccessibleStringProperty as Prop, ItemRc, ItemWeak};

use super::tree::{Can, Landmark, Live, Node, Rect, Role, Tree};

/// The ids nodes keep from one copy to the next, so a reader that holds
/// node 12 still means the same button after the page changed elsewhere.
/// An item is known by the component instance it belongs to and its index
/// there, as Slint itself tells items apart.
#[derive(Default)]
pub struct Ids {
    known: HashMap<(usize, u32), i32>,
    next: i32,
}

impl Ids {
    fn of(&mut self, item: &ItemRc, seen: &mut Vec<(usize, u32)>) -> i32 {
        let key = (
            sp::VRef::as_ptr(sp::VRc::borrow(item.item_tree())).as_ptr() as usize,
            item.index(),
        );
        seen.push(key);
        if let Some(id) = self.known.get(&key) {
            return *id;
        }
        self.next = if self.next >= i32::MAX - 1 {
            1
        } else {
            self.next + 1
        };
        self.known.insert(key, self.next);
        self.next
    }

    /// Forgets the items that were not in the last copy: their component
    /// is gone, and its address may be handed to another.
    fn keep(&mut self, seen: &[(usize, u32)]) {
        let seen: std::collections::HashSet<&(usize, u32)> = seen.iter().collect();
        self.known.retain(|k, _| seen.contains(k));
    }
}

/// A copy, and the way back from each node to its item.
pub struct Built {
    pub tree: Tree,
    pub items: HashMap<i32, ItemWeak>,
}

fn role_of(r: AccessibleRole) -> Option<Role> {
    Some(match r {
        AccessibleRole::None => return None,
        AccessibleRole::Button => Role::Button,
        AccessibleRole::Checkbox => Role::Checkbox,
        AccessibleRole::Combobox => Role::Combobox,
        AccessibleRole::Groupbox => Role::Group,
        AccessibleRole::Image => Role::Image,
        AccessibleRole::List => Role::List,
        AccessibleRole::Slider => Role::Slider,
        AccessibleRole::Spinbox => Role::Spinbox,
        AccessibleRole::Tab => Role::Tab,
        AccessibleRole::TabList => Role::TabList,
        AccessibleRole::TabPanel => Role::TabPanel,
        AccessibleRole::Text => Role::Text,
        AccessibleRole::Table => Role::Table,
        AccessibleRole::Tree => Role::Tree,
        AccessibleRole::ProgressIndicator => Role::Progress,
        AccessibleRole::TextInput => Role::TextInput,
        AccessibleRole::Switch => Role::Switch,
        AccessibleRole::ListItem => Role::ListItem,
        AccessibleRole::RadioButton => Role::RadioButton,
        AccessibleRole::RadioGroup => Role::RadioGroup,
        AccessibleRole::WindowTitleBar => Role::TitleBar,
        AccessibleRole::Banner => Role::Landmark(Landmark::Banner),
        AccessibleRole::Complementary => Role::Landmark(Landmark::Complementary),
        AccessibleRole::ContentInfo => Role::Landmark(Landmark::ContentInfo),
        AccessibleRole::Form => Role::Landmark(Landmark::Form),
        AccessibleRole::Main => Role::Landmark(Landmark::Main),
        AccessibleRole::Navigation => Role::Landmark(Landmark::Navigation),
        AccessibleRole::Region => Role::Landmark(Landmark::Region),
        AccessibleRole::Search => Role::Landmark(Landmark::Search),
        // A role a later Slint adds: still in the tree, as a plain thing.
        #[allow(unreachable_patterns)]
        _ => Role::Unknown,
    })
}

/// The first built-in TextInput at or under an item, not looking inside
/// another accessible item (that one speaks for its own field).
fn text_input(
    item: &ItemRc,
    top: bool,
) -> Option<sp::VRcMapped<sp::ItemTreeVTable, sp::TextInput>> {
    if let Some(t) = item.downcast::<sp::TextInput>() {
        return Some(t);
    }
    if !top && item.is_accessible() {
        return None;
    }
    let mut child = item.first_child();
    while let Some(c) = child {
        child = c.next_sibling();
        if let Some(t) = text_input(&c, false) {
            return Some(t);
        }
    }
    None
}

/// Text a reader should pass over: nothing, or only glyphs of the icon
/// font (the Private Use Area, where Segoe MDL2 Assets keeps its icons).
/// Read out, an icon is a code point; what it means is said by the
/// control it sits in.
fn silent(text: &str) -> bool {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .all(|c| ('\u{E000}'..='\u{F8FF}').contains(&c))
}

/// The words of styled text, without its styles: its paragraphs, one a
/// line. Slint keeps the paragraphs to itself and offers the words only
/// inside i-slint-core, which this crate does not name, so they are read
/// from the value's Debug form: each paragraph is written there as
/// StyledTextParagraph { text: "...", .. }, the text as a Rust string. A
/// Slint that writes it differently fails the test below.
fn plain(styled: &sp::StyledText) -> String {
    plain_of_debug(&format!("{styled:?}"))
}

fn plain_of_debug(debug: &str) -> String {
    const OPEN: &str = "StyledTextParagraph { text: \"";
    let mut out = String::new();
    let mut rest = debug;
    let mut first = true;
    while let Some(at) = rest.find(OPEN) {
        rest = &rest[at + OPEN.len()..];
        if !first {
            out.push('\n');
        }
        first = false;
        let mut chars = rest.char_indices();
        let mut end = rest.len();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => {
                    end = i + 1;
                    break;
                }
                '\\' => match chars.next().map(|(_, e)| e) {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('0') => out.push('\0'),
                    Some('u') => {
                        let hex: String = chars
                            .by_ref()
                            .map(|(_, h)| h)
                            .skip_while(|h| *h == '{')
                            .take_while(|h| *h != '}')
                            .collect();
                        if let Some(ch) =
                            u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
                        {
                            out.push(ch);
                        }
                    }
                    Some(e) => out.push(e),
                    None => {}
                },
                c => out.push(c),
            }
        }
        rest = &rest[end..];
    }
    out
}

struct Walk<'a> {
    ids: &'a mut Ids,
    seen: Vec<(usize, u32)>,
    tree: Tree,
    items: HashMap<i32, ItemWeak>,
    scale: f64,
    focus: Option<ItemRc>,
}

/// An axis-aligned box in the window, logical pixels.
#[derive(Clone, Copy)]
struct Area {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Area {
    fn cut(self, o: Area) -> Area {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = (self.x + self.w).min(o.x + o.w);
        let b = (self.y + self.h).min(o.y + o.h);
        Area {
            x,
            y,
            w: (r - x).max(0.0),
            h: (b - y).max(0.0),
        }
    }

    fn empty(self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
}

impl Walk<'_> {
    fn text(item: &ItemRc, p: Prop) -> Option<String> {
        item.accessible_string_property(p).map(|s| s.to_string())
    }

    fn flag(item: &ItemRc, p: Prop) -> Option<bool> {
        item.accessible_string_property(p).map(|s| s == "true")
    }

    fn number(item: &ItemRc, p: Prop) -> Option<f64> {
        item.accessible_string_property(p)
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|n| n.is_finite())
    }

    /// The node an item becomes; None for one a reader should not stop
    /// on (see silent, and prose with nothing in it).
    fn node(
        &mut self,
        item: &ItemRc,
        role: Role,
        parent: i32,
        at: Area,
        clip: Area,
    ) -> Option<i32> {
        if role == Role::Text && silent(&Self::text(item, Prop::Label).unwrap_or_default()) {
            return None;
        }
        // Text a person can select is a read-only field with no name of
        // its own (an answer's prose, a code block): to a reader it is
        // text, and what it says is its name.
        let mut prose = None;
        if role == Role::TextInput
            && Self::text(item, Prop::Label).is_none_or(|l| l.trim().is_empty())
            && Self::text(item, Prop::PlaceholderText).is_none_or(|p| p.trim().is_empty())
        {
            if let Some(input) = text_input(item, true) {
                let input = input.as_pin_ref();
                if input.read_only() && input.input_type() != sp::InputType::Password {
                    let said =
                        Self::text(item, Prop::Value).unwrap_or_else(|| input.text().to_string());
                    if silent(&said) {
                        return None;
                    }
                    prose = Some(said);
                }
            }
        }
        let id = self.ids.of(item, &mut self.seen);
        let s = self.scale;
        let acts = item.supported_accessibility_actions();
        let can = Can {
            press: acts.contains(sp::SupportedAccessibilityAction::Default),
            increment: acts.contains(sp::SupportedAccessibilityAction::Increment),
            decrement: acts.contains(sp::SupportedAccessibilityAction::Decrement),
            expand: acts.contains(sp::SupportedAccessibilityAction::Expand),
            set_value: acts.contains(sp::SupportedAccessibilityAction::SetValue),
        };
        let checkable = Self::flag(item, Prop::Checkable).unwrap_or(false)
            || matches!(role, Role::Switch | Role::Checkbox);
        let mut n = Node {
            id,
            parent: Some(parent),
            role,
            name: Self::text(item, Prop::Label).unwrap_or_default(),
            description: Self::text(item, Prop::Description).unwrap_or_default(),
            placeholder: Self::text(item, Prop::PlaceholderText).unwrap_or_default(),
            author_id: Self::text(item, Prop::Id).unwrap_or_default(),
            value: Self::text(item, Prop::Value),
            number: Self::number(item, Prop::Value),
            min: Self::number(item, Prop::ValueMinimum),
            max: Self::number(item, Prop::ValueMaximum),
            step: Self::number(item, Prop::ValueStep),
            rect: Rect {
                x: f64::from(at.x) * s,
                y: f64::from(at.y) * s,
                w: f64::from(at.w) * s,
                h: f64::from(at.h) * s,
            },
            enabled: Self::flag(item, Prop::Enabled).unwrap_or(true),
            offscreen: at.cut(clip).empty(),
            checked: checkable.then(|| Self::flag(item, Prop::Checked).unwrap_or(false)),
            expanded: Self::flag(item, Prop::Expandable)
                .unwrap_or(false)
                .then(|| Self::flag(item, Prop::Expanded).unwrap_or(false)),
            selected: match (
                Self::flag(item, Prop::ItemSelectable),
                Self::flag(item, Prop::ItemSelected),
            ) {
                (Some(true), sel) => Some(sel.unwrap_or(false)),
                (_, Some(sel)) => Some(sel),
                _ => None,
            },
            read_only: Self::flag(item, Prop::ReadOnly).unwrap_or(false),
            live: match Self::text(item, Prop::LiveRegion).as_deref() {
                Some("polite") => Live::Polite,
                Some("assertive") => Live::Assertive,
                _ => Live::Off,
            },
            vertical: Self::text(item, Prop::Orientation).map(|o| o == "vertical"),
            can,
            position: (
                Self::number(item, Prop::ItemIndex).map_or(0, |i| i as i32 + 1),
                Self::number(item, Prop::ItemCount).map_or(0, |c| c as i32),
            ),
            delegate: Self::number(item, Prop::DelegateFocus)
                .filter(|d| *d >= 0.0)
                .map(|d| d as usize),
            ..Node::default()
        };
        if let Some(said) = prose {
            n.role = Role::Text;
            n.name = said;
            n.value = None;
            n.number = None;
            n.read_only = true;
        } else if role == Role::TextInput {
            if let Some(input) = text_input(item, true) {
                let input = input.as_pin_ref();
                n.password = input.input_type() == sp::InputType::Password;
                n.multiline = !input.single_line();
                n.read_only = n.read_only || input.read_only();
                if n.value.is_none() {
                    n.value = Some(input.text().to_string());
                }
            }
            // What is typed into a password field is nobody else's.
            if n.password {
                n.value = Some(String::new());
            }
            n.number = None;
        }
        self.tree.push(n);
        self.items.insert(id, item.downgrade());
        Some(id)
    }

    /// One item and everything under it. origin: where the item's parent
    /// starts in the window. clip: what of the window is still in view
    /// here. parent: the node the nearest accessible ancestor became.
    fn visit(&mut self, item: &ItemRc, origin: (f32, f32), clip: Area, parent: i32, top: bool) {
        let g = item.geometry();
        let at = Area {
            x: origin.0 + g.origin.x,
            y: origin.1 + g.origin.y,
            w: g.size.width,
            h: g.size.height,
        };
        let mut clip = clip;
        if item.borrow().as_ref().clips_children() {
            clip = clip.cut(at);
            // Nothing under a box cut to nothing can be seen: this is how
            // "visible: false" looks from here, and a collapsed section.
            if at.w <= 0.0 || at.h <= 0.0 {
                return;
            }
        }
        let mut parent = parent;
        if !top && item.is_accessible() {
            if let Some(role) = role_of(item.accessible_role()) {
                if let Some(id) = self.node(item, role, parent, at, clip) {
                    parent = id;
                }
            }
        }
        if !item.is_accessible() {
            // An answer's prose is a StyledText, which Slint gives no
            // role: it is text all the same.
            if let Some(styled) = item.downcast::<sp::StyledTextItem>() {
                let said = plain(
                    &sp::StyledTextItem::FIELD_OFFSETS
                        .text()
                        .apply_pin(styled.as_pin_ref())
                        .get(),
                );
                if !silent(&said) {
                    let id = self.ids.of(item, &mut self.seen);
                    let s = self.scale;
                    self.tree.push(Node {
                        id,
                        parent: Some(parent),
                        role: Role::Text,
                        name: said,
                        rect: Rect {
                            x: f64::from(at.x) * s,
                            y: f64::from(at.y) * s,
                            w: f64::from(at.w) * s,
                            h: f64::from(at.h) * s,
                        },
                        enabled: true,
                        offscreen: at.cut(clip).empty(),
                        read_only: true,
                        ..Node::default()
                    });
                    self.items.insert(id, item.downgrade());
                }
            }
        }
        if self.focus.as_ref() == Some(item) {
            self.tree.focus = parent;
        }
        let mut child = item.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            self.visit(&c, (at.x, at.y), clip, parent, false);
        }
    }
}

/// Copies the page in a window. title and active are the window's own,
/// read by the caller from Windows.
pub fn build(window: &slint::Window, title: &str, active: bool, ids: &mut Ids) -> Built {
    let inner = sp::WindowInner::from_pub(window);
    let scale = f64::from(window.scale_factor());
    let size = window.size();
    let whole = Rect {
        x: 0.0,
        y: 0.0,
        w: f64::from(size.width),
        h: f64::from(size.height),
    };
    let mut walk = Walk {
        ids,
        seen: Vec::new(),
        tree: Tree::new(title, whole),
        items: HashMap::new(),
        scale,
        focus: inner.focus_item.borrow().upgrade(),
    };
    walk.tree.active = active;
    if let Some(component) = inner.try_component() {
        let root = ItemRc::new(component, 0);
        let clip = Area {
            x: 0.0,
            y: 0.0,
            w: (whole.w / scale) as f32,
            h: (whole.h / scale) as f32,
        };
        walk.visit(&root, (0.0, 0.0), clip, 0, true);
    }
    walk.tree.settle_focus();
    let seen = std::mem::take(&mut walk.seen);
    walk.ids.keep(&seen);
    Built {
        tree: walk.tree,
        items: walk.items,
    }
}

/// What a screen reader asks a node to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Press it, switch it, choose it: its one main thing.
    Press,
    Increment,
    Decrement,
    Expand,
    SetValue(String),
    SetNumber(f64),
    /// Put the keyboard on it.
    Focus,
}

/// Does it. The item decides what its action means; an item that does not
/// take the action ignores it.
pub fn perform(window: &slint::Window, item: &ItemRc, action: &Action) {
    let acts = item.supported_accessibility_actions();
    match action {
        Action::Press => item.accessible_action(&AccessibilityAction::Default),
        Action::Increment => item.accessible_action(&AccessibilityAction::Increment),
        Action::Decrement => item.accessible_action(&AccessibilityAction::Decrement),
        Action::Expand => item.accessible_action(&AccessibilityAction::Expand),
        Action::SetValue(v) => {
            if acts.contains(sp::SupportedAccessibilityAction::SetValue) {
                item.accessible_action(&AccessibilityAction::SetValue(v.as_str().into()));
            } else if let Some(input) = text_input(item, true) {
                // A plain field: write it as typing would, and say so.
                let pin = input.as_pin_ref();
                if pin.enabled() && !pin.read_only() {
                    sp::TextInput::FIELD_OFFSETS
                        .text()
                        .apply_pin(pin)
                        .set(v.as_str().into());
                    sp::TextInput::FIELD_OFFSETS
                        .edited()
                        .apply_pin(pin)
                        .call(&());
                }
            }
        }
        Action::SetNumber(v) => {
            if acts.contains(sp::SupportedAccessibilityAction::SetValue) {
                item.accessible_action(&AccessibilityAction::SetValue(sp::format!("{v}")));
                return;
            }
            // Only steps: one toward the number asked for.
            let now = Walk::number(item, Prop::Value);
            match now {
                Some(n) if *v > n => item.accessible_action(&AccessibilityAction::Increment),
                Some(n) if *v < n => item.accessible_action(&AccessibilityAction::Decrement),
                _ => {}
            }
        }
        Action::Focus => focus(window, item),
    }
}

/// Whether an item is the other one or somewhere under it.
fn inside(top: &ItemRc, wanted: &ItemRc) -> bool {
    if top == wanted {
        return true;
    }
    let mut child = top.first_child();
    while let Some(c) = child {
        child = c.next_sibling();
        if inside(&c, wanted) {
            return true;
        }
    }
    false
}

/// Puts the keyboard on an item, or on the first thing inside it that
/// takes focus (a control is often a box with its focus scope or its field
/// inside). Slint walks on to the next thing that takes focus when the
/// item itself does not; if that lands outside the item, there was nothing
/// in it to focus and the keyboard goes back where it was.
fn focus(window: &slint::Window, item: &ItemRc) {
    let inner = sp::WindowInner::from_pub(window);
    let before = inner.focus_item.borrow().upgrade();
    inner.set_focus_item(item, true, sp::FocusReason::Programmatic);
    let now = inner.focus_item.borrow().upgrade();
    if now.as_ref().is_some_and(|n| inside(item, n)) {
        return;
    }
    match before {
        Some(b) => inner.set_focus_item(&b, true, sp::FocusReason::Programmatic),
        None => {
            if let Some(n) = now {
                inner.set_focus_item(&n, false, sp::FocusReason::Programmatic);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{plain, plain_of_debug, silent, sp};

    #[test]
    fn styled_text_is_read_as_its_words() {
        assert_eq!(plain(&sp::StyledText::default()), "");
        assert_eq!(
            plain(&sp::StyledText::from_plain_text(
                "He said \"no\" \\ twice\ttabbed, caf\u{e9} \u{2713}"
            )),
            "He said \"no\" \\ twice\ttabbed, caf\u{e9} \u{2713}"
        );
        let two = sp::StyledText::from_markdown(
            "Some **bold** and a [link](https://example.com).\n\nNext one.",
        )
        .expect("markdown");
        assert_eq!(plain(&two), "Some bold and a link.\nNext one.");
        // A paragraph that quotes the marker itself is still one paragraph.
        let tricky = sp::StyledText::from_plain_text("StyledTextParagraph { text: \"x\" }");
        assert_eq!(plain(&tricky), "StyledTextParagraph { text: \"x\" }");
        assert_eq!(plain_of_debug("nothing like it"), "");
    }

    #[test]
    fn icons_and_nothing_are_passed_over_and_words_are_not() {
        assert!(silent(""));
        assert!(silent("  \n"));
        assert!(silent("\u{e721}"));
        assert!(silent("\u{e8bd} \u{e73e}"));
        assert!(!silent("Search"));
        assert!(!silent("\u{e721} Search"));
        // Marks a page draws as text are words to a reader unless the
        // page names them: they are the page's to label.
        assert!(!silent("\u{2713}"));
        assert!(!silent("25"));
    }
}
