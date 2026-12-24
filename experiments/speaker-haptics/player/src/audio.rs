use std::sync::mpsc::{Receiver, TryRecvError};

use serde_json::{Value, json};
use windows::Win32::Devices::FunctionDiscovery::*;
use windows::Win32::Foundation::{HANDLE, PROPERTYKEY, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::Storage::EnhancedStorage::PKEY_Devices_AudioDevice_RawProcessingSupported;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::*;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::*;
use windows::core::w;

use crate::Result;
use crate::mic::{Mic, Recording};
use crate::wav::RATE;

/// One second in the 100 ns units that WASAPI counts in.
pub const SECOND: i64 = 10_000_000;

/// `QueryPerformanceCounter` in 100 ns units, like WASAPI's time stamps.
pub fn now() -> i64 {
    let (mut count, mut frequency) = (0, 0);
    let _ = unsafe { QueryPerformanceCounter(&mut count) };
    let _ = unsafe { QueryPerformanceFrequency(&mut frequency) };
    (i128::from(count) * i128::from(SECOND) / i128::from(frequency)) as i64
}

pub fn com() -> Result<()> {
    Ok(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok()?)
}

pub fn event() -> Result<HANDLE> {
    Ok(unsafe { CreateEventW(None, false, false, None) }?)
}

/// A property of an endpoint. A missing one reads as zero.
pub fn property(device: &IMMDevice, key: &PROPERTYKEY) -> Result<PROPVARIANT> {
    Ok(unsafe { device.OpenPropertyStore(STGM_READ)?.GetValue(key) }?)
}

pub fn text(device: &IMMDevice, key: &PROPERTYKEY) -> Result<String> {
    let value = property(device, key)?;
    let text = unsafe { value.Anonymous.Anonymous.Anonymous.pwszVal };
    if text.is_null() {
        return Ok(String::new());
    }
    Ok(unsafe { text.to_string() }?)
}

pub fn raw_supported(device: &IMMDevice) -> Result<bool> {
    let value = property(device, &PKEY_Devices_AudioDevice_RawProcessingSupported)?;
    Ok(unsafe { value.Anonymous.Anonymous.Anonymous.boolVal }.as_bool())
}

/// The volume from 0 to 1, the volume in dB and the mute. Only ever read.
pub fn volume(device: &IMMDevice) -> Result<(f32, f32, bool)> {
    unsafe {
        let v: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
        Ok((v.GetMasterVolumeLevelScalar()?, v.GetMasterVolumeLevel()?, v.GetMute()?.as_bool()))
    }
}

pub fn only(
    flow: EDataFlow,
    what: &str,
    matches: impl Fn(&str, &str, u32) -> bool,
) -> Result<IMMDevice> {
    let (mut found, mut list) = (Vec::new(), String::new());
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        for i in 0..devices.GetCount()? {
            let device = devices.Item(i)?;
            let name = text(&device, &PKEY_Device_FriendlyName)?;
            let adapter = text(&device, &PKEY_DeviceInterface_FriendlyName)?;
            let form = property(&device, &PKEY_AudioEndpoint_FormFactor)?;
            let form = form.Anonymous.Anonymous.Anonymous.ulVal;
            list += &format!("\n  {name} (adapter {adapter}, form factor {form})");
            if matches(&name, &adapter, form) {
                found.push(device);
            }
        }
    }
    let count = found.len();
    match found.pop() {
        Some(device) if count == 1 => Ok(device),
        _ => Err(format!("Expected one {what}, found {count}. Active endpoints:{list}").into()),
    }
}

/// The only endpoint that anything here ever plays to.
pub fn speakers() -> Result<IMMDevice> {
    let what = "Speakers endpoint on Realtek(R) Audio";
    only(eRender, what, |_, adapter, form| {
        form == Speakers.0 as u32 && adapter == "Realtek(R) Audio"
    })
}

/// A client with the raw option set or not, and its mix format, which has to be
/// 48000 Hz float like the WAV files. A refused raw request is an error.
pub fn client(device: &IMMDevice, raw: bool) -> Result<(IAudioClient3, *const WAVEFORMATEX)> {
    if raw && !raw_supported(device)? {
        return Err("The endpoint does not support raw streams.".into());
    }
    let properties = AudioClientProperties {
        cbSize: size_of::<AudioClientProperties>() as u32,
        bIsOffload: false.into(),
        eCategory: AudioCategory_Other,
        Options: if raw { AUDCLNT_STREAMOPTIONS_RAW } else { AUDCLNT_STREAMOPTIONS_NONE },
    };
    unsafe {
        let client: IAudioClient3 = device.Activate(CLSCTX_ALL, None)?;
        client.SetClientProperties(&properties)?;
        let format = client.GetMixFormat()?;
        let (rate, bits) = ((*format).nSamplesPerSec, (*format).wBitsPerSample);
        if (rate, bits) != (RATE, 32) {
            return Err(format!("The mix format is {rate} Hz, {bits} bits.").into());
        }
        Ok((client, format))
    }
}

/// The shared stream with the smallest engine period, not yet started. Also its
/// channel count, and the default, fundamental, minimum and maximum periods.
pub fn open(device: &IMMDevice, raw: bool) -> Result<(IAudioClient3, u16, [u32; 4])> {
    let (client, format) = client(device, raw)?;
    let [mut default, mut step, mut min, mut max] = [0; 4];
    unsafe {
        client.GetSharedModeEnginePeriod(format, &mut default, &mut step, &mut min, &mut max)?;
        client.InitializeSharedAudioStream(AUDCLNT_STREAMFLAGS_EVENTCALLBACK, min, format, None)?;
        Ok((client, (*format).nChannels, [default, step, min, max]))
    }
}

/// The period the engine runs at now, which other streams can shorten.
pub fn period(client: &IAudioClient3) -> Result<u32> {
    let (mut format, mut frames) = (std::ptr::null_mut(), 0);
    unsafe { client.GetCurrentSharedModeEnginePeriod(&mut format, &mut frames) }?;
    Ok(frames)
}

pub fn median(mut values: Vec<i64>) -> Option<i64> {
    values.sort_unstable();
    values.get(values.len() / 2).copied()
}

/// The stream fields of the logs, when each sound was written and heard, and
/// what the microphone recorded.
pub type Played = (Value, Vec<(i64, i64)>, Option<Result<Recording>>);

/// Keeps a stream silent and puts `sound` in it, `lead` frames after the next
/// free one, for each message in `shots`. Returns once the sender is gone and
/// the last sound has been heard. With `record`, the microphone runs throughout.
pub fn render(
    raw: bool,
    sound: &[f32],
    lead: u64,
    shots: Receiver<()>,
    wake: HANDLE,
    record: bool,
) -> Result<Played> {
    com()?;
    let device = speakers()?;
    let (volume_scalar, volume_db, muted) = volume(&device)?;
    if muted {
        eprintln!("The Realtek speakers are muted.");
        std::process::exit(3);
    }
    let (client, channels, _) = open(&device, raw)?;
    let mut mic = record.then(Mic::open);
    let engine = event()?;
    let (mut starts, mut written, mut readings) = (Vec::new(), Vec::new(), Vec::new());
    let (mut open, mut glitches) = (true, 0u32);
    let (period, buffer, latency);
    unsafe {
        AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut 0)?;
        client.SetEventHandle(engine)?;
        let output: IAudioRenderClient = client.GetService()?;
        let clock: IAudioClock = client.GetService()?;
        let frequency = clock.GetFrequency()?;
        buffer = client.GetBufferSize()?;
        latency = client.GetStreamLatency()?;
        // A whole buffer of silence, because the engine can take two periods
        // at once when it starts.
        output.GetBuffer(buffer)?;
        output.ReleaseBuffer(buffer, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
        let mut queued = u64::from(buffer);
        client.Start()?;
        period = self::period(&client)?;
        loop {
            let woken = WaitForMultipleObjects(&[engine, wake], false, 2000);
            if woken.0 > WAIT_OBJECT_0.0 + 1 {
                return Err("The speakers stopped asking for audio.".into());
            }
            let padding = client.GetCurrentPadding()?;
            // The engine asks for more and finds nothing left: an underrun.
            glitches += u32::from(woken == WAIT_OBJECT_0 && padding == 0);
            match shots.try_recv() {
                Ok(()) => starts.push(queued + lead),
                Err(TryRecvError::Disconnected) => open = false,
                Err(TryRecvError::Empty) => {}
            }
            let start: Option<u64> = starts.last().copied();
            // A new sound goes in at once, behind what is already queued. After
            // that, one period for the engine to take and one spare.
            let new = starts.len() > written.len();
            let up_to = if new { buffer } else { 2 * period };
            let frames = up_to.min(buffer).saturating_sub(padding);
            if frames > 0 {
                let data = output.GetBuffer(frames)?.cast::<f32>();
                let length = frames as usize * usize::from(channels);
                let out = std::slice::from_raw_parts_mut(data, length);
                for (values, frame) in out.chunks_exact_mut(channels.into()).zip(queued..) {
                    let index = start.and_then(|start| frame.checked_sub(start));
                    let sample = index.and_then(|i| sound.get(i as usize));
                    values.fill(sample.copied().unwrap_or(0.0));
                }
                output.ReleaseBuffer(frames, 0)?;
                queued += u64::from(frames);
            }
            if new && start.is_some_and(|start| queued > start) {
                written.push(now());
            }
            let (mut position, mut at) = (0, 0);
            clock.GetPosition(&mut position, Some(&mut at))?;
            let frame = position as f64 / frequency as f64 * f64::from(RATE);
            if position > 0 {
                readings.push((frame, at as i64));
            }
            if let Some(Ok(mic)) = &mut mic {
                mic.read()?;
            }
            // Stop only after silence has been played, long enough for the
            // microphone to hear the end.
            let end = start.map_or(0, |s| s + sound.len() as u64 + u64::from(RATE) * 7 / 20);
            if !open && frame >= end as f64 {
                break;
            }
        }
        client.Stop()?;
    }

    // When each sound's first frame was played, by the clock readings around
    // it, each a frame and the counter time at which it was being played.
    let heard = |start: u64| {
        let after = |frame: f64| (frame - start as f64) / f64::from(RATE);
        let near = readings.iter().filter(|r| (-0.1..0.5).contains(&after(r.0)));
        median(near.map(|r| r.1 - (after(r.0) * SECOND as f64) as i64).collect())
    };
    let times = starts.iter().zip(written).map(|(&start, written)| Some((written, heard(start)?)));
    let times = times.collect::<Option<_>>().ok_or("The speakers gave no clock readings.")?;
    let info = json!({
        "device_id": unsafe { device.GetId()?.to_string()? },
        "device_name": text(&device, &PKEY_Device_FriendlyName)?,
        "mode": if raw { "raw" } else { "normal" }, "raw": raw, "path": "client3",
        "period_frames": period, "buffer_frames": buffer,
        "sample_rate": RATE, "channels": channels, "stream_latency_ms": latency as f64 / 1e4,
        "volume_scalar": volume_scalar, "volume_db": volume_db, "glitches": glitches,
    });
    Ok((info, times, mic.map(|mic| mic.and_then(Mic::finish))))
}
