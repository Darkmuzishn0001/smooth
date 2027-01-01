//! The sound of a phone on this computer: over Wi-Fi, or as over a Bluetooth speaker. That one Windows
//! plays on the output that is in use, for as long as somebody holds on to the connection.
pub mod camera;
pub mod files;
pub mod link;
pub mod media;
pub mod wifi;

use crate::Post;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use windows::core::*;
use windows::Devices::Enumeration::DeviceInformation;
use windows::Foundation::TypedEventHandler;
use windows::Media::Audio::{AudioPlaybackConnection as Connection, AudioPlaybackConnectionOpenResultStatus as Status, AudioPlaybackConnectionState as State};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phone {
    #[default]
    Off,
    Connecting,
    On,
    /// It is out of reach, or did not want to.
    Failed,
    /// None is paired.
    Missing,
}

/// The connection, and the number of the attempt it comes from. Whoever has an older number is no longer wanted.
static LINE: Mutex<(u32, Option<Connection>)> = Mutex::new((0, None));

/// Put a connection in the place of the last one, which ends. Not while the place is locked: Windows may answer at once.
fn swap(turn: Option<u32>, new: Option<Connection>) -> Option<u32> {
    let (turn, old) = {
        let mut line = LINE.lock().unwrap_or_else(PoisonError::into_inner);
        if turn.is_some_and(|t| t != line.0) {
            return None;
        }
        line.0 += turn.is_none() as u32;
        (line.0, std::mem::replace(&mut line.1, new))
    };
    if let Some(c) = old {
        let _ = c.Close();
    }
    Some(turn)
}

pub fn stop() {
    swap(None, None);
}

/// Connect to the phone over Wi-Fi or over Bluetooth, whichever is to be first, and if that fails over the other one. It takes a
/// few seconds, and over Wi-Fi as long as it plays. `post` also tells when it leaves later on.
pub fn play(post: Post<Phone>, bluetooth_first: bool) {
    let Some(turn) = swap(None, None) else { return };
    let mut end = Phone::Missing;
    if bluetooth_first {
        end = by_bluetooth(turn, &post);
        // What has been given up in the meantime has nothing more to say.
        if !wanted(turn) {
            return;
        }
        if end == Phone::On {
            return post(end);
        }
    }
    match wifi::play(&|| wanted(turn), &|on| post(if on { Phone::On } else { Phone::Connecting })) {
        wifi::End::Never => {}
        wifi::End::Lost => return post(Phone::Failed),
        wifi::End::Done => return,
    }
    if !bluetooth_first {
        end = by_bluetooth(turn, &post);
    }
    if wanted(turn) {
        post(end);
    }
}
/// The first paired phone that answers.
fn by_bluetooth(turn: u32, post: &Post<Phone>) -> Phone {
    let phones = || DeviceInformation::FindAllAsyncAqsFilter(&Connection::GetDeviceSelector()?)?.join();
    let phones: Vec<_> = phones().map_or(vec![], |all| all.into_iter().collect());
    let answers = phones.iter().any(|p| p.Id().and_then(|id| open(&id, turn, post)).unwrap_or(false));
    match answers {
        true => Phone::On,
        false if phones.is_empty() => Phone::Missing,
        false => Phone::Failed,
    }
}
fn wanted(turn: u32) -> bool {
    LINE.lock().unwrap_or_else(PoisonError::into_inner).0 == turn
}

fn open(id: &HSTRING, turn: u32, post: &Post<Phone>) -> Result<bool> {
    let c = Connection::TryCreateFromId(id)?;
    let opened = Arc::new(AtomicBool::new(false));
    let (post, was) = (post.clone(), opened.clone());
    c.StateChanged(&TypedEventHandler::new(move |c: Ref<Connection>, _| {
        let closed = c.as_ref().is_some_and(|c| c.State() == Ok(State::Closed));
        if closed && was.load(Ordering::Acquire) && swap(Some(turn), None).is_some() {
            post(Phone::Off);
        }
        Ok(())
    }))?;
    if swap(Some(turn), Some(c.clone())).is_none() {
        return Ok(false);
    }
    c.StartAsync()?.join()?;
    let done = c.OpenAsync()?.join()?.Status()? == Status::Success;
    opened.store(done, Ordering::Release);
    if !done {
        swap(Some(turn), None);
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_attempt_that_was_given_up_is_over() {
        let first = swap(None, None).unwrap();
        assert!(wanted(first) && swap(Some(first), None).is_some());
        stop();
        assert!(!wanted(first) && swap(Some(first), None).is_none());
    }
}
