//! What a screen reader is told about one window: a flat copy of the page's
//! accessible items, taken on the UI thread and read from any thread.
//!
//! Nothing here touches Slint or Windows, so the walking order, the hit
//! test and what counts as a change are tested without a window.

use std::collections::HashMap;

/// What kind of thing a node is. Slint's accessible roles, plus the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    Window,
    Button,
    Checkbox,
    Combobox,
    Group,
    Image,
    List,
    ListItem,
    Slider,
    Spinbox,
    Tab,
    TabList,
    TabPanel,
    Text,
    Table,
    Tree,
    Progress,
    TextInput,
    Switch,
    RadioButton,
    RadioGroup,
    TitleBar,
    /// A named part of the page: main, navigation, search, form, or one
    /// with a name of its own (banner, region and the like).
    Landmark(Landmark),
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Landmark {
    Main,
    Navigation,
    Search,
    Form,
    Banner,
    Complementary,
    ContentInfo,
    Region,
}

/// How a change to a node is announced without being asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Live {
    #[default]
    Off,
    Polite,
    Assertive,
}

/// What can be done to a node (Slint's accessible actions it supports).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Can {
    pub press: bool,
    pub increment: bool,
    pub decrement: bool,
    pub expand: bool,
    pub set_value: bool,
}

/// A rectangle in the window's client area, physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn holds(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

/// One accessible item. Id 0 is the window itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub id: i32,
    pub parent: Option<i32>,
    pub children: Vec<i32>,
    pub role: Role,
    pub name: String,
    pub description: String,
    pub placeholder: String,
    /// accessible-id: a name for tests and scripts.
    pub author_id: String,
    pub value: Option<String>,
    pub number: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub rect: Rect,
    pub enabled: bool,
    /// Scrolled out of view: still there, and reachable.
    pub offscreen: bool,
    /// Some when the item can be checked.
    pub checked: Option<bool>,
    /// Some when the item opens and closes.
    pub expanded: Option<bool>,
    /// Some when the item can be the chosen one of a set.
    pub selected: Option<bool>,
    pub read_only: bool,
    pub password: bool,
    pub multiline: bool,
    pub live: Live,
    pub vertical: Option<bool>,
    pub can: Can,
    /// Its place in a set and the set's size, both from 1 (0 for not said).
    pub position: (i32, i32),
    /// accessible-delegate-focus: which child stands for this item's focus.
    pub delegate: Option<usize>,
}

impl Node {
    /// Whether Tab or a screen reader's "set focus" can land here.
    pub fn focusable(&self) -> bool {
        self.enabled
            && matches!(
                self.role,
                Role::Button
                    | Role::Checkbox
                    | Role::Combobox
                    | Role::ListItem
                    | Role::Slider
                    | Role::Spinbox
                    | Role::Switch
                    | Role::Tab
                    | Role::TextInput
                    | Role::RadioButton
            )
    }

    /// What a screen reader calls it: the label, or for a field with no
    /// label the hint shown while it is empty.
    pub fn spoken_name(&self) -> &str {
        if self.name.is_empty() && self.role == Role::TextInput {
            &self.placeholder
        } else {
            &self.name
        }
    }

    /// A number between two ends: a slider, a spin box, a progress bar.
    pub fn has_range(&self) -> bool {
        matches!(self.role, Role::Slider | Role::Spinbox | Role::Progress)
    }

    /// Words that can be read, and for a field written.
    pub fn has_value(&self) -> bool {
        match self.role {
            Role::TextInput | Role::Combobox => true,
            Role::Slider | Role::Spinbox | Role::Progress => false,
            _ => self.value.is_some() && self.checked.is_none(),
        }
    }

    /// Pressing it does its one thing (a switch is switched instead).
    pub fn can_press(&self) -> bool {
        self.can.press && self.checked.is_none() && !self.has_range()
    }

    pub fn can_select(&self) -> bool {
        self.selected.is_some() || matches!(self.role, Role::Tab | Role::RadioButton)
    }
}

/// The copy of one window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tree {
    nodes: Vec<Node>,
    at: HashMap<i32, usize>,
    /// The node the keyboard is on; 0 (the window) when none is.
    pub focus: i32,
    /// The window has the keyboard.
    pub active: bool,
}

impl Tree {
    /// A tree holding only the window.
    pub fn new(title: &str, rect: Rect) -> Tree {
        let mut t = Tree::default();
        t.push(Node {
            id: 0,
            role: Role::Window,
            name: title.to_string(),
            rect,
            enabled: true,
            ..Node::default()
        });
        t
    }

    /// Adds a node under its parent, which must be there already. A second
    /// node with an id already used is dropped: an id names one node.
    pub fn push(&mut self, node: Node) -> bool {
        if self.at.contains_key(&node.id) {
            return false;
        }
        if let Some(p) = node.parent {
            let Some(&i) = self.at.get(&p) else {
                return false;
            };
            self.nodes[i].children.push(node.id);
        }
        self.at.insert(node.id, self.nodes.len());
        self.nodes.push(node);
        true
    }

    pub fn get(&self, id: i32) -> Option<&Node> {
        self.at.get(&id).map(|&i| &self.nodes[i])
    }

    pub fn get_mut(&mut self, id: i32) -> Option<&mut Node> {
        self.at.get(&id).map(|&i| &mut self.nodes[i])
    }

    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn parent(&self, id: i32) -> Option<i32> {
        self.get(id)?.parent
    }

    pub fn first_child(&self, id: i32) -> Option<i32> {
        self.get(id)?.children.first().copied()
    }

    pub fn last_child(&self, id: i32) -> Option<i32> {
        self.get(id)?.children.last().copied()
    }

    fn sibling(&self, id: i32, step: isize) -> Option<i32> {
        let p = self.get(self.parent(id)?)?;
        let i = p.children.iter().position(|&c| c == id)? as isize + step;
        if i < 0 {
            return None;
        }
        p.children.get(i as usize).copied()
    }

    pub fn next_sibling(&self, id: i32) -> Option<i32> {
        self.sibling(id, 1)
    }

    pub fn previous_sibling(&self, id: i32) -> Option<i32> {
        self.sibling(id, -1)
    }

    /// The deepest node under a point of the client area, the later one
    /// where two overlap (it is drawn on top); the window when none is.
    pub fn hit(&self, x: f64, y: f64) -> i32 {
        fn under(t: &Tree, id: i32, x: f64, y: f64) -> Option<i32> {
            let n = t.get(id)?;
            for &c in n.children.iter().rev() {
                if let Some(hit) = under(t, c, x, y) {
                    return Some(hit);
                }
            }
            (id != 0 && !n.offscreen && n.rect.holds(x, y)).then_some(id)
        }
        under(self, 0, x, y).unwrap_or(0)
    }

    /// The list or group an item of a set sits in.
    pub fn container(&self, id: i32) -> Option<i32> {
        let mut at = self.parent(id)?;
        loop {
            let n = self.get(at)?;
            if matches!(
                n.role,
                Role::List | Role::TabList | Role::RadioGroup | Role::Tree | Role::Table
            ) {
                return Some(at);
            }
            at = n.parent?;
        }
    }

    /// Follows accessible-delegate-focus from the focused node to the
    /// child that stands for it.
    pub fn settle_focus(&mut self) {
        let Some(n) = self.get(self.focus) else {
            self.focus = 0;
            return;
        };
        if let Some(c) = n.delegate.and_then(|d| n.children.get(d)) {
            self.focus = *c;
        }
    }

    /// An outline for people: one line a node, children indented.
    pub fn outline(&self) -> String {
        fn line(t: &Tree, id: i32, depth: usize, out: &mut String) {
            let Some(n) = t.get(id) else {
                return;
            };
            out.push_str(&"  ".repeat(depth));
            out.push_str(&format!("{:?} {:?}", n.role, n.spoken_name()));
            if let Some(v) = &n.value {
                out.push_str(&format!(" value={v:?}"));
            }
            if let Some(v) = n.number {
                out.push_str(&format!(" number={v}"));
            }
            if let Some(c) = n.checked {
                out.push_str(if c { " checked" } else { " unchecked" });
            }
            if let Some(e) = n.expanded {
                out.push_str(if e { " open" } else { " closed" });
            }
            if n.selected == Some(true) {
                out.push_str(" selected");
            }
            if !n.enabled {
                out.push_str(" disabled");
            }
            if n.offscreen {
                out.push_str(" offscreen");
            }
            if t.focus == id && id != 0 {
                out.push_str(" FOCUS");
            }
            if !n.description.is_empty() {
                out.push_str(&format!(" about={:?}", n.description));
            }
            out.push_str(&format!(
                " [{:.0},{:.0} {:.0}x{:.0}]\n",
                n.rect.x, n.rect.y, n.rect.w, n.rect.h
            ));
            for &c in &n.children {
                line(t, c, depth + 1, out);
            }
        }
        let mut out = String::new();
        line(self, 0, 0, &mut out);
        out
    }

    /// What a screen reader user would trip on: a thing that can be
    /// pressed, switched or typed into and has no name. One line each.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        for n in &self.nodes {
            let acts = n.focusable() || n.can.press || n.checked.is_some();
            let unnamed = n.spoken_name().trim().is_empty();
            if n.id != 0 && unnamed && (acts || n.role == Role::Image) {
                out.push(format!(
                    "{:?} with no name at {:.0},{:.0} ({:.0}x{:.0})",
                    n.role, n.rect.x, n.rect.y, n.rect.w, n.rect.h
                ));
            }
        }
        out
    }
}

/// One thing a screen reader should hear about between two copies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Nodes came, went or moved under another parent.
    Structure,
    /// The keyboard is on this node now.
    Focus(i32),
    Name(i32),
    Value(i32),
    Toggle(i32),
    Expand(i32),
    /// The node became the chosen one of its set.
    Selected(i32),
    Enabled(i32),
    /// A live region's words changed.
    Live(i32),
}

/// What changed between two copies, in the order it should be raised: the
/// shape of the tree first, then each node's own changes, then focus, so a
/// reader that follows focus finds the node already up to date.
pub fn diff(old: &Tree, new: &Tree) -> Vec<Change> {
    let mut out = Vec::new();
    let same_shape = old.len() == new.len()
        && new.nodes().iter().all(|n| {
            old.get(n.id)
                .is_some_and(|o| o.parent == n.parent && o.children == n.children)
        });
    if !same_shape {
        out.push(Change::Structure);
    }
    for n in new.nodes() {
        let Some(o) = old.get(n.id) else {
            // A live region that arrives with words in it speaks them.
            if n.live != Live::Off && !n.name.is_empty() {
                out.push(Change::Live(n.id));
            }
            continue;
        };
        if o.spoken_name() != n.spoken_name() {
            out.push(Change::Name(n.id));
            if n.live != Live::Off {
                out.push(Change::Live(n.id));
            }
        }
        if o.value != n.value || o.number != n.number {
            out.push(Change::Value(n.id));
        }
        if o.checked != n.checked && n.checked.is_some() {
            out.push(Change::Toggle(n.id));
        }
        if o.expanded != n.expanded && n.expanded.is_some() {
            out.push(Change::Expand(n.id));
        }
        if n.selected == Some(true) && o.selected != Some(true) {
            out.push(Change::Selected(n.id));
        }
        if o.enabled != n.enabled {
            out.push(Change::Enabled(n.id));
        }
    }
    let was = if old.active { old.focus } else { -1 };
    if new.active && new.focus != was {
        out.push(Change::Focus(new.focus));
    }
    out
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn node(id: i32, parent: i32, role: Role, name: &str, rect: (f64, f64, f64, f64)) -> Node {
        Node {
            id,
            parent: Some(parent),
            role,
            name: name.into(),
            rect: Rect {
                x: rect.0,
                y: rect.1,
                w: rect.2,
                h: rect.3,
            },
            enabled: true,
            ..Node::default()
        }
    }

    /// A small Settings-like page: a rail of two tabs, a switch, a slider,
    /// a field, a button and a status line.
    pub fn sample() -> Tree {
        let mut t = Tree::new(
            "Settings",
            Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 300.0,
            },
        );
        t.push(node(1, 0, Role::TabList, "Pages", (0.0, 0.0, 100.0, 300.0)));
        let mut general = node(2, 1, Role::Tab, "General", (0.0, 0.0, 100.0, 32.0));
        general.selected = Some(true);
        general.can.press = true;
        t.push(general);
        let mut voice = node(3, 1, Role::Tab, "Voice", (0.0, 32.0, 100.0, 32.0));
        voice.selected = Some(false);
        voice.can.press = true;
        t.push(voice);
        let mut sw = node(
            4,
            0,
            Role::Switch,
            "Start with Windows",
            (120.0, 20.0, 40.0, 24.0),
        );
        sw.checked = Some(false);
        sw.can.press = true;
        t.push(sw);
        let mut slider = node(5, 0, Role::Slider, "Glass", (120.0, 60.0, 200.0, 24.0));
        slider.number = Some(3.0);
        slider.min = Some(0.0);
        slider.max = Some(4.0);
        slider.step = Some(1.0);
        slider.can.increment = true;
        slider.can.decrement = true;
        t.push(slider);
        let mut field = node(6, 0, Role::TextInput, "", (120.0, 100.0, 200.0, 32.0));
        field.placeholder = "Filter models".into();
        field.value = Some("gpt".into());
        field.can.set_value = true;
        t.push(field);
        let mut quit = node(
            7,
            0,
            Role::Button,
            "Quit Aevaleron",
            (120.0, 150.0, 120.0, 32.0),
        );
        quit.can.press = true;
        t.push(quit);
        let mut status = node(8, 0, Role::Text, "Saved", (120.0, 200.0, 200.0, 20.0));
        status.live = Live::Polite;
        t.push(status);
        t
    }

    #[test]
    fn walking_goes_parent_child_and_sibling() {
        let t = sample();
        assert_eq!(t.first_child(0), Some(1));
        assert_eq!(t.last_child(0), Some(8));
        assert_eq!(t.first_child(1), Some(2));
        assert_eq!(t.next_sibling(2), Some(3));
        assert_eq!(t.next_sibling(3), None);
        assert_eq!(t.previous_sibling(3), Some(2));
        assert_eq!(t.previous_sibling(1), None);
        assert_eq!(t.parent(3), Some(1));
        assert_eq!(t.parent(0), None);
        assert_eq!(t.container(3), Some(1));
        assert_eq!(t.container(7), None);
    }

    #[test]
    fn a_point_finds_the_deepest_node_and_the_top_one_of_two() {
        let mut t = sample();
        assert_eq!(t.hit(10.0, 40.0), 3);
        assert_eq!(t.hit(10.0, 200.0), 1);
        assert_eq!(t.hit(130.0, 30.0), 4);
        assert_eq!(t.hit(390.0, 290.0), 0);
        // A menu drawn later over the button wins the point they share.
        t.push(node(9, 0, Role::List, "Menu", (100.0, 140.0, 200.0, 100.0)));
        assert_eq!(t.hit(130.0, 160.0), 9);
        // What is scrolled out of view takes no point.
        t.get_mut(9).unwrap().offscreen = true;
        assert_eq!(t.hit(130.0, 160.0), 7);
    }

    #[test]
    fn an_id_names_one_node_and_a_child_needs_its_parent() {
        let mut t = sample();
        assert!(!t.push(node(7, 0, Role::Button, "Twice", (0.0, 0.0, 1.0, 1.0))));
        assert!(!t.push(node(20, 99, Role::Button, "Orphan", (0.0, 0.0, 1.0, 1.0))));
        assert_eq!(t.len(), 9);
    }

    #[test]
    fn a_field_with_no_label_is_called_by_its_hint() {
        let t = sample();
        assert_eq!(t.get(6).unwrap().spoken_name(), "Filter models");
        assert!(t.problems().is_empty(), "{:?}", t.problems());
    }

    #[test]
    fn a_control_with_no_name_is_a_problem() {
        let mut t = sample();
        t.get_mut(7).unwrap().name.clear();
        let p = t.problems();
        assert_eq!(p.len(), 1);
        assert!(p[0].starts_with("Button with no name"), "{p:?}");
    }

    #[test]
    fn nothing_changed_says_nothing() {
        assert!(diff(&sample(), &sample()).is_empty());
    }

    #[test]
    fn each_kind_of_change_is_told_once() {
        let old = sample();
        let mut new = sample();
        new.get_mut(4).unwrap().checked = Some(true);
        new.get_mut(5).unwrap().number = Some(4.0);
        new.get_mut(6).unwrap().value = Some("gpt-5".into());
        new.get_mut(8).unwrap().name = "Could not save".into();
        new.get_mut(7).unwrap().enabled = false;
        new.get_mut(2).unwrap().selected = Some(false);
        new.get_mut(3).unwrap().selected = Some(true);
        assert_eq!(
            diff(&old, &new),
            vec![
                Change::Selected(3),
                Change::Toggle(4),
                Change::Value(5),
                Change::Value(6),
                Change::Enabled(7),
                Change::Name(8),
                Change::Live(8),
            ]
        );
    }

    #[test]
    fn focus_is_told_last_and_only_while_the_window_has_the_keyboard() {
        let old = sample();
        let mut new = sample();
        new.focus = 6;
        assert!(diff(&old, &new).is_empty(), "an inactive window is silent");
        new.active = true;
        new.get_mut(6).unwrap().value = Some("g".into());
        assert_eq!(diff(&old, &new), vec![Change::Value(6), Change::Focus(6)]);
        // The same focus in the next copy is not news.
        assert!(diff(&new, &new.clone()).is_empty());
        // Coming back to the window says where the keyboard is again.
        let mut away = new.clone();
        away.active = false;
        assert_eq!(diff(&away, &new), vec![Change::Focus(6)]);
    }

    #[test]
    fn a_node_that_comes_or_goes_changes_the_shape() {
        let old = sample();
        let mut new = sample();
        let mut toast = node(9, 0, Role::Text, "Copied", (0.0, 280.0, 100.0, 20.0));
        toast.live = Live::Assertive;
        new.push(toast);
        assert_eq!(diff(&old, &new), vec![Change::Structure, Change::Live(9)]);
        assert_eq!(diff(&new, &old), vec![Change::Structure]);
    }

    #[test]
    fn focus_follows_the_delegate() {
        let mut t = sample();
        t.get_mut(1).unwrap().delegate = Some(1);
        t.focus = 1;
        t.settle_focus();
        assert_eq!(t.focus, 3);
        t.focus = 77;
        t.settle_focus();
        assert_eq!(t.focus, 0);
    }

    #[test]
    fn the_outline_reads_top_down() {
        let mut t = sample();
        t.focus = 7;
        let o = t.outline();
        let lines: Vec<&str> = o.lines().collect();
        assert!(lines[0].starts_with("Window \"Settings\""));
        assert!(lines[1].starts_with("  TabList \"Pages\""));
        assert!(lines[2].starts_with("    Tab \"General\" selected"));
        assert!(o.contains("Switch \"Start with Windows\" unchecked"));
        assert!(o.contains("Button \"Quit Aevaleron\" FOCUS"));
    }
}
