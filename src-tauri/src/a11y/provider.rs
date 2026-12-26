//! The UI Automation side: COM objects a screen reader talks to, each one a
//! node of a window's copy (tree.rs).
//!
//! UI Automation calls these from a thread of its own, never the UI
//! thread, so a provider holds no Slint item: it reads the latest copy and
//! hands anything that must touch the page to the window's Sink, which
//! does it on the UI thread.

use std::sync::{Arc, RwLock};

use windows::core::{Error, IUnknown, Interface, Result as WinResult, BOOL, BSTR, HRESULT, PCWSTR};
use windows::Win32::Foundation::E_INVALIDARG;
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Accessibility as uia;
use windows::Win32::UI::Accessibility::{
    IExpandCollapseProvider, IExpandCollapseProvider_Impl, IInvokeProvider, IInvokeProvider_Impl,
    IRangeValueProvider, IRangeValueProvider_Impl, IRawElementProviderFragment,
    IRawElementProviderFragmentRoot, IRawElementProviderFragmentRoot_Impl,
    IRawElementProviderFragment_Impl, IRawElementProviderSimple, IRawElementProviderSimple_Impl,
    ISelectionItemProvider, ISelectionItemProvider_Impl, IToggleProvider, IToggleProvider_Impl,
    IValueProvider, IValueProvider_Impl,
};

use super::tree::{Landmark, Live, Node, Role, Tree};
use super::walk::Action;

/// What a provider needs from its window. The real one is in hook.rs; the
/// tests use one that only remembers what it was asked.
pub trait Sink: Send + Sync {
    /// Asked before every read: bring the copy up to date if it is old.
    fn refresh(&self);
    /// Do this to node id, on the UI thread, soon.
    fn act(&self, id: i32, action: Action);
    /// Where the client area's corner is on the screen, physical pixels.
    fn origin(&self) -> (f64, f64);
    /// The provider Windows makes for the window itself (title bar, frame).
    fn host(&self) -> Option<IRawElementProviderSimple>;
}

/// One window's copy and the way to its page, shared by its providers.
pub struct Shared {
    tree: RwLock<Arc<Tree>>,
    pub sink: Box<dyn Sink>,
}

impl Shared {
    pub fn new(tree: Tree, sink: Box<dyn Sink>) -> Arc<Shared> {
        Arc::new(Shared {
            tree: RwLock::new(Arc::new(tree)),
            sink,
        })
    }

    /// The copy as it is, without asking for a new one.
    pub fn peek(&self) -> Arc<Tree> {
        match self.tree.read() {
            Ok(t) => t.clone(),
            Err(e) => e.into_inner().clone(),
        }
    }

    /// The copy, brought up to date first.
    pub fn tree(&self) -> Arc<Tree> {
        self.sink.refresh();
        self.peek()
    }

    /// Puts a new copy in place and returns the one it replaces.
    pub fn swap(&self, new: Tree) -> Arc<Tree> {
        let new = Arc::new(new);
        match self.tree.write() {
            Ok(mut t) => std::mem::replace(&mut *t, new),
            Err(e) => std::mem::replace(&mut *e.into_inner(), new),
        }
    }
}

/// UIA_E_ELEMENTNOTAVAILABLE: the node a reader held is gone.
fn gone() -> Error {
    Error::from_hresult(HRESULT(uia::UIA_E_ELEMENTNOTAVAILABLE as i32))
}

/// "There is none": success with nothing, which is how UI Automation is
/// told a node has no parent, no pattern or no such property.
fn none() -> Error {
    Error::empty()
}

fn control_type(n: &Node) -> uia::UIA_CONTROLTYPE_ID {
    match n.role {
        Role::Window => uia::UIA_WindowControlTypeId,
        // A switch is a button that holds its state (the Toggle pattern
        // says which), as Windows' own switches are.
        Role::Button | Role::Switch => uia::UIA_ButtonControlTypeId,
        Role::Checkbox => uia::UIA_CheckBoxControlTypeId,
        Role::Combobox => uia::UIA_ComboBoxControlTypeId,
        Role::Group | Role::RadioGroup | Role::Landmark(_) => uia::UIA_GroupControlTypeId,
        Role::Image => uia::UIA_ImageControlTypeId,
        Role::List => uia::UIA_ListControlTypeId,
        Role::ListItem => uia::UIA_ListItemControlTypeId,
        Role::Slider => uia::UIA_SliderControlTypeId,
        Role::Spinbox => uia::UIA_SpinnerControlTypeId,
        Role::Tab => uia::UIA_TabItemControlTypeId,
        Role::TabList => uia::UIA_TabControlTypeId,
        Role::TabPanel => uia::UIA_PaneControlTypeId,
        Role::Text => uia::UIA_TextControlTypeId,
        Role::Table => uia::UIA_TableControlTypeId,
        Role::Tree => uia::UIA_TreeControlTypeId,
        Role::Progress => uia::UIA_ProgressBarControlTypeId,
        Role::TextInput => uia::UIA_EditControlTypeId,
        Role::RadioButton => uia::UIA_RadioButtonControlTypeId,
        Role::TitleBar => uia::UIA_TitleBarControlTypeId,
        Role::Unknown => uia::UIA_CustomControlTypeId,
    }
}

fn landmark(l: Landmark) -> (uia::UIA_LANDMARKTYPE_ID, &'static str) {
    match l {
        Landmark::Main => (uia::UIA_MainLandmarkTypeId, "main"),
        Landmark::Navigation => (uia::UIA_NavigationLandmarkTypeId, "navigation"),
        Landmark::Search => (uia::UIA_SearchLandmarkTypeId, "search"),
        Landmark::Form => (uia::UIA_FormLandmarkTypeId, "form"),
        Landmark::Banner => (uia::UIA_CustomLandmarkTypeId, "banner"),
        Landmark::Complementary => (uia::UIA_CustomLandmarkTypeId, "complementary"),
        Landmark::ContentInfo => (uia::UIA_CustomLandmarkTypeId, "content information"),
        Landmark::Region => (uia::UIA_CustomLandmarkTypeId, "region"),
    }
}

/// A runtime id: what tells two nodes of one window apart, and the same
/// node from one call to the next.
fn runtime_id(id: i32) -> WinResult<*mut SAFEARRAY> {
    let parts = [uia::UiaAppendRuntimeId as i32, id];
    // SAFETY: a new two-element vector of 32-bit integers; each element is
    // copied in from a live local.
    unsafe {
        let sa = SafeArrayCreateVector(VT_I4, 0, parts.len() as u32);
        if sa.is_null() {
            return Err(Error::from_hresult(
                windows::Win32::Foundation::E_OUTOFMEMORY,
            ));
        }
        for (i, p) in parts.iter().enumerate() {
            let at = i as i32;
            SafeArrayPutElement(sa, &at, std::ptr::from_ref(p).cast())?;
        }
        Ok(sa)
    }
}

/// One node as UI Automation sees it. Id 0 is the window, the root of the
/// fragment; the same type serves every node, and says through
/// GetPatternProvider which of its control patterns a node really has.
pub struct Provider {
    shared: Arc<Shared>,
    id: i32,
}

super::com::com_object!(
    Provider, Provider_Impl, identity IRawElementProviderSimple;
    simple VTABLE_SIMPLE IRawElementProviderSimple, uia::IRawElementProviderSimple_Vtbl, { -1 };
    fragment VTABLE_FRAGMENT IRawElementProviderFragment, uia::IRawElementProviderFragment_Vtbl, { -2 };
    root VTABLE_ROOT IRawElementProviderFragmentRoot, uia::IRawElementProviderFragmentRoot_Vtbl, { -3 };
    invoke VTABLE_INVOKE IInvokeProvider, uia::IInvokeProvider_Vtbl, { -4 };
    toggle VTABLE_TOGGLE IToggleProvider, uia::IToggleProvider_Vtbl, { -5 };
    value VTABLE_VALUE IValueProvider, uia::IValueProvider_Vtbl, { -6 };
    range VTABLE_RANGE IRangeValueProvider, uia::IRangeValueProvider_Vtbl, { -7 };
    expand VTABLE_EXPAND IExpandCollapseProvider, uia::IExpandCollapseProvider_Vtbl, { -8 };
    select VTABLE_SELECT ISelectionItemProvider, uia::ISelectionItemProvider_Vtbl, { -9 };
);

impl Provider {
    pub fn simple(shared: &Arc<Shared>, id: i32) -> IRawElementProviderSimple {
        Provider {
            shared: shared.clone(),
            id,
        }
        .into()
    }

    fn fragment(shared: &Arc<Shared>, id: i32) -> IRawElementProviderFragment {
        Provider {
            shared: shared.clone(),
            id,
        }
        .into()
    }

    /// The node in the latest copy, and that copy.
    fn node(&self) -> WinResult<(Arc<Tree>, Node)> {
        let t = self.shared.tree();
        let n = t.get(self.id).cloned().ok_or_else(gone)?;
        Ok((t, n))
    }

    fn usable(&self) -> WinResult<Node> {
        let (_, n) = self.node()?;
        if n.enabled {
            Ok(n)
        } else {
            Err(Error::from_hresult(HRESULT(
                uia::UIA_E_ELEMENTNOTENABLED as i32,
            )))
        }
    }

    fn act(&self, action: Action) {
        self.shared.sink.act(self.id, action);
    }

    fn pattern<I: Interface>(&self) -> WinResult<IUnknown>
    where
        Provider: Into<I>,
    {
        let p: I = Provider {
            shared: self.shared.clone(),
            id: self.id,
        }
        .into();
        p.cast()
    }
}

impl IRawElementProviderSimple_Impl for Provider_Impl {
    fn ProviderOptions(&self) -> WinResult<uia::ProviderOptions> {
        Ok(uia::ProviderOptions_ServerSideProvider)
    }

    fn GetPatternProvider(&self, pattern: uia::UIA_PATTERN_ID) -> WinResult<IUnknown> {
        let (_, n) = self.node()?;
        match pattern {
            p if p == uia::UIA_InvokePatternId && n.can_press() => {
                self.pattern::<IInvokeProvider>()
            }
            p if p == uia::UIA_TogglePatternId && n.checked.is_some() => {
                self.pattern::<IToggleProvider>()
            }
            p if p == uia::UIA_ValuePatternId && n.has_value() => self.pattern::<IValueProvider>(),
            p if p == uia::UIA_RangeValuePatternId && n.has_range() => {
                self.pattern::<IRangeValueProvider>()
            }
            p if p == uia::UIA_ExpandCollapsePatternId && n.expanded.is_some() => {
                self.pattern::<IExpandCollapseProvider>()
            }
            p if p == uia::UIA_SelectionItemPatternId && n.can_select() => {
                self.pattern::<ISelectionItemProvider>()
            }
            _ => Err(none()),
        }
    }

    fn GetPropertyValue(&self, property: uia::UIA_PROPERTY_ID) -> WinResult<VARIANT> {
        let (t, n) = self.node()?;
        let text = |s: &str| VARIANT::from(BSTR::from(s));
        Ok(match property {
            p if p == uia::UIA_ControlTypePropertyId => VARIANT::from(control_type(&n).0),
            p if p == uia::UIA_NamePropertyId => text(n.spoken_name()),
            p if p == uia::UIA_LocalizedControlTypePropertyId && n.role == Role::Switch => {
                text("switch")
            }
            p if p == uia::UIA_HelpTextPropertyId => {
                if !n.description.is_empty() {
                    text(&n.description)
                } else if !n.name.is_empty() && !n.placeholder.is_empty() {
                    // The hint is the name when there is no label; with a
                    // label it is extra help.
                    text(&n.placeholder)
                } else {
                    VARIANT::default()
                }
            }
            p if p == uia::UIA_FullDescriptionPropertyId && !n.description.is_empty() => {
                text(&n.description)
            }
            p if p == uia::UIA_AutomationIdPropertyId => {
                if n.author_id.is_empty() {
                    text(&format!("n{}", n.id))
                } else {
                    text(&n.author_id)
                }
            }
            p if p == uia::UIA_IsEnabledPropertyId => VARIANT::from(n.enabled),
            p if p == uia::UIA_IsKeyboardFocusablePropertyId => VARIANT::from(n.focusable()),
            p if p == uia::UIA_HasKeyboardFocusPropertyId => {
                VARIANT::from(t.active && t.focus == n.id && n.id != 0)
            }
            p if p == uia::UIA_IsControlElementPropertyId
                || p == uia::UIA_IsContentElementPropertyId =>
            {
                VARIANT::from(true)
            }
            p if p == uia::UIA_IsOffscreenPropertyId => VARIANT::from(n.offscreen),
            p if p == uia::UIA_IsPasswordPropertyId => VARIANT::from(n.password),
            p if p == uia::UIA_LiveSettingPropertyId && n.live != Live::Off => {
                VARIANT::from(match n.live {
                    Live::Assertive => uia::Assertive.0,
                    _ => uia::Polite.0,
                })
            }
            p if p == uia::UIA_OrientationPropertyId && n.vertical.is_some() => {
                VARIANT::from(if n.vertical == Some(true) {
                    uia::OrientationType_Vertical.0
                } else {
                    uia::OrientationType_Horizontal.0
                })
            }
            p if p == uia::UIA_LandmarkTypePropertyId => match n.role {
                Role::Landmark(l) => VARIANT::from(landmark(l).0 .0),
                _ => VARIANT::default(),
            },
            p if p == uia::UIA_LocalizedLandmarkTypePropertyId => match n.role {
                Role::Landmark(l) => text(landmark(l).1),
                _ => VARIANT::default(),
            },
            p if p == uia::UIA_PositionInSetPropertyId && n.position.0 > 0 => {
                VARIANT::from(n.position.0)
            }
            p if p == uia::UIA_SizeOfSetPropertyId && n.position.1 > 0 => {
                VARIANT::from(n.position.1)
            }
            p if p == uia::UIA_FrameworkIdPropertyId => text("Slint"),
            p if p == uia::UIA_ProviderDescriptionPropertyId => text("Aevaleron"),
            _ => VARIANT::default(),
        })
    }

    fn HostRawElementProvider(&self) -> WinResult<IRawElementProviderSimple> {
        if self.id != 0 {
            return Err(none());
        }
        self.shared.sink.host().ok_or_else(none)
    }
}

impl IRawElementProviderFragment_Impl for Provider_Impl {
    fn Navigate(
        &self,
        direction: uia::NavigateDirection,
    ) -> WinResult<IRawElementProviderFragment> {
        let (t, _) = self.node()?;
        let to = match direction {
            // The window's own parent is Windows' business (the host).
            d if d == uia::NavigateDirection_Parent => t.parent(self.id),
            d if d == uia::NavigateDirection_FirstChild => t.first_child(self.id),
            d if d == uia::NavigateDirection_LastChild => t.last_child(self.id),
            d if d == uia::NavigateDirection_NextSibling => t.next_sibling(self.id),
            d if d == uia::NavigateDirection_PreviousSibling => t.previous_sibling(self.id),
            _ => return Err(Error::from_hresult(E_INVALIDARG)),
        };
        to.map(|id| Provider::fragment(&self.shared, id))
            .ok_or_else(none)
    }

    fn GetRuntimeId(&self) -> WinResult<*mut SAFEARRAY> {
        // The window's id comes from its handle, through the host.
        if self.id == 0 {
            return Ok(std::ptr::null_mut());
        }
        runtime_id(self.id)
    }

    fn BoundingRectangle(&self) -> WinResult<uia::UiaRect> {
        let (_, n) = self.node()?;
        let (ox, oy) = self.shared.sink.origin();
        Ok(uia::UiaRect {
            left: ox + n.rect.x,
            top: oy + n.rect.y,
            width: n.rect.w,
            height: n.rect.h,
        })
    }

    fn GetEmbeddedFragmentRoots(&self) -> WinResult<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> WinResult<()> {
        self.usable()?;
        self.act(Action::Focus);
        Ok(())
    }

    fn FragmentRoot(&self) -> WinResult<IRawElementProviderFragmentRoot> {
        Ok(Provider {
            shared: self.shared.clone(),
            id: 0,
        }
        .into())
    }
}

impl IRawElementProviderFragmentRoot_Impl for Provider_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> WinResult<IRawElementProviderFragment> {
        let t = self.shared.tree();
        let (ox, oy) = self.shared.sink.origin();
        Ok(Provider::fragment(&self.shared, t.hit(x - ox, y - oy)))
    }

    fn GetFocus(&self) -> WinResult<IRawElementProviderFragment> {
        let t = self.shared.tree();
        if t.active && t.focus != 0 && t.get(t.focus).is_some() {
            Ok(Provider::fragment(&self.shared, t.focus))
        } else {
            Err(none())
        }
    }
}

impl IInvokeProvider_Impl for Provider_Impl {
    fn Invoke(&self) -> WinResult<()> {
        self.usable()?;
        self.act(Action::Press);
        Ok(())
    }
}

impl IToggleProvider_Impl for Provider_Impl {
    fn Toggle(&self) -> WinResult<()> {
        self.usable()?;
        self.act(Action::Press);
        Ok(())
    }

    fn ToggleState(&self) -> WinResult<uia::ToggleState> {
        let (_, n) = self.node()?;
        Ok(match n.checked {
            Some(true) => uia::ToggleState_On,
            Some(false) => uia::ToggleState_Off,
            None => uia::ToggleState_Indeterminate,
        })
    }
}

impl IValueProvider_Impl for Provider_Impl {
    fn SetValue(&self, val: &PCWSTR) -> WinResult<()> {
        let n = self.usable()?;
        if n.read_only || !(n.can.set_value || n.role == Role::TextInput) {
            return Err(Error::from_hresult(HRESULT(
                uia::UIA_E_INVALIDOPERATION as i32,
            )));
        }
        if val.is_null() {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        // SAFETY: UI Automation passes a NUL-terminated string that lives
        // for the call.
        let text = unsafe { val.to_string() }.map_err(|_| Error::from_hresult(E_INVALIDARG))?;
        self.act(Action::SetValue(text));
        Ok(())
    }

    fn Value(&self) -> WinResult<BSTR> {
        let (_, n) = self.node()?;
        Ok(BSTR::from(n.value.as_deref().unwrap_or("")))
    }

    fn IsReadOnly(&self) -> WinResult<BOOL> {
        let (_, n) = self.node()?;
        let writes = n.enabled && !n.read_only && (n.can.set_value || n.role == Role::TextInput);
        Ok(BOOL::from(!writes))
    }
}

impl IRangeValueProvider_Impl for Provider_Impl {
    fn SetValue(&self, val: f64) -> WinResult<()> {
        let n = self.usable()?;
        if !(n.can.set_value || n.can.increment || n.can.decrement) {
            return Err(Error::from_hresult(HRESULT(
                uia::UIA_E_INVALIDOPERATION as i32,
            )));
        }
        let (lo, hi) = (n.min.unwrap_or(f64::MIN), n.max.unwrap_or(f64::MAX));
        if !val.is_finite() || val < lo || val > hi {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        self.act(Action::SetNumber(val));
        Ok(())
    }

    fn Value(&self) -> WinResult<f64> {
        let (_, n) = self.node()?;
        Ok(n.number.unwrap_or(0.0))
    }

    fn IsReadOnly(&self) -> WinResult<BOOL> {
        let (_, n) = self.node()?;
        let writes = n.enabled && (n.can.set_value || n.can.increment || n.can.decrement);
        Ok(BOOL::from(!writes))
    }

    fn Maximum(&self) -> WinResult<f64> {
        let (_, n) = self.node()?;
        Ok(n.max.unwrap_or(0.0))
    }

    fn Minimum(&self) -> WinResult<f64> {
        let (_, n) = self.node()?;
        Ok(n.min.unwrap_or(0.0))
    }

    fn LargeChange(&self) -> WinResult<f64> {
        let (_, n) = self.node()?;
        Ok(n.step.unwrap_or(0.0))
    }

    fn SmallChange(&self) -> WinResult<f64> {
        let (_, n) = self.node()?;
        Ok(n.step.unwrap_or(0.0))
    }
}

impl IExpandCollapseProvider_Impl for Provider_Impl {
    fn Expand(&self) -> WinResult<()> {
        let n = self.usable()?;
        if n.expanded == Some(false) {
            self.act(if n.can.expand {
                Action::Expand
            } else {
                Action::Press
            });
        }
        Ok(())
    }

    fn Collapse(&self) -> WinResult<()> {
        let n = self.usable()?;
        // Slint has one action for both ways: it flips what is open.
        if n.expanded == Some(true) {
            self.act(if n.can.expand {
                Action::Expand
            } else {
                Action::Press
            });
        }
        Ok(())
    }

    fn ExpandCollapseState(&self) -> WinResult<uia::ExpandCollapseState> {
        let (_, n) = self.node()?;
        Ok(if n.expanded == Some(true) {
            uia::ExpandCollapseState_Expanded
        } else {
            uia::ExpandCollapseState_Collapsed
        })
    }
}

impl ISelectionItemProvider_Impl for Provider_Impl {
    fn Select(&self) -> WinResult<()> {
        let n = self.usable()?;
        if n.selected != Some(true) {
            self.act(Action::Press);
        }
        Ok(())
    }

    fn AddToSelection(&self) -> WinResult<()> {
        self.Select()
    }

    fn RemoveFromSelection(&self) -> WinResult<()> {
        // One of a set is always chosen: it cannot be un-chosen from here.
        Err(Error::from_hresult(HRESULT(
            uia::UIA_E_INVALIDOPERATION as i32,
        )))
    }

    fn IsSelected(&self) -> WinResult<BOOL> {
        let (_, n) = self.node()?;
        Ok(BOOL::from(n.selected == Some(true)))
    }

    fn SelectionContainer(&self) -> WinResult<IRawElementProviderSimple> {
        let (t, _) = self.node()?;
        t.container(self.id)
            .map(|id| Provider::simple(&self.shared, id))
            .ok_or_else(none)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use windows::Win32::System::Ole::{SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetUBound};
    use windows::Win32::System::Variant::{VT_BOOL, VT_BSTR, VT_EMPTY};

    use super::super::tree::tests::sample;
    use super::*;

    /// A window that is not there: it remembers what it was asked to do.
    struct Fake {
        did: Arc<Mutex<Vec<(i32, Action)>>>,
        asked: Arc<Mutex<u32>>,
    }

    impl Sink for Fake {
        fn refresh(&self) {
            *self.asked.lock().unwrap() += 1;
        }

        fn act(&self, id: i32, action: Action) {
            self.did.lock().unwrap().push((id, action));
        }

        fn origin(&self) -> (f64, f64) {
            (1000.0, 500.0)
        }

        fn host(&self) -> Option<IRawElementProviderSimple> {
            None
        }
    }

    type Did = Arc<Mutex<Vec<(i32, Action)>>>;

    fn shared() -> (Arc<Shared>, Did) {
        let did = Did::default();
        let s = Shared::new(
            sample(),
            Box::new(Fake {
                did: did.clone(),
                asked: Arc::default(),
            }),
        );
        (s, did)
    }

    fn frag(s: &Arc<Shared>, id: i32) -> IRawElementProviderFragment {
        Provider::fragment(s, id)
    }

    fn prop(s: &Arc<Shared>, id: i32, p: uia::UIA_PROPERTY_ID) -> VARIANT {
        // SAFETY: a call on a live COM object.
        unsafe { Provider::simple(s, id).GetPropertyValue(p) }.expect("the property")
    }

    fn string(v: &VARIANT) -> String {
        assert_eq!(v.vt(), VT_BSTR);
        // SAFETY: the variant holds a BSTR, checked above.
        unsafe { v.Anonymous.Anonymous.Anonymous.bstrVal.to_string() }
    }

    fn truth(v: &VARIANT) -> bool {
        assert_eq!(v.vt(), VT_BOOL);
        bool::try_from(v).expect("a boolean")
    }

    fn int(v: &VARIANT) -> i32 {
        i32::try_from(v).expect("an integer")
    }

    fn pattern<I: Interface>(s: &Arc<Shared>, id: i32, p: uia::UIA_PATTERN_ID) -> Option<I> {
        // SAFETY: a call on a live COM object.
        let got = unsafe { Provider::simple(s, id).GetPatternProvider(p) };
        got.ok().and_then(|u| u.cast::<I>().ok())
    }

    /// The node a fragment stands for, read back from its runtime id.
    fn id_of(f: &IRawElementProviderFragment) -> i32 {
        // SAFETY: the array comes from our own GetRuntimeId and is freed
        // here.
        unsafe {
            let sa = f.GetRuntimeId().expect("a runtime id");
            if sa.is_null() {
                return 0;
            }
            assert_eq!(SafeArrayGetUBound(sa, 1).expect("the bound"), 1);
            let (mut first, mut second) = (0i32, 0i32);
            SafeArrayGetElement(sa, &0, std::ptr::from_mut(&mut first).cast()).expect("part 0");
            SafeArrayGetElement(sa, &1, std::ptr::from_mut(&mut second).cast()).expect("part 1");
            SafeArrayDestroy(sa).expect("freed");
            assert_eq!(first, uia::UiaAppendRuntimeId as i32);
            second
        }
    }

    fn go(f: &IRawElementProviderFragment, d: uia::NavigateDirection) -> Option<i32> {
        // SAFETY: a call on a live COM object.
        unsafe { f.Navigate(d) }.ok().map(|n| id_of(&n))
    }

    #[test]
    fn a_reader_can_walk_the_whole_window() {
        let (s, _) = shared();
        let root = frag(&s, 0);
        assert_eq!(id_of(&root), 0);
        assert_eq!(go(&root, uia::NavigateDirection_Parent), None);
        assert_eq!(go(&root, uia::NavigateDirection_FirstChild), Some(1));
        assert_eq!(go(&root, uia::NavigateDirection_LastChild), Some(8));
        let rail = frag(&s, 1);
        assert_eq!(go(&rail, uia::NavigateDirection_FirstChild), Some(2));
        assert_eq!(go(&rail, uia::NavigateDirection_NextSibling), Some(4));
        assert_eq!(go(&rail, uia::NavigateDirection_PreviousSibling), None);
        assert_eq!(go(&frag(&s, 3), uia::NavigateDirection_Parent), Some(1));
        assert_eq!(go(&frag(&s, 3), uia::NavigateDirection_NextSibling), None);
        // Every node says the window is its root.
        // SAFETY: calls on live COM objects.
        unsafe {
            let r = frag(&s, 3).FragmentRoot().expect("the root");
            let r: IRawElementProviderFragment = r.cast().expect("a fragment");
            assert_eq!(id_of(&r), 0);
        }
        // All nine nodes are reached from the root, each once.
        let mut seen = Vec::new();
        fn all(s: &Arc<Shared>, id: i32, seen: &mut Vec<i32>) {
            seen.push(id);
            let mut at = go(&frag(s, id), uia::NavigateDirection_FirstChild);
            while let Some(c) = at {
                all(s, c, seen);
                at = go(&frag(s, c), uia::NavigateDirection_NextSibling);
            }
        }
        all(&s, 0, &mut seen);
        assert_eq!(seen, vec![0, 1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn each_node_says_what_it_is_and_what_it_is_called() {
        let (s, _) = shared();
        let kind = |id| int(&prop(&s, id, uia::UIA_ControlTypePropertyId));
        assert_eq!(kind(0), uia::UIA_WindowControlTypeId.0);
        assert_eq!(kind(1), uia::UIA_TabControlTypeId.0);
        assert_eq!(kind(2), uia::UIA_TabItemControlTypeId.0);
        assert_eq!(kind(4), uia::UIA_ButtonControlTypeId.0);
        assert_eq!(kind(5), uia::UIA_SliderControlTypeId.0);
        assert_eq!(kind(6), uia::UIA_EditControlTypeId.0);
        assert_eq!(kind(7), uia::UIA_ButtonControlTypeId.0);
        assert_eq!(kind(8), uia::UIA_TextControlTypeId.0);
        let name = |id| string(&prop(&s, id, uia::UIA_NamePropertyId));
        assert_eq!(name(0), "Settings");
        assert_eq!(name(4), "Start with Windows");
        assert_eq!(
            name(6),
            "Filter models",
            "a field with no label uses its hint"
        );
        assert_eq!(name(7), "Quit Aevaleron");
        assert_eq!(
            string(&prop(&s, 4, uia::UIA_LocalizedControlTypePropertyId)),
            "switch"
        );
        assert!(truth(&prop(&s, 7, uia::UIA_IsKeyboardFocusablePropertyId)));
        assert!(!truth(&prop(&s, 8, uia::UIA_IsKeyboardFocusablePropertyId)));
        assert!(truth(&prop(&s, 7, uia::UIA_IsEnabledPropertyId)));
        assert_eq!(
            int(&prop(&s, 8, uia::UIA_LiveSettingPropertyId)),
            uia::Polite.0
        );
        assert_eq!(prop(&s, 7, uia::UIA_LiveSettingPropertyId).vt(), VT_EMPTY);
        // A property we do not have is "none", not an error.
        assert_eq!(
            prop(&s, 7, uia::UIA_AcceleratorKeyPropertyId).vt(),
            VT_EMPTY
        );
    }

    #[test]
    fn where_a_node_is_on_the_screen_and_what_is_under_a_point() {
        let (s, _) = shared();
        // SAFETY: calls on live COM objects.
        unsafe {
            let r = frag(&s, 7).BoundingRectangle().expect("the box");
            assert_eq!(
                (r.left, r.top, r.width, r.height),
                (1120.0, 650.0, 120.0, 32.0)
            );
            let root: IRawElementProviderFragmentRoot = frag(&s, 0).cast().expect("the root");
            let hit = root.ElementProviderFromPoint(1130.0, 660.0).expect("a hit");
            assert_eq!(id_of(&hit), 7);
            let hit = root.ElementProviderFromPoint(1010.0, 540.0).expect("a hit");
            assert_eq!(id_of(&hit), 3);
            let hit = root.ElementProviderFromPoint(1390.0, 790.0).expect("a hit");
            assert_eq!(id_of(&hit), 0, "bare window");
        }
    }

    #[test]
    fn focus_is_reported_only_while_the_window_has_the_keyboard() {
        let (s, _) = shared();
        // SAFETY: calls on live COM objects.
        let focus = |s: &Arc<Shared>| unsafe {
            let root: IRawElementProviderFragmentRoot = frag(s, 0).cast().expect("the root");
            root.GetFocus().ok().map(|f| id_of(&f))
        };
        assert_eq!(focus(&s), None);
        let mut t = sample();
        t.focus = 6;
        s.swap(t.clone());
        assert_eq!(focus(&s), None, "the window is not active");
        assert!(!truth(&prop(&s, 6, uia::UIA_HasKeyboardFocusPropertyId)));
        t.active = true;
        s.swap(t);
        assert_eq!(focus(&s), Some(6));
        assert!(truth(&prop(&s, 6, uia::UIA_HasKeyboardFocusPropertyId)));
        assert!(!truth(&prop(&s, 7, uia::UIA_HasKeyboardFocusPropertyId)));
    }

    #[test]
    fn a_button_is_pressed_and_a_switch_is_switched() {
        let (s, did) = shared();
        let invoke: IInvokeProvider = pattern(&s, 7, uia::UIA_InvokePatternId).expect("invoke");
        // SAFETY: calls on live COM objects.
        unsafe { invoke.Invoke() }.expect("pressed");
        // A switch has Toggle and not Invoke: one way to do one thing.
        assert!(pattern::<IInvokeProvider>(&s, 4, uia::UIA_InvokePatternId).is_none());
        let toggle: IToggleProvider = pattern(&s, 4, uia::UIA_TogglePatternId).expect("toggle");
        // SAFETY: as above.
        unsafe {
            assert_eq!(toggle.ToggleState().expect("state"), uia::ToggleState_Off);
            toggle.Toggle().expect("switched");
        }
        assert_eq!(
            *did.lock().unwrap(),
            vec![(7, Action::Press), (4, Action::Press)]
        );
        // Text has nothing to press.
        assert!(pattern::<IInvokeProvider>(&s, 8, uia::UIA_InvokePatternId).is_none());
        assert!(pattern::<IToggleProvider>(&s, 7, uia::UIA_TogglePatternId).is_none());
    }

    #[test]
    fn a_slider_gives_its_range_and_takes_a_number_inside_it() {
        let (s, did) = shared();
        let range: IRangeValueProvider =
            pattern(&s, 5, uia::UIA_RangeValuePatternId).expect("range");
        // SAFETY: calls on live COM objects.
        unsafe {
            assert_eq!(range.Value().expect("value"), 3.0);
            assert_eq!(range.Minimum().expect("min"), 0.0);
            assert_eq!(range.Maximum().expect("max"), 4.0);
            assert_eq!(range.SmallChange().expect("step"), 1.0);
            assert!(!range.IsReadOnly().expect("writes").as_bool());
            range.SetValue(4.0).expect("set");
            assert!(range.SetValue(9.0).is_err(), "past the end");
            assert!(range.SetValue(f64::NAN).is_err());
        }
        assert_eq!(*did.lock().unwrap(), vec![(5, Action::SetNumber(4.0))]);
        assert!(pattern::<IValueProvider>(&s, 5, uia::UIA_ValuePatternId).is_none());
    }

    #[test]
    fn a_field_gives_its_text_and_takes_new_text() {
        let (s, did) = shared();
        let value: IValueProvider = pattern(&s, 6, uia::UIA_ValuePatternId).expect("value");
        // SAFETY: calls on live COM objects; the string outlives the call.
        unsafe {
            assert_eq!(value.Value().expect("text").to_string(), "gpt");
            assert!(!value.IsReadOnly().expect("writes").as_bool());
            value
                .SetValue(windows::core::w!("claude"))
                .expect("written");
        }
        assert_eq!(
            *did.lock().unwrap(),
            vec![(6, Action::SetValue("claude".into()))]
        );
        // A field that only shows cannot be written.
        let mut t = sample();
        t.get_mut(6).unwrap().read_only = true;
        s.swap(t);
        // SAFETY: as above.
        unsafe {
            assert!(value.IsReadOnly().expect("read only").as_bool());
            assert!(value.SetValue(windows::core::w!("x")).is_err());
        }
        assert_eq!(did.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_tab_is_chosen_within_its_rail() {
        let (s, did) = shared();
        let voice: ISelectionItemProvider =
            pattern(&s, 3, uia::UIA_SelectionItemPatternId).expect("selection item");
        let general: ISelectionItemProvider =
            pattern(&s, 2, uia::UIA_SelectionItemPatternId).expect("selection item");
        // SAFETY: calls on live COM objects.
        unsafe {
            assert!(!voice.IsSelected().expect("state").as_bool());
            assert!(general.IsSelected().expect("state").as_bool());
            let rail = voice.SelectionContainer().expect("the rail");
            let rail: IRawElementProviderFragment = rail.cast().expect("a fragment");
            assert_eq!(id_of(&rail), 1);
            voice.Select().expect("chosen");
            // Choosing what is chosen already does nothing.
            general.Select().expect("still chosen");
            assert!(general.RemoveFromSelection().is_err());
        }
        assert_eq!(*did.lock().unwrap(), vec![(3, Action::Press)]);
    }

    #[test]
    fn a_disabled_control_refuses_and_a_node_that_went_says_so() {
        let (s, did) = shared();
        let invoke: IInvokeProvider = pattern(&s, 7, uia::UIA_InvokePatternId).expect("invoke");
        let mut t = sample();
        t.get_mut(7).unwrap().enabled = false;
        s.swap(t);
        // SAFETY: calls on live COM objects.
        unsafe {
            let e = invoke.Invoke().expect_err("disabled");
            assert_eq!(e.code().0, uia::UIA_E_ELEMENTNOTENABLED as i32);
            assert!(frag(&s, 7).SetFocus().is_err());
        }
        assert!(did.lock().unwrap().is_empty());
        // The page changed and the button is gone: a reader still holding
        // it is told, instead of acting on whatever took its place.
        s.swap(Tree::new("Settings", Default::default()));
        // SAFETY: as above.
        unsafe {
            let e = invoke.Invoke().expect_err("gone");
            assert_eq!(e.code().0, uia::UIA_E_ELEMENTNOTAVAILABLE as i32);
            let e = Provider::simple(&s, 7)
                .GetPropertyValue(uia::UIA_NamePropertyId)
                .err()
                .expect("gone");
            assert_eq!(e.code().0, uia::UIA_E_ELEMENTNOTAVAILABLE as i32);
        }
    }

    #[test]
    fn set_focus_goes_to_the_page_and_every_read_asks_for_a_fresh_copy() {
        let did = Did::default();
        let asked = Arc::new(Mutex::new(0u32));
        let s = Shared::new(
            sample(),
            Box::new(Fake {
                did: did.clone(),
                asked: asked.clone(),
            }),
        );
        // SAFETY: calls on live COM objects.
        unsafe { frag(&s, 6).SetFocus() }.expect("focused");
        assert_eq!(*did.lock().unwrap(), vec![(6, Action::Focus)]);
        let before = *asked.lock().unwrap();
        let _ = prop(&s, 6, uia::UIA_NamePropertyId);
        assert_eq!(*asked.lock().unwrap(), before + 1);
    }

    #[test]
    fn the_window_is_served_by_the_server_side_and_has_no_host_without_a_window() {
        let (s, _) = shared();
        // SAFETY: calls on live COM objects.
        unsafe {
            let root = Provider::simple(&s, 0);
            assert_eq!(
                root.ProviderOptions().expect("options"),
                uia::ProviderOptions_ServerSideProvider
            );
            assert!(root.HostRawElementProvider().is_err());
            assert!(Provider::simple(&s, 7).HostRawElementProvider().is_err());
        }
    }
}
