//! What windows::core::implement would write for a COM object, written
//! out. The attribute's output names the windows-core crate by its own
//! name, which only a crate that lists windows-core in its Cargo.toml can
//! do; this crate reaches it as windows::core. So the same code is made
//! here, by a plain macro, from the same public pieces the attribute uses
//! (windows-implement 0.60, gen.rs): one heap object holding a vtable
//! pointer for IUnknown and one for each interface, the value, and the
//! reference count.
//!
//! If windows-core is ever a direct dependency, this file goes and the
//! one use of the macro becomes #[implement(...)].

/// com_object!(Type, Type_Impl, identity FirstInterface;
///     field CONST Interface Interface_Vtbl { offset }, ...)
/// with offsets -1, -2, ... in the order given: how many pointers lie
/// between the object's start and that interface's vtable pointer.
macro_rules! com_object {
    (
        $ty:ident, $outer:ident, identity $first:ty;
        $( $field:ident $vconst:ident $iface:ty, $vtbl:ty, { $off:expr } );+ $(;)?
    ) => {
        #[repr(C)]
        #[allow(non_camel_case_types)]
        pub struct $outer {
            identity: &'static windows::core::IInspectable_Vtbl,
            $( $field: &'static $vtbl, )+
            this: $ty,
            count: windows::core::imp::WeakRefCount,
        }

        impl ::core::ops::Deref for $outer {
            type Target = $ty;

            #[inline(always)]
            fn deref(&self) -> &Self::Target {
                &self.this
            }
        }

        impl $outer {
            const VTABLE_IDENTITY: windows::core::IInspectable_Vtbl =
                windows::core::IInspectable_Vtbl::new::<$outer, $first, 0>();
            $( const $vconst: $vtbl = <$vtbl>::new::<$outer, { $off }>(); )+
        }

        impl $ty {
            #[inline(always)]
            const fn into_outer(self) -> $outer {
                $outer {
                    identity: &$outer::VTABLE_IDENTITY,
                    $( $field: &$outer::$vconst, )+
                    count: windows::core::imp::WeakRefCount::new(),
                    this: self,
                }
            }
        }

        impl windows::core::IUnknownImpl for $outer {
            type Impl = $ty;

            #[inline(always)]
            fn get_impl(&self) -> &Self::Impl {
                &self.this
            }

            #[inline(always)]
            fn get_impl_mut(&mut self) -> &mut Self::Impl {
                &mut self.this
            }

            #[inline(always)]
            fn into_inner(self) -> Self::Impl {
                self.this
            }

            #[inline(always)]
            fn AddRef(&self) -> u32 {
                self.count.add_ref()
            }

            #[inline(always)]
            unsafe fn Release(self_: *mut Self) -> u32 {
                // SAFETY: the caller holds a counted reference; the box is
                // the one into_object made, freed at the last release.
                unsafe {
                    let remaining = (*self_).count.release();
                    if remaining == 0 {
                        drop(windows::core::imp::Box::from_raw(self_));
                    }
                    remaining
                }
            }

            #[inline(always)]
            fn is_reference_count_one(&self) -> bool {
                self.count.is_one()
            }

            unsafe fn GetTrustLevel(&self, value: *mut i32) -> windows::core::HRESULT {
                if value.is_null() {
                    return windows::core::imp::E_POINTER;
                }
                // SAFETY: checked for null; the caller gives a valid place.
                unsafe { *value = 0 };
                windows::core::HRESULT(0)
            }

            fn to_object(&self) -> windows::core::ComObject<Self::Impl> {
                self.count.add_ref();
                // SAFETY: self lives in the box of a ComObject, and the
                // reference just added is the one the new handle owns.
                unsafe {
                    windows::core::ComObject::from_raw(::core::ptr::NonNull::new_unchecked(
                        ::core::ptr::from_ref(self).cast_mut(),
                    ))
                }
            }

            unsafe fn QueryInterface(
                &self,
                iid: *const windows::core::GUID,
                interface: *mut *mut ::core::ffi::c_void,
            ) -> windows::core::HRESULT {
                use windows::core::Interface as _;
                // SAFETY: the COM contract: both pointers are checked, and
                // what is written is a pointer to one of this object's own
                // vtable slots, with a reference counted for it.
                unsafe {
                    if iid.is_null() || interface.is_null() {
                        return windows::core::imp::E_POINTER;
                    }
                    let iid = *iid;
                    let found: *const ::core::ffi::c_void = 'found: {
                        if iid == windows::core::IUnknown::IID
                            || iid == windows::core::IInspectable::IID
                            || iid == windows::core::imp::IAgileObject::IID
                        {
                            break 'found ::core::ptr::from_ref(&self.identity).cast();
                        }
                        $(
                            if <$vtbl>::matches(&iid) {
                                break 'found ::core::ptr::from_ref(&self.$field).cast();
                            }
                        )+
                        if iid == windows::core::imp::IMarshal::IID {
                            return windows::core::imp::marshaler(
                                windows::core::IUnknownImpl::to_interface(self),
                                interface,
                            );
                        }
                        let tear_off = self
                            .count
                            .query(&iid, ::core::ptr::from_ref(&self.identity).cast_mut().cast());
                        if !tear_off.is_null() {
                            *interface = tear_off;
                            return windows::core::HRESULT(0);
                        }
                        *interface = ::core::ptr::null_mut();
                        return windows::core::imp::E_NOINTERFACE;
                    };
                    *interface = found.cast_mut();
                    self.count.add_ref();
                    windows::core::HRESULT(0)
                }
            }
        }

        impl windows::core::ComObjectInner for $ty {
            type Outer = $outer;

            fn into_object(self) -> windows::core::ComObject<Self> {
                let boxed = windows::core::imp::Box::<$outer>::new(self.into_outer());
                // SAFETY: a fresh box is never null; the ComObject owns it
                // from here (count 1).
                unsafe {
                    let ptr = windows::core::imp::Box::into_raw(boxed);
                    windows::core::ComObject::from_raw(::core::ptr::NonNull::new_unchecked(ptr))
                }
            }
        }

        impl windows::core::ComObjectInterface<windows::core::IUnknown> for $outer {
            #[inline(always)]
            fn as_interface_ref(
                &self,
            ) -> windows::core::InterfaceRef<'_, windows::core::IUnknown> {
                // SAFETY: an interface reference is a pointer to a vtable
                // pointer, which is what the field's address is.
                unsafe { ::core::mem::transmute(&self.identity) }
            }
        }

        impl ::core::convert::From<$ty> for windows::core::IUnknown {
            #[inline(always)]
            fn from(this: $ty) -> Self {
                windows::core::ComObject::new(this).into_interface()
            }
        }

        $(
            impl windows::core::ComObjectInterface<$iface> for $outer {
                #[inline(always)]
                fn as_interface_ref(&self) -> windows::core::InterfaceRef<'_, $iface> {
                    // SAFETY: as for IUnknown above, with this interface's
                    // own vtable slot.
                    unsafe { ::core::mem::transmute(&self.$field) }
                }
            }

            impl ::core::convert::From<$ty> for $iface {
                #[inline(always)]
                fn from(this: $ty) -> Self {
                    windows::core::ComObject::new(this).into_interface()
                }
            }
        )+
    };
}

pub(super) use com_object;
