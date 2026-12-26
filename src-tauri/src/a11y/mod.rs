//! Accessibility: what a screen reader, a contrast theme and the keyboard
//! need from the pages.
//!
//! # The accessibility tree
//!
//! Slint builds one only inside its winit backend. Our windows are our own
//! (shell::platform), so this module is that bridge for Windows:
//!
//! - walk.rs reads the page's Slint items (role, name, value, state, place,
//!   which actions they take) into a plain copy, tree.rs;
//! - provider.rs serves the copy to UI Automation as COM providers: the
//!   window is the fragment root, every accessible item a fragment under
//!   it, with the Invoke, Toggle, Value, RangeValue, ExpandCollapse and
//!   SelectionItem patterns where the item has them;
//! - hook.rs answers WM_GETOBJECT, keeps the copy fresh while a reader is
//!   following the window, and raises focus, value, state, structure and
//!   live-region events from what changed between two copies.
//!
//! Covered: every item that has an accessible role in the .slint files, in
//! every page window, with its name, description, value, range, checked,
//! expanded, selected and enabled state, its box on screen, the point hit
//! test, keyboard focus (and accessible-delegate-focus), set focus, press,
//! switch, choose, expand, set text and set number.
//!
//! Three things a page does not say for itself are settled in walk.rs:
//! a Text that is only an icon-font glyph (or empty) is left out, text a
//! person can select (a read-only field with no name) is text, and an
//! answer's prose (StyledText, which Slint gives no role) is text too.
//!
//! One condition, outside this module: the Slint compiler leaves every
//! accessible-* property out of a build made with
//! EmbedResourcesKind::EmbedForSoftwareRenderer (i-slint-compiler 1.19,
//! lib.rs, prepare_for_compile). Such a build has a window node, prose
//! and nothing else. So build.rs compiles the pages with EmbedFiles, and
//! two things hold it there: the build.rs guard below, and the page
//! pictures (selftest::shots), which walk every page the app ships and
//! fail a scene whose window has nothing under it.
//!
//! Not covered: links inside prose (read as words, not as links),
//! PopupWindow popups (the pages have none; their menus are
//! plain items), the Text pattern (a field gives its whole text through
//! Value, not its caret, selection or lines), and tables as grids. Words
//! the app speaks (a11y:say) go out through hook::say, from the same
//! provider as the tree; windows::announce falls back to the provider
//! Windows makes for any window when no reader has asked for ours yet.
//!
//! # Contrast themes
//!
//! contrast.rs: Windows' high contrast colours into the Theme tokens (the
//! glass takes the same colours through backdrop and ui::glass).
//!
//! This module sits in src/a11y and is declared from ui/mod.rs (with a
//! path), because everything in it is about the pages.

mod com;
pub mod contrast;
mod hook;
mod provider;
pub mod tree;
mod walk;

#[cfg(test)]
mod window_tests;

pub use hook::{attach, copy_now, say, touch};

#[cfg(test)]
mod build_tests {
    /// Without this the tree of every page is empty (see the module docs).
    #[test]
    fn the_pages_are_compiled_with_their_accessible_properties() {
        let build = include_str!("../../build.rs");
        let code: String = build
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect();
        assert!(
            !code.contains("EmbedForSoftwareRenderer"),
            "EmbedForSoftwareRenderer makes the Slint compiler drop every accessible-* property"
        );
        assert!(code.contains("EmbedFiles"));
    }
}
