//! Local gain for the dedicated WebView2 profile. Called on the engine COM thread.
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Environment, ICoreWebView2Environment8,
};
use windows::core::{Interface, Result};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

fn gain(percent: u8) -> f32 {
    (f32::from(percent.min(100)) / 100.0).powi(2)
}

pub(super) fn apply(env: &ICoreWebView2Environment, percent: u8) -> Result<bool> {
    let desired = gain(percent);
    // SAFETY: WebView2 and Core Audio interfaces belong to this apartment.
    // Output parameters live through their calls. No global endpoint gain is changed.
    unsafe {
        let processes = env.cast::<ICoreWebView2Environment8>()?.GetProcessInfos()?;
        let mut count = 0;
        processes.Count(&mut count)?;
        let mut owners = vec![std::process::id()];
        for index in 0..count {
            let mut pid = 0;
            if let Ok(info) = processes.GetValueAtIndex(index) {
                if info.ProcessId(&mut pid).is_ok() && pid > 0 {
                    owners.push(pid as u32);
                }
            }
        }
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let endpoint = devices.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
        let manager: IAudioSessionManager2 = endpoint.Activate(CLSCTX_ALL, None)?;
        let sessions = manager.GetSessionEnumerator()?;
        let mut matched = false;
        for index in 0..sessions.GetCount()? {
            let Ok(control) = sessions.GetSession(index) else {
                continue;
            };
            let Ok(owner) = control.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(pid) = owner.GetProcessId() else {
                continue;
            };
            if !owners.contains(&pid) || control.GetState().ok() != Some(AudioSessionStateActive) {
                continue;
            }
            let volume = control.cast::<ISimpleAudioVolume>()?;
            if (volume.GetMasterVolume()? - desired).abs() > 0.0001 {
                volume.SetMasterVolume(desired, std::ptr::null())?;
                log::info!("ViceTunes local audio session set to {percent}%");
            }
            matched = true;
        }
        Ok(matched)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_volume_is_bounded_and_increases_smoothly() {
        assert_eq!(gain(0), 0.);
        assert_eq!(gain(50), 0.25);
        assert_eq!(gain(100), 1.);
        assert_eq!(gain(255), 1.);
        for step in 1..=100 {
            assert!(gain(step) > gain(step - 1));
        }
    }
}
