//! The webcam that Windows shows to other programs. The camera service of Windows loads this library, in a session and under an
//! account of its own, so it does as little as it can: it asks Smooth for the picture over a pipe, see `line.rs`, and passes it
//! on. Without Smooth, or before somebody has said yes, the picture is dark.
// The linker would rather have the two functions below without their names.
#![allow(linker_messages)]
mod bag;
mod line;
mod source;
mod stream;

pub use line::{FAST, NO, PIPE, SIZES};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;

/// Under this number Windows finds the library.
pub const CLASS: GUID = GUID::from_u128(0x5d0c2f7a_3b1e_4c86_9f43_7a1b6ce2d951);

#[implement(IClassFactory)]
struct Factory;
impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, iid: *const GUID, out: *mut *mut core::ffi::c_void) -> Result<()> {
        if out.is_null() || iid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *out = std::ptr::null_mut() };
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let made: IUnknown = source::Maker::new()?.into();
        unsafe { made.query(iid, out).ok() }
    }
    fn LockServer(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
}

/// # Safety
/// Windows calls it, with pointers that are valid.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(class: *const GUID, iid: *const GUID, out: *mut *mut core::ffi::c_void) -> HRESULT {
    if class.is_null() || iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    *out = std::ptr::null_mut();
    if *class != CLASS {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let f: IUnknown = Factory.into();
    f.query(iid, out)
}
/// Threads of ours may still be on their way out, so it stays until the service ends.
#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}
