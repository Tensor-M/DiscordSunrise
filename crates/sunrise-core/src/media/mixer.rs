use windows::Win32::Media::Audio::{
    AudioSessionStateExpired, DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::{Interface, Result};

use super::window::program_of;

pub(super) fn volume(program: &str) -> Option<f32> {
    let sessions = sessions_of(program).unwrap_or_default();
    let session = sessions.first()?;
    unsafe {
        let is_muted = session.GetMute().ok()?.as_bool();
        let volume = session.GetMasterVolume().ok()?;
        Some(if is_muted { 0.0 } else { volume })
    }
}

fn clamp_volume(volume: f32) -> Option<f32> {
    volume.is_finite().then(|| volume.clamp(0.0, 1.0))
}

pub(super) fn set_volume(program: &str, volume: f32) {
    let Some(volume) = clamp_volume(volume) else {
        tracing::debug!(volume, "ignoring non-finite volume");
        return;
    };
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
            let Ok(sessions) = manager.GetSessionEnumerator() else {
                continue;
            };
            let Ok(count) = sessions.GetCount() else {
                continue;
            };
            for at in 0..count {
                let Ok(session) = sessions.GetSession(at) else {
                    continue;
                };
                let is_wanted = session.GetState() != Ok(AudioSessionStateExpired)
                    && session
                        .cast::<IAudioSessionControl2>()
                        .and_then(|session| session.GetProcessId())
                        .is_ok_and(|process| program_of(process).as_deref() == Some(program));
                if is_wanted && let Ok(volume) = session.cast() {
                    found.push(volume);
                }
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_volume_rejects_non_finite_values() {
        assert_eq!(clamp_volume(f32::NAN), None);
        assert_eq!(clamp_volume(f32::INFINITY), None);
        assert_eq!(clamp_volume(f32::NEG_INFINITY), None);
    }

    #[test]
    fn clamp_volume_bounds_finite_values_to_unit_interval() {
        assert_eq!(clamp_volume(-1.5), Some(0.0));
        assert_eq!(clamp_volume(-0.0), Some(0.0));
        assert_eq!(clamp_volume(0.0), Some(0.0));
        assert_eq!(clamp_volume(0.42), Some(0.42));
        assert_eq!(clamp_volume(1.0), Some(1.0));
        assert_eq!(clamp_volume(2.5), Some(1.0));
        assert_eq!(clamp_volume(f32::MIN), Some(0.0));
        assert_eq!(clamp_volume(f32::MAX), Some(1.0));
    }
}
