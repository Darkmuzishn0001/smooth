//! The webcam itself, as Media Foundation wants one, and what makes it.
use crate::stream::Stream;
use std::sync::{Mutex, MutexGuard, PoisonError};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Media::KernelStreaming::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

/// What Windows creates first. It makes the source when somebody needs it.
#[implement(IMFActivate)]
pub struct Maker {
    pub bag: IMFAttributes,
    made: Mutex<Option<IMFMediaSourceEx>>,
}
impl Maker {
    pub fn new() -> Result<Maker> {
        let mut bag = None;
        unsafe { MFCreateAttributes(&mut bag, 4)? };
        Ok(Maker { bag: bag.ok_or(Error::from(E_UNEXPECTED))?, made: Mutex::new(None) })
    }
    fn made(&self) -> MutexGuard<'_, Option<IMFMediaSourceEx>> {
        self.made.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
impl IMFActivate_Impl for Maker_Impl {
    fn ActivateObject(&self, iid: *const GUID, out: *mut *mut core::ffi::c_void) -> Result<()> {
        let mut made = self.made();
        let s = match &*made {
            Some(s) => s.clone(),
            None => made.insert(source(&self.bag)?).clone(),
        };
        unsafe { s.query(iid, out).ok() }
    }
    fn ShutdownObject(&self) -> Result<()> {
        let made = self.made().take();
        match made.map(|s| unsafe { s.Shutdown() }) {
            // Whoever had it may have done it already.
            Some(Err(e)) if e.code() != MF_E_SHUTDOWN => Err(e),
            _ => Ok(()),
        }
    }
    fn DetachObject(&self) -> Result<()> {
        self.made().take();
        Ok(())
    }
}

#[derive(Default)]
struct Now {
    gone: bool,
    /// Whether the stream has been handed out before.
    known: bool,
}
#[implement(IMFMediaSourceEx, IMFGetService, IKsControl)]
struct Source {
    queue: IMFMediaEventQueue,
    about: IMFPresentationDescriptor,
    facts: IMFAttributes,
    stream: ComObject<Stream>,
    now: Mutex<Now>,
}
fn source(bag: &IMFAttributes) -> Result<IMFMediaSourceEx> {
    unsafe {
        let stream = ComObject::new(Stream::new()?);
        let about = MFCreatePresentationDescriptor(Some(&[Some(stream.about().clone())]))?;
        about.SelectStream(0)?;
        let mut facts = None;
        MFCreateAttributes(&mut facts, 8)?;
        let facts = facts.ok_or(Error::from(E_UNEXPECTED))?;
        bag.CopyAllItems(&facts)?;
        // What a plain webcam can do.
        let all = MFCreateSensorProfileCollection()?;
        let p = MFCreateSensorProfile(&KSCAMERAPROFILE_Legacy, 0, None)?;
        p.AddProfileFilter(0, w!("((RES==;FRT<=30,1;SUT==))"))?;
        all.AddProfile(&p)?;
        facts.SetUnknown(&MF_DEVICEMFT_SENSORPROFILE_COLLECTION, &all)?;
        let s: IMFMediaSourceEx = Source { queue: MFCreateEventQueue()?, about, facts, stream: stream.clone(), now: Default::default() }.into();
        stream.belongs(s.cast()?);
        Ok(s)
    }
}
impl Source_Impl {
    /// As long as it has not been shut down.
    fn now(&self) -> Result<MutexGuard<'_, Now>> {
        let now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        if now.gone {
            return Err(MF_E_SHUTDOWN.into());
        }
        Ok(now)
    }
}
impl IMFMediaEventGenerator_Impl for Source_Impl {
    fn GetEvent(&self, how: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS) -> Result<IMFMediaEvent> {
        unsafe { self.queue.GetEvent(how.0) }
    }
    fn BeginGetEvent(&self, to: Ref<IMFAsyncCallback>, state: Ref<IUnknown>) -> Result<()> {
        unsafe { self.queue.BeginGetEvent(to.as_ref(), state.as_ref()) }
    }
    fn EndGetEvent(&self, r: Ref<IMFAsyncResult>) -> Result<IMFMediaEvent> {
        unsafe { self.queue.EndGetEvent(r.as_ref()) }
    }
    fn QueueEvent(&self, met: u32, kind: *const GUID, status: HRESULT, v: *const PROPVARIANT) -> Result<()> {
        unsafe { self.queue.QueueEventParamVar(met, kind, status, v) }
    }
}
impl IMFMediaSource_Impl for Source_Impl {
    fn GetCharacteristics(&self) -> Result<u32> {
        self.now().map(drop)?;
        Ok(MFMEDIASOURCE_IS_LIVE.0 as u32)
    }
    fn CreatePresentationDescriptor(&self) -> Result<IMFPresentationDescriptor> {
        self.now().map(drop)?;
        unsafe { self.about.Clone() }
    }
    fn Start(&self, about: Ref<IMFPresentationDescriptor>, format: *const GUID, _: *const PROPVARIANT) -> Result<()> {
        let about = about.ok()?;
        // It is live: there is no other place to start from.
        if !format.is_null() && unsafe { *format } != GUID::zeroed() {
            return Err(MF_E_UNSUPPORTED_TIME_FORMAT.into());
        }
        let mut now = self.now()?;
        let (mut chosen, mut one) = (BOOL(0), None);
        unsafe { about.GetStreamDescriptorByIndex(0, &mut chosen, &mut one)? };
        let when = PROPVARIANT::from(unsafe { MFGetSystemTime() });
        if chosen.as_bool() {
            let kind = unsafe { one.ok_or(Error::from(E_UNEXPECTED))?.GetMediaTypeHandler()?.GetCurrentMediaType()? };
            let met = if std::mem::replace(&mut now.known, true) { MEUpdatedStream } else { MENewStream };
            let stream: IMFMediaStream2 = self.stream.to_interface();
            unsafe { self.queue.QueueEventParamUnk(met.0 as u32, &GUID::zeroed(), S_OK, &stream)? };
            self.stream.start(Some(&kind), &when)?;
        }
        unsafe { self.queue.QueueEventParamVar(MESourceStarted.0 as u32, &GUID::zeroed(), S_OK, &when) }
    }
    fn Stop(&self) -> Result<()> {
        let _now = self.now()?;
        self.stream.stop()?;
        unsafe { self.queue.QueueEventParamVar(MESourceStopped.0 as u32, &GUID::zeroed(), S_OK, &PROPVARIANT::default()) }
    }
    fn Pause(&self) -> Result<()> {
        Err(MF_E_INVALID_STATE_TRANSITION.into())
    }
    fn Shutdown(&self) -> Result<()> {
        self.now()?.gone = true;
        self.stream.end();
        unsafe { self.queue.Shutdown() }
    }
}
impl IMFMediaSourceEx_Impl for Source_Impl {
    fn GetSourceAttributes(&self) -> Result<IMFAttributes> {
        self.now().map(drop)?;
        Ok(self.facts.clone())
    }
    fn GetStreamAttributes(&self, id: u32) -> Result<IMFAttributes> {
        self.now().map(drop)?;
        if id != 0 {
            return Err(MF_E_INVALIDSTREAMNUMBER.into());
        }
        Ok(self.stream.facts.clone())
    }
    fn SetD3DManager(&self, _: Ref<IUnknown>) -> Result<()> {
        // The pictures are in ordinary memory.
        Ok(())
    }
}
impl IMFGetService_Impl for Source_Impl {
    fn GetService(&self, _: *const GUID, _: *const GUID, out: *mut *mut core::ffi::c_void) -> Result<()> {
        if !out.is_null() {
            unsafe { *out = std::ptr::null_mut() };
        }
        Err(MF_E_UNSUPPORTED_SERVICE.into())
    }
}
/// There is nothing to set.
impl IKsControl_Impl for Source_Impl {
    fn KsProperty(&self, _: *const KSIDENTIFIER, _: u32, _: *mut core::ffi::c_void, _: u32, _: *mut u32) -> Result<()> {
        Err(ERROR_SET_NOT_FOUND.to_hresult().into())
    }
    fn KsMethod(&self, _: *const KSIDENTIFIER, _: u32, _: *mut core::ffi::c_void, _: u32, _: *mut u32) -> Result<()> {
        Err(ERROR_SET_NOT_FOUND.to_hresult().into())
    }
    fn KsEvent(&self, _: *const KSIDENTIFIER, _: u32, _: *mut core::ffi::c_void, _: u32, _: *mut u32) -> Result<()> {
        Err(ERROR_SET_NOT_FOUND.to_hresult().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DllGetClassObject, CLASS, FAST, SIZES};
    use windows::Win32::System::Com::*;
    /// The way the camera service takes it, from the class to the pictures. Nobody answers the line, so they are dark.
    #[test]
    fn a_program_gets_pictures() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
            let mut f = std::ptr::null_mut();
            DllGetClassObject(&CLASS, &IClassFactory::IID, &mut f).ok().unwrap();
            let maker: IMFActivate = IClassFactory::from_raw(f).CreateInstance(None).unwrap();
            maker.SetUINT32(&MF_DEVICESTREAM_STREAM_ID, 7).unwrap();
            assert_eq!(maker.GetUINT32(&MF_DEVICESTREAM_STREAM_ID).unwrap(), 7);
            let s: IMFMediaSource = maker.ActivateObject().unwrap();
            let r = MFCreateSourceReaderFromMediaSource(&s, None).unwrap();
            const FIRST: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            for (i, (w, h)) in SIZES.into_iter().enumerate().rev() {
                let t = r.GetNativeMediaType(FIRST, i as u32).unwrap();
                r.SetCurrentMediaType(FIRST, None, &t).unwrap();
                let began = std::time::Instant::now();
                let mut n = 0;
                while n < 10 {
                    let (mut flags, mut at, mut got) = (0, 0, None);
                    r.ReadSample(FIRST, 0, None, Some(&mut flags), Some(&mut at), Some(&mut got)).unwrap();
                    assert_eq!(flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32, 0);
                    if let Some(s) = got {
                        assert_eq!(s.GetTotalLength().unwrap(), w * h * 3 / 2);
                        n += 1;
                    }
                }
                assert!(began.elapsed().as_secs_f32() > 7.0 / FAST as f32, "not all at once");
            }
            drop(r);
            maker.ShutdownObject().unwrap();
            assert!(s.GetCharacteristics().is_err());
        }
    }
}
