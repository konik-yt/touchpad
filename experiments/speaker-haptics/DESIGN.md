# Can the speakers be felt at the touchpad?

A standalone experiment for one laptop, a Lenovo 83F5. The touchpad app does not use it, and nothing outside this folder changes.

## Parts

| Part | Job |
| --- | --- |
| `player/`, a Rust program | Everything that needs Windows: the Realtek speakers, raw and normal WASAPI streams, the laptop microphone, touch reports, timing. |
| `lab.py`, Python with numpy and matplotlib | Everything else: making sounds, recording the phone, the plot, the level steps, the blind test, the odds. |

`lab.py` writes a WAV file and starts the player to play it. All WAV files are mono, 48000 Hz, 32-bit float. A level in dBFS is the peak of the wave, so 0 dBFS is a peak of 1.0.

## Player

```
player probe --json OUT
player play --mode raw|normal --wav IN --log OUT [--mic OUT.wav]
player latency --mode raw|normal --wav PULSE --count N --json OUT [--software]
```

- It plays only to the render endpoint whose form factor is Speakers and whose adapter name is `Realtek(R) Audio`. It exits with an error unless exactly one matches. It never uses the default device, and never changes the volume, the mute or the default device.
- It exits with code 3 if that endpoint is muted. It exits with an error if a WAV has a peak above 1.0 or the wrong format.
- `raw` sets `AUDCLNT_STREAMOPTIONS_RAW` with `IAudioClient2::SetClientProperties`. `normal` does not. Both use shared mode with the smallest period that `IAudioClient3` offers. A raw request that Windows refuses is an error, never a silent change to normal.
- `probe` plays nothing. For raw and normal it reports what was asked and what was granted: the period, the buffer, the mix format, the stream latency, the periods on offer, and the effects that `IAudioEffectsManager` lists. It also tries exclusive mode and reports the error or the buffer.
- `play` plays the file on every channel, and with `--mic` records the `Microphone Array (Realtek(R) Audio)` in raw mode from 300 ms before to 300 ms after.
- `latency` keeps a stream open and silent, then plays the pulse when a finger slides 2 mm. It reads touch reports as the app does, through Raw Input. `--software` triggers from a timer instead, to test the path without a finger.

`play` log, one JSON object. Times are Unix seconds as floats, taken from `QueryPerformanceCounter` values that are mapped to Unix time once per run.

```
device_id, device_name, mode, raw (bool), path ("client3"), period_frames, buffer_frames,
sample_rate, channels, stream_latency_ms, volume_scalar, volume_db,
first_sample_unix, glitches (count of underruns), mic_first_sample_unix (or null)
```

`latency` JSON has the same stream fields and `trials`, each with these times in milliseconds after the touch report that completed the 2 mm (or after the timer): `written` (the pulse is in the buffer), `at_device` (from `IAudioClock`, when the first sample is played), `at_mic` (the start of the pulse in the microphone recording, or null). It also has `first_touch` (when the finger landed, negative).

## Lab

```
python lab.py phone  --url http://PHONE     measure the phone's real sampling rate
python lab.py compare                       the same quiet tones in raw and normal mode, five times each
python lab.py sweep  --url http://PHONE     silence, then an 80 to 400 Hz sweep, twice, then the plot
python lab.py level                         a window with buttons to find the level of each pulse
python lab.py blind  --freq F --level DB [--control]
python lab.py scores RUN...                 every blind score, corrected for the number of pulses
```

- The phone runs phyphox with "Acceleration (with g)" and "Allow remote access". The script starts it, reads it over the local network and saves every sample.
- Each run gets a new folder `runs/<time>-<name>/` with the raw samples as CSV, the WAV that played, the player's log, the microphone WAV and a `run.json`.
- The sampling rate comes from the sensor's own time stamps, not from the setting.
- A frequency above 0.45 of that rate cannot be measured. The plot shades it. A folded copy of a tone at a lower frequency can prove movement, but its size is unknown, so the plot shows it hollow and never ranks frequencies by it.
- A frequency counts as moved only when its amplitude is more than 3 times the same band in silence, in both sweeps.
- The sweep starts at -40 dBFS. `--level` changes it. No command plays above -6 dBFS.
- A pulse is a sine at F under a raised cosine window, 10, 15 or 20 ms long. It starts and ends at zero.
- `level` opens a window with buttons. Each press of Louder adds 3 dB, from -40 to -7 dBFS, and plays 5 pulses. "It rattles" goes back one step and makes that the limit. The window also warns when the microphone hears new broadband noise. It does not check whether more input still adds movement, because the phone cannot measure it.
- The blind test has two intervals in each trial, marked 1 and 2 on the screen. One holds the pulse, picked with `secrets`. The answers get no feedback. The key is hidden until the end: the script prints only a SHA-256 of a salt and the key at the start, and shows both when the last answer is in. It then gives the score and the one-sided binomial chance of that score or better by guessing.
- `--control` is the same test with the finger lifted off the touchpad. If the control passes too, the pulse was heard and not felt.

## Decisions made before any test

- A pulse counts as felt at 15 or more correct answers of 20. Guessing gets there 2.1% of the time. With several pulses, the corrected chance must also stay under 5%.
- In normal use the effect should be silent. A quiet tick may be acceptable, depending on how quiet it is.
- If the pulse cannot be felt with the sound masked, the idea is dropped. A sound-only effect is not wanted.
- Taps and steps in a slide would trigger it.
- The known phone is an iPhone. Apps get about 100 samples per second, so it can measure up to about 50 Hz and none of the sweep directly.
- The blind test uses two pulses, 200 Hz and 315 Hz, both 20 ms long. They were picked before any blind test. At -40 dBFS the laptop's microphone heard nothing clear below 200 Hz, and 315 Hz was the loudest in raw mode. Each plays at the level chosen in the `level` window. No others are added after a fail.
- `runs/` stays out of git, because it holds microphone recordings of a room.
