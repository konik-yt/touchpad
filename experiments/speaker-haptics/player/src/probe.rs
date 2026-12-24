use serde_json::{Value, json};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::CLSCTX_ALL;

use crate::Result;
use crate::audio;
use crate::wav::RATE;

/// The effect types' names. Their GUIDs differ only in the first field, which
/// counts up from 0x6F64ADBE in this order.
const EFFECTS: &str = "acoustic echo cancellation,noise suppression,automatic gain control,\
    beamforming,constant tone removal,equalizer,loudness equalizer,bass boost,virtual surround,\
    virtual headphones,speaker fill,room correction,bass management,environmental effects,\
    speaker protection,speaker compensation,dynamic range compression,far field beamforming,\
    deep noise suppression";

/// Reports what Windows grants on the speakers. Plays nothing.
pub fn run(path: &str) -> Result<()> {
    audio::com()?;
    let device = audio::speakers()?;
    let (volume_scalar, volume_db, muted) = audio::volume(&device)?;
    let or_error =
        |report: Result<Value>| report.unwrap_or_else(|e| json!({ "error": e.to_string() }));
    let report = json!({
        "device_id": unsafe { device.GetId()?.to_string()? },
        "device_name": audio::text(&device, &PKEY_Device_FriendlyName)?,
        "raw_processing_supported": audio::raw_supported(&device)?,
        "volume_scalar": volume_scalar, "volume_db": volume_db, "muted": muted,
        "raw": or_error(shared(&device, true)), "normal": or_error(shared(&device, false)),
        "exclusive": or_error(exclusive(&device)),
    });
    crate::write_json(path, &report)
}

fn shared(device: &IMMDevice, raw: bool) -> Result<Value> {
    let (client, channels, [default, fundamental, min, max]) = audio::open(device, raw)?;
    unsafe {
        Ok(json!({
            "asked": { "raw": raw, "category": "Other", "period_frames": min },
            "granted": {
                "path": "client3", "period_frames": audio::period(&client)?,
                "buffer_frames": client.GetBufferSize()?,
                "format": { "sample_rate": RATE, "channels": channels, "bits": 32 },
                "stream_latency_ms": client.GetStreamLatency()? as f64 / 1e4,
            },
            "periods_on_offer": { "default": default, "fundamental": fundamental, "min": min, "max": max },
            "effects": effects(&client)?,
        }))
    }
}

fn effects(client: &IAudioClient3) -> Result<Vec<Value>> {
    let (mut list, mut count) = (std::ptr::null_mut(), 0);
    unsafe {
        let manager: IAudioEffectsManager = client.GetService()?;
        manager.GetAudioEffects(&mut list, &mut count)?;
    }
    // Windows leaves the list null when there are none.
    if list.is_null() {
        return Ok(Vec::new());
    }
    let effects = unsafe { std::slice::from_raw_parts(list, count as usize) };
    let describe = effects.iter().map(|effect| {
        let number = effect.id.data1.wrapping_sub(0x6F64_ADBE) as usize;
        json!({
            "id": format!("{:?}", effect.id),
            "name": EFFECTS.split(',').nth(number),
            "state": if effect.state == AUDIO_EFFECT_STATE_ON { "on" } else { "off" },
        })
    });
    Ok(describe.collect())
}

/// Opens the speakers in exclusive mode with their own format, reads the sizes
/// and lets go. Nothing is played.
fn exclusive(device: &IMMDevice) -> Result<Value> {
    let value = audio::property(device, &PKEY_AudioEngine_DeviceFormat)?;
    let blob = unsafe { value.Anonymous.Anonymous.Anonymous.blob };
    // The struct is packed, so any address suits it.
    let format = blob.pBlobData.cast::<WAVEFORMATEX>().cast_const();
    unsafe {
        let mut client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let mut period = 0;
        client.GetDevicePeriod(None, Some(&mut period))?;
        let (rate, channels, bits) =
            ((*format).nSamplesPerSec, (*format).nChannels, (*format).wBitsPerSample);
        let open = |client: &IAudioClient, period| {
            let (mode, flags) = (AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_STREAMFLAGS_EVENTCALLBACK);
            client.Initialize(mode, flags, period, period, format, None)
        };
        let mut opened = open(&client, period);
        // For a size the hardware cannot do, Windows gives the nearest one that
        // it can, which a new client then has to ask for.
        if opened.as_ref().is_err_and(|e| e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED) {
            period = (f64::from(client.GetBufferSize()?) * 1e7 / f64::from(rate)).round() as i64;
            client = device.Activate(CLSCTX_ALL, None)?;
            opened = open(&client, period);
        }
        opened?;
        Ok(json!({
            "format": { "sample_rate": rate, "channels": channels, "bits": bits },
            "period_ms": period as f64 / 1e4, "buffer_frames": client.GetBufferSize()?,
            "stream_latency_ms": client.GetStreamLatency()? as f64 / 1e4,
        }))
    }
}
