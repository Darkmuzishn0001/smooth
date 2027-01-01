//! The one stream of the webcam. A picture goes out for each one that is asked for, but not more than `FAST` in a second.
use crate::line::{Line, FAST};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Media::KernelStreaming::PINNAME_VIDEO_CAPTURE;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

/// Objects of Media Foundation may be used from every thread.
struct Free<T>(T);
unsafe impl<T> Send for Free<T> {}

#[derive(Default)]
struct Now {
    /// Changes with each start and stop, so that a thread knows when it is no longer wanted.
    turn: u32,
    runs: bool,
    gone: bool,
    source: Option<Free<IMFMediaSource>>,
    /// What came with each wish for a picture.
    wishes: VecDeque<Free<Option<IUnknown>>>,
}
struct Core {
    queue: Free<IMFMediaEventQueue>,
    now: Mutex<Now>,
    new: Condvar,
}
unsafe impl Sync for Core {}
impl Core {
    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// The next wish, as soon as there is one.
    fn wish(&self, turn: u32) -> Option<Free<Option<IUnknown>>> {
        let mut now = self.now();
        loop {
            if now.turn != turn {
                return None;
            }
            if let Some(w) = now.wishes.pop_front() {
                return Some(w);
            }
            now = self.new.wait(now).unwrap_or_else(PoisonError::into_inner);
        }
    }
    fn run(&self, turn: u32, w: u32, h: u32) {
        let pause = Duration::from_secs(1) / FAST;
        let (mut line, mut due) = (None, Instant::now());
        while let Some(wish) = self.wish(turn) {
            // Some programs start a camera only to see what it is, and want no picture.
            let line = line.get_or_insert_with(|| Line::new(w, h));
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
            due = (due + pause).max(Instant::now());
            let sent = picture(line, w, h, wish.0).and_then(|s| unsafe { self.queue.0.QueueEventParamUnk(MEMediaSample.0 as u32, &GUID::zeroed(), S_OK, &s) });
            if let Err(e) = sent {
                unsafe {
                    let _ = self.queue.0.QueueEventParamVar(MEError.0 as u32, &GUID::zeroed(), e.code(), &PROPVARIANT::default());
                }
                break;
            }
        }
    }
}
const S_OK: HRESULT = HRESULT(0);

fn picture(line: &Line, w: u32, h: u32, token: Option<IUnknown>) -> Result<IMFSample> {
    unsafe {
        let n = w * h * 3 / 2;
        let b = MFCreateMemoryBuffer(n)?;
        let mut to = std::ptr::null_mut();
        b.Lock(&mut to, None, None)?;
        line.copy(std::slice::from_raw_parts_mut(to, n as usize));
        b.Unlock()?;
        b.SetCurrentLength(n)?;
        let s = MFCreateSample()?;
        s.AddBuffer(&b)?;
        s.SetSampleTime(MFGetSystemTime())?;
        s.SetSampleDuration(10_000_000 / FAST as i64)?;
        if let Some(t) = token {
            s.SetUnknown(&MFSampleExtension_Token, &t)?;
        }
        Ok(s)
    }
}
/// How one of the sizes looks to Media Foundation.
fn kind((w, h): (u32, u32)) -> Result<IMFMediaType> {
    let pair = |a: u32, b: u32| (a as u64) << 32 | b as u64;
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pair(w, h))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pair(FAST, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        t.SetUINT32(&MF_MT_FIXED_SIZE_SAMPLES, 1)?;
        t.SetUINT32(&MF_MT_DEFAULT_STRIDE, w)?;
        t.SetUINT32(&MF_MT_SAMPLE_SIZE, w * h * 3 / 2)?;
        t.SetUINT32(&MF_MT_AVG_BITRATE, w * h * 12 * FAST)?;
        // As the phone sends it.
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(t)
    }
}

#[implement(IMFMediaStream2)]
pub struct Stream {
    core: Arc<Core>,
    about: IMFStreamDescriptor,
    pub facts: IMFAttributes,
}
impl Stream {
    pub fn new() -> Result<Stream> {
        unsafe {
            let all = crate::line::SIZES.into_iter().map(|s| kind(s).map(Some)).collect::<Result<Vec<_>>>()?;
            let about = MFCreateStreamDescriptor(0, &all)?;
            about.GetMediaTypeHandler()?.SetCurrentMediaType(all[0].as_ref())?;
            let mut facts = None;
            MFCreateAttributes(&mut facts, 4)?;
            let facts = facts.ok_or(Error::from(MF_E_UNEXPECTED))?;
            for to in [&facts, &about.cast()?] {
                to.SetGUID(&MF_DEVICESTREAM_STREAM_CATEGORY, &PINNAME_VIDEO_CAPTURE)?;
                to.SetUINT32(&MF_DEVICESTREAM_STREAM_ID, 0)?;
                to.SetUINT32(&MF_DEVICESTREAM_FRAMESERVER_SHARED, 1)?;
                to.SetUINT32(&MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES, MFFrameSourceTypes_Color.0 as u32)?;
            }
            let core = Core { queue: Free(MFCreateEventQueue()?), now: Default::default(), new: Condvar::new() };
            Ok(Stream { core: Arc::new(core), about, facts })
        }
    }
    pub fn about(&self) -> &IMFStreamDescriptor {
        &self.about
    }
    pub fn belongs(&self, to: IMFMediaSource) {
        self.core.now().source = Some(Free(to));
    }
    /// Send pictures of this kind from now on.
    pub fn start(&self, kind: Option<&IMFMediaType>, when: &PROPVARIANT) -> Result<()> {
        let size = match kind {
            Some(k) => unsafe { k.GetUINT64(&MF_MT_FRAME_SIZE)? },
            None => unsafe { self.about.GetMediaTypeHandler()?.GetCurrentMediaType()?.GetUINT64(&MF_MT_FRAME_SIZE)? },
        };
        let (w, h) = ((size >> 32) as u32, size as u32);
        if !crate::line::SIZES.contains(&(w, h)) {
            return Err(MF_E_INVALIDMEDIATYPE.into());
        }
        let turn = self.turn(true)?;
        unsafe { self.core.queue.0.QueueEventParamVar(MEStreamStarted.0 as u32, &GUID::zeroed(), S_OK, when)? };
        let core = self.core.clone();
        std::thread::Builder::new().name("smooth camera".into()).spawn(move || core.run(turn, w, h))?;
        Ok(())
    }
    fn turn(&self, runs: bool) -> Result<u32> {
        let mut now = self.core.now();
        if now.gone {
            return Err(MF_E_SHUTDOWN.into());
        }
        now.turn += 1;
        now.runs = runs;
        now.wishes.clear();
        self.core.new.notify_all();
        Ok(now.turn)
    }
    pub fn stop(&self) -> Result<()> {
        self.turn(false)?;
        unsafe { self.core.queue.0.QueueEventParamVar(MEStreamStopped.0 as u32, &GUID::zeroed(), S_OK, &PROPVARIANT::default()) }
    }
    pub fn end(&self) {
        let _ = self.turn(false);
        let source = {
            let mut now = self.core.now();
            now.gone = true;
            now.source.take()
        };
        // Not while it is locked: this may be the last one to hold it.
        drop(source);
        unsafe {
            let _ = self.core.queue.0.Shutdown();
        }
    }
}
impl IMFMediaEventGenerator_Impl for Stream_Impl {
    fn GetEvent(&self, how: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS) -> Result<IMFMediaEvent> {
        unsafe { self.core.queue.0.GetEvent(how.0) }
    }
    fn BeginGetEvent(&self, to: Ref<IMFAsyncCallback>, state: Ref<IUnknown>) -> Result<()> {
        unsafe { self.core.queue.0.BeginGetEvent(to.as_ref(), state.as_ref()) }
    }
    fn EndGetEvent(&self, r: Ref<IMFAsyncResult>) -> Result<IMFMediaEvent> {
        unsafe { self.core.queue.0.EndGetEvent(r.as_ref()) }
    }
    fn QueueEvent(&self, met: u32, kind: *const GUID, status: HRESULT, v: *const PROPVARIANT) -> Result<()> {
        unsafe { self.core.queue.0.QueueEventParamVar(met, kind, status, v) }
    }
}
impl IMFMediaStream_Impl for Stream_Impl {
    fn GetMediaSource(&self) -> Result<IMFMediaSource> {
        self.core.now().source.as_ref().map(|s| s.0.clone()).ok_or(MF_E_SHUTDOWN.into())
    }
    fn GetStreamDescriptor(&self) -> Result<IMFStreamDescriptor> {
        if self.core.now().gone {
            return Err(MF_E_SHUTDOWN.into());
        }
        Ok(self.about.clone())
    }
    fn RequestSample(&self, token: Ref<IUnknown>) -> Result<()> {
        let mut now = self.core.now();
        if now.gone {
            return Err(MF_E_SHUTDOWN.into());
        }
        if !now.runs {
            return Err(MF_E_INVALIDREQUEST.into());
        }
        now.wishes.push_back(Free(token.cloned()));
        self.core.new.notify_all();
        Ok(())
    }
}
impl IMFMediaStream2_Impl for Stream_Impl {
    fn SetStreamState(&self, s: MF_STREAM_STATE) -> Result<()> {
        let runs = self.core.now().runs;
        match s {
            MF_STREAM_STATE_RUNNING if !runs => self.start(None, &PROPVARIANT::default()),
            MF_STREAM_STATE_STOPPED if runs => self.stop(),
            MF_STREAM_STATE_RUNNING | MF_STREAM_STATE_STOPPED => Ok(()),
            _ => Err(MF_E_INVALID_STATE_TRANSITION.into()),
        }
    }
    fn GetStreamState(&self) -> Result<MF_STREAM_STATE> {
        Ok(if self.core.now().runs { MF_STREAM_STATE_RUNNING } else { MF_STREAM_STATE_STOPPED })
    }
}
