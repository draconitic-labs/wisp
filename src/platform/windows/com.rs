//! COM objects written in Rust, and calls on objects other programs made:
//! an object is a pointer to its vtable followed by a reference count and
//! its data.

#![allow(clippy::upper_case_acronyms)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

pub type HRESULT = i32;

pub const S_OK: HRESULT = 0;
pub const E_NOTIMPL: HRESULT = 0x8000_4001_u32 as i32;
pub const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;
pub const E_POINTER: HRESULT = 0x8000_4003_u32 as i32;
pub const E_INVALIDARG: HRESULT = 0x8007_0057_u32 as i32;
pub const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GUID {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl GUID {
    /// The GUID written `{d1-d2-d3-d4[0..2]-d4[2..]}`.
    pub const fn new(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> GUID {
        GUID { data1: d1, data2: d2, data3: d3, data4: d4 }
    }
    /// One of the interfaces COM defines, `{xxxxxxxx-0000-0000-C000-000000000046}`.
    pub const fn ole(d1: u32) -> GUID {
        GUID::new(d1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46])
    }
}

pub const IID_IUNKNOWN: GUID = GUID::ole(0x0000_0000);

/// The first three entries of every vtable.
#[repr(C)]
pub struct IUnknownVtbl {
    pub query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
}

/// The vtable of the COM object at `p`, seen as `V`.
///
/// # Safety
/// `p` is a live COM object whose vtable starts like `V`.
pub unsafe fn vtbl<'a, V>(p: *mut c_void) -> &'a V {
    // SAFETY: a COM object starts with a pointer to its vtable (the caller
    // vouches for the vtable's type).
    unsafe { &**(p as *const *const V) }
}

/// Drop a reference to a COM object.
///
/// # Safety
/// `p` is a live COM object the caller holds a reference to, which it
/// gives up.
pub unsafe fn release(p: *mut c_void) {
    // SAFETY: every vtable starts with IUnknown's methods.
    unsafe { (vtbl::<IUnknownVtbl>(p).release)(p) };
}

/// The interfaces an object of type `T` answers to, besides `IUnknown`.
pub trait Interfaces {
    const IIDS: &'static [GUID];
}

/// A COM object implemented here: a vtable pointer, a reference count and
/// `data`. Pointers to it are what COM calls the object.
#[repr(C)]
pub struct Obj<T> {
    vtbl: *const c_void,
    refs: AtomicU32,
    pub data: T,
}

impl<T> Obj<T> {
    /// A new object with one reference, which the caller owns.
    pub fn create<V>(vtbl: &'static V, data: T) -> *mut c_void {
        Box::into_raw(Box::new(Obj { vtbl: (vtbl as *const V).cast(), refs: AtomicU32::new(1), data })).cast()
    }

    /// The object behind a pointer `create` returned.
    ///
    /// # Safety
    /// `this` came from `Obj::<T>::create` and is still referenced.
    pub unsafe fn get<'a>(this: *mut c_void) -> &'a Obj<T> {
        // SAFETY: as the caller vouches.
        unsafe { &*(this as *const Obj<T>) }
    }
}

/// `IUnknown::QueryInterface` for objects of type `T`.
///
/// # Safety
/// Called by COM with `this` an `Obj<T>`.
pub unsafe extern "system" fn query_interface<T: Interfaces>(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    // SAFETY: COM passes a valid IID and a place for the answer.
    unsafe {
        if *iid == IID_IUNKNOWN || T::IIDS.contains(&*iid) {
            add_ref_obj::<T>(this);
            *out = this;
            S_OK
        } else {
            *out = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

/// `IUnknown::AddRef` for objects of type `T`.
///
/// # Safety
/// Called by COM with `this` an `Obj<T>`.
pub unsafe extern "system" fn add_ref_obj<T>(this: *mut c_void) -> u32 {
    // SAFETY: `this` is a live Obj<T>.
    unsafe { Obj::<T>::get(this) }.refs.fetch_add(1, Ordering::AcqRel) + 1
}

/// `IUnknown::Release` for objects of type `T`: the last reference frees
/// the object.
///
/// # Safety
/// Called by COM with `this` an `Obj<T>` it holds a reference to.
pub unsafe extern "system" fn release_obj<T>(this: *mut c_void) -> u32 {
    // SAFETY: `this` is a live Obj<T>.
    let left = unsafe { Obj::<T>::get(this) }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: that was the last reference; `create` made the box.
        drop(unsafe { Box::from_raw(this as *mut Obj<T>) });
    }
    left
}
