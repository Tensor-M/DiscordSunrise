//! The volume of one program in the Windows mixer.

use windows::Win32::Media::Audio::{
    AudioSessionStateExpired, DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::{Interface, Result};

use super::window::program_of;

/// 0 if it is muted, None if the program has made no sound yet.
pub(super) fn volume(program: &str) -> Option<f32> {
    let sessions = sessions_of(program).unwrap_or_default();
    let session = sessions.first()?;
    unsafe {
        let is_muted = session.GetMute().ok()?.as_bool();
        let volume = session.GetMasterVolume().ok()?;
        Some(if is_muted { 0.0 } else { volume })
    }
}

pub(super) fn set_volume(program: &str, volume: f32) {
    for session in sessions_of(program).unwrap_or_default() {
        let set = unsafe {
            session
                .SetMasterVolume(volume, std::ptr::null())
                .and_then(|()| session.SetMute(false, std::ptr::null()))
        };
        if let Err(err) = set {
            tracing::debug!(error = %err, "the volume was not changed");
        }
    }
}

/// On every output, because a program can use another one than the default.
fn sessions_of(program: &str) -> Result<Vec<ISimpleAudioVolume>> {
    let mut found = Vec::new();
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let outputs = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for output in 0..outputs.GetCount()? {
            let Ok(manager) = outputs
                .Item(output)
                .and_then(|device| device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None))
            else {
                continue;
            };
            let sessions = manager.GetSessionEnumerator()?;
            for at in 0..sessions.GetCount()? {
                let Ok(session) = sessions.GetSession(at) else {
                    continue;
                };
                let is_wanted = session.GetState() != Ok(AudioSessionStateExpired)
                    && session
                        .cast::<IAudioSessionControl2>()
                        .and_then(|session| session.GetProcessId())
                        .is_ok_and(|process| program_of(process).as_deref() == Some(program));
                if is_wanted {
                    found.push(session.cast()?);
                }
            }
        }
    }
    Ok(found)
}
