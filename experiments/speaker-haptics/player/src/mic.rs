use windows::Win32::Media::Audio::*;

use crate::Result;
use crate::audio::{self, SECOND};
use crate::wav::RATE;

/// Mono samples at 48000 Hz. `start` is the counter time of the first one. It
/// does not include the delay inside the microphone before Windows stamps it.
pub struct Recording {
    pub samples: Vec<f32>,
    pub start: i64,
}

impl Recording {
    /// The sample heard at counter time `at`. It can lie outside the recording.
    pub fn index(&self, at: i64) -> i64 {
        ((at - self.start) as f64 / SECOND as f64 * f64::from(RATE)).round() as i64
    }

    pub fn time(&self, index: usize) -> i64 {
        self.start + (index as f64 / f64::from(RATE) * SECOND as f64).round() as i64
    }
}

pub struct Mic {
    client: IAudioClient3,
    capture: IAudioCaptureClient,
    channels: usize,
    samples: Vec<f32>,
    /// Each packet's own estimate of when the recording began.
    starts: Vec<i64>,
    first: Option<u64>,
}

impl Mic {
    pub fn open() -> Result<Self> {
        let wanted = "Microphone Array (Realtek(R) Audio)";
        let device = audio::only(eCapture, wanted, |name, _, _| name == wanted)?;
        let (client, format) = audio::client(&device, true)?;
        unsafe {
            // 200 ms of buffer, so that a busy moment loses nothing.
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, SECOND / 5, 0, format, None)?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self {
                capture,
                channels: usize::from((*format).nChannels),
                client,
                samples: Vec::new(),
                starts: Vec::new(),
                first: None,
            })
        }
    }

    /// Takes whatever has arrived, from the first channel of the array.
    pub fn read(&mut self) -> Result<()> {
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let mut data = std::ptr::null_mut();
                let (mut frames, mut flags, mut position, mut at) = (0, 0, 0, 0);
                self.capture.GetBuffer(
                    &mut data,
                    &mut frames,
                    &mut flags,
                    Some(&mut position),
                    Some(&mut at),
                )?;
                let index = (position - *self.first.get_or_insert(position)) as usize;
                // Zeros keep later samples on time if some were lost.
                self.samples.resize(index.max(self.samples.len()), 0.0);
                let into = index as i64 * SECOND / i64::from(RATE);
                self.starts.push(at as i64 - into);
                let length = frames as usize * self.channels;
                let values = std::slice::from_raw_parts(data.cast::<f32>(), length);
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                let first = values.iter().step_by(self.channels);
                self.samples.extend(first.map(|&x| if silent { 0.0 } else { x }));
                self.capture.ReleaseBuffer(frames)?;
            }
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<Recording> {
        self.read()?;
        unsafe { self.client.Stop() }?;
        let start = audio::median(self.starts).ok_or("The microphone recorded nothing.")?;
        Ok(Recording { samples: self.samples, start })
    }
}
