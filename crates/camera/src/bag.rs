//! Windows wants the thing that makes the source to hold attributes as well. They all go to an ordinary store of its own.
use crate::source::Maker_Impl;
use windows::core::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

impl IMFAttributes_Impl for Maker_Impl {
    fn GetItem(&self, key: *const GUID, v: *mut PROPVARIANT) -> Result<()> {
        unsafe { self.bag.GetItem(key, (!v.is_null()).then_some(v)) }
    }
    fn GetItemType(&self, key: *const GUID) -> Result<MF_ATTRIBUTE_TYPE> {
        unsafe { self.bag.GetItemType(key) }
    }
    fn CompareItem(&self, key: *const GUID, v: *const PROPVARIANT) -> Result<BOOL> {
        unsafe { self.bag.CompareItem(key, v) }
    }
    fn Compare(&self, other: Ref<IMFAttributes>, how: MF_ATTRIBUTES_MATCH_TYPE) -> Result<BOOL> {
        unsafe { self.bag.Compare(other.as_ref(), how) }
    }
    fn GetUINT32(&self, key: *const GUID) -> Result<u32> {
        unsafe { self.bag.GetUINT32(key) }
    }
    fn GetUINT64(&self, key: *const GUID) -> Result<u64> {
        unsafe { self.bag.GetUINT64(key) }
    }
    fn GetDouble(&self, key: *const GUID) -> Result<f64> {
        unsafe { self.bag.GetDouble(key) }
    }
    fn GetGUID(&self, key: *const GUID) -> Result<GUID> {
        unsafe { self.bag.GetGUID(key) }
    }
    fn GetStringLength(&self, key: *const GUID) -> Result<u32> {
        unsafe { self.bag.GetStringLength(key) }
    }
    fn GetString(&self, key: *const GUID, to: PWSTR, size: u32, n: *mut u32) -> Result<()> {
        unsafe { (Interface::vtable(&self.bag).GetString)(self.bag.as_raw(), key, to, size, n).ok() }
    }
    fn GetAllocatedString(&self, key: *const GUID, to: *mut PWSTR, n: *mut u32) -> Result<()> {
        unsafe { self.bag.GetAllocatedString(key, to, n) }
    }
    fn GetBlobSize(&self, key: *const GUID) -> Result<u32> {
        unsafe { self.bag.GetBlobSize(key) }
    }
    fn GetBlob(&self, key: *const GUID, to: *mut u8, size: u32, n: *mut u32) -> Result<()> {
        unsafe { (Interface::vtable(&self.bag).GetBlob)(self.bag.as_raw(), key, to, size, n).ok() }
    }
    fn GetAllocatedBlob(&self, key: *const GUID, to: *mut *mut u8, n: *mut u32) -> Result<()> {
        unsafe { self.bag.GetAllocatedBlob(key, to, n) }
    }
    fn GetUnknown(&self, key: *const GUID, iid: *const GUID, out: *mut *mut core::ffi::c_void) -> Result<()> {
        unsafe { (Interface::vtable(&self.bag).GetUnknown)(self.bag.as_raw(), key, iid, out).ok() }
    }
    fn SetItem(&self, key: *const GUID, v: *const PROPVARIANT) -> Result<()> {
        unsafe { self.bag.SetItem(key, v) }
    }
    fn DeleteItem(&self, key: *const GUID) -> Result<()> {
        unsafe { self.bag.DeleteItem(key) }
    }
    fn DeleteAllItems(&self) -> Result<()> {
        unsafe { self.bag.DeleteAllItems() }
    }
    fn SetUINT32(&self, key: *const GUID, v: u32) -> Result<()> {
        unsafe { self.bag.SetUINT32(key, v) }
    }
    fn SetUINT64(&self, key: *const GUID, v: u64) -> Result<()> {
        unsafe { self.bag.SetUINT64(key, v) }
    }
    fn SetDouble(&self, key: *const GUID, v: f64) -> Result<()> {
        unsafe { self.bag.SetDouble(key, v) }
    }
    fn SetGUID(&self, key: *const GUID, v: *const GUID) -> Result<()> {
        unsafe { self.bag.SetGUID(key, v) }
    }
    fn SetString(&self, key: *const GUID, v: &PCWSTR) -> Result<()> {
        unsafe { self.bag.SetString(key, *v) }
    }
    fn SetBlob(&self, key: *const GUID, from: *const u8, n: u32) -> Result<()> {
        unsafe { (Interface::vtable(&self.bag).SetBlob)(self.bag.as_raw(), key, from, n).ok() }
    }
    fn SetUnknown(&self, key: *const GUID, v: Ref<IUnknown>) -> Result<()> {
        unsafe { self.bag.SetUnknown(key, v.as_ref()) }
    }
    fn LockStore(&self) -> Result<()> {
        unsafe { self.bag.LockStore() }
    }
    fn UnlockStore(&self) -> Result<()> {
        unsafe { self.bag.UnlockStore() }
    }
    fn GetCount(&self) -> Result<u32> {
        unsafe { self.bag.GetCount() }
    }
    fn GetItemByIndex(&self, i: u32, key: *mut GUID, v: *mut PROPVARIANT) -> Result<()> {
        unsafe { self.bag.GetItemByIndex(i, key, (!v.is_null()).then_some(v)) }
    }
    fn CopyAllItems(&self, to: Ref<IMFAttributes>) -> Result<()> {
        unsafe { self.bag.CopyAllItems(to.as_ref()) }
    }
}
