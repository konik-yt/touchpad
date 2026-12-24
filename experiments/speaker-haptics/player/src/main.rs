//! The Windows half of the experiment in `../DESIGN.md`, driven by `lab.py`.

use std::sync::mpsc;
use std::thread::{self, sleep};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::SetEvent;
use windows::Win32::UI::Input::HRAWINPUT;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use audio::{SECOND, now};
use gesture::{Event, Recognizer, Strips};
use wav::RATE;

// The app's touch reading, used here without changes.
#[rustfmt::skip]
#[allow(dead_code)]
#[path = "../../../../src/gesture.rs"]
mod gesture;
#[rustfmt::skip]
#[allow(dead_code)]
#[path = "../../../../src/touchpad.rs"]
mod touchpad;

mod audio;
mod mic;
mod onset;
mod probe;
mod wav;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const USAGE: &str = "\
player probe --json OUT
player play --mode raw|normal --wav IN --log OUT [--mic OUT.wav]
player latency --mode raw|normal --wav PULSE --count N --json OUT [--software]";

/// How much of the microphone recording `play` keeps before and after.
const MARGIN: i64 = SECOND * 3 / 10;

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let option = |name: &str| {
        let at = args.iter().position(|a| a == name);
        at.and_then(|at| args.get(at + 1)).map(String::as_str)
    };
    let need = |name: &str| option(name).ok_or(USAGE);
    let raw = || match option("--mode") {
        Some("raw") => Ok(true),
        Some("normal") => Ok(false),
        _ => Err(USAGE),
    };
    match args.first().map(String::as_str) {
        Some("probe") => probe::run(need("--json")?),
        Some("play") => play(raw()?, need("--wav")?, need("--log")?, option("--mic")),
        Some("latency") => {
            let software = args.iter().any(|a| a == "--software");
            let count = need("--count")?.parse()?;
            latency(raw()?, need("--wav")?, count, need("--json")?, software)
        }
        _ => Err(USAGE.into()),
    }
}

fn read_wav(path: &str) -> Result<Vec<f32>> {
    wav::parse(&std::fs::read(path).map_err(|e| format!("{path}: {e}"))?)
}

pub fn write_json(path: &str, value: &Value) -> Result<()> {
    std::fs::write(path, format!("{value:#}\n")).map_err(|e| format!("{path}: {e}").into())
}

fn play(raw: bool, wav: &str, log: &str, mic_wav: Option<&str>) -> Result<()> {
    let sound = read_wav(wav)?;
    // Counter times are mapped to Unix time once per run.
    let since_1970 = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?;
    let offset = since_1970.as_secs_f64() - now() as f64 / SECOND as f64;
    let unix = |at: i64| at as f64 / SECOND as f64 + offset;
    // Silence first, to wake the amplifier, and for 1.5 s with the microphone,
    // whose raw stream can start with a DC offset that dies away slowly.
    let lead = u64::from(RATE) * if mic_wav.is_some() { 15 } else { 2 } / 10;
    let (send, shots) = mpsc::channel();
    send.send(())?;
    drop(send);
    let wake = audio::event()?;
    let (mut report, times, recording) =
        audio::render(raw, &sound, lead, shots, wake, mic_wav.is_some())?;
    let first = times.first().ok_or("Nothing was played.")?.1;
    report["first_sample_unix"] = unix(first).into();
    report["mic_first_sample_unix"] = Value::Null;

    if let (Some(recording), Some(path)) = (recording, mic_wav) {
        let recording = recording?;
        let length = sound.len() as i64 * SECOND / i64::from(RATE);
        let cut = |at| recording.index(at).clamp(0, recording.samples.len() as i64) as usize;
        let (from, to) = (cut(first - MARGIN), cut(first + length + MARGIN));
        std::fs::write(path, wav::encode(&recording.samples[from..to]))?;
        report["mic_first_sample_unix"] = unix(recording.time(from)).into();
    }
    write_json(log, &report)
}

fn latency(raw: bool, wav: &str, count: u32, path: &str, software: bool) -> Result<()> {
    let sound = read_wav(wav)?;
    let (send, shots) = mpsc::channel();
    let wake = audio::event()?;
    let (copy, handle) = (sound.clone(), wake.0 as isize);
    let render =
        thread::spawn(move || audio::render(raw, &copy, 0, shots, HANDLE(handle as _), true));
    // For each pulse, when it was asked for and when that finger landed.
    let mut asked: Vec<(i64, Option<i64>)> = Vec::new();
    let mut fire = |at, landed| {
        asked.push((at, landed));
        let sent = send.send(()).is_ok();
        let _ = unsafe { SetEvent(wake) };
        sent
    };
    if software {
        // The microphone needs this long to settle.
        sleep(Duration::from_millis(1500));
        for _ in 0..count {
            // An uneven wait, so that pulses do not keep step with the engine.
            sleep(Duration::from_micros(500_000 + (now() % 50_000) as u64));
            if !fire(now(), None) {
                break;
            }
        }
    } else {
        listen(count, fire)?;
    }
    drop(send);
    let _ = unsafe { SetEvent(wake) };
    let (mut report, times, recording) =
        render.join().map_err(|_| "The audio thread crashed.")??;

    let recording =
        recording.and_then(|r| r.map_err(|e| eprintln!("No microphone recording: {e}")).ok());
    let trials = asked.iter().zip(times);
    let trials = trials.map(|(&(at, landed), (written, heard))| {
        let after = |time: i64| (time - at) as f64 / 1e4;
        let at_mic = recording.as_ref().and_then(|r| {
            let trigger = usize::try_from(r.index(at)).ok()?;
            let start = onset::find(&r.samples, &sound, trigger)?;
            Some(after(r.time(start)))
        });
        json!({
            "written": after(written), "at_device": after(heard),
            "at_mic": at_mic, "first_touch": landed.map(after),
        })
    });
    report["trials"] = trials.collect();
    report["mic_note"] =
        "at_mic does not include the delay inside the microphone before the capture time stamp."
            .into();
    write_json(path, &report)
}

/// Calls `fire` each time a single finger has slid 2 mm, by the app's own rule,
/// until it has done so `count` times.
fn listen(count: u32, mut fire: impl FnMut(i64, Option<i64>) -> bool) -> Result<()> {
    // A window that is never shown. Raw Input needs one to send reports to.
    let window = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            None,
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )?
    };
    let mut pad = touchpad::connected().pop().ok_or("There is no Precision Touchpad.")?;
    // Strips that cover the whole pad, so that a slide anywhere counts.
    let all = Some(f64::INFINITY);
    let strips = Strips { left: all, right: all, bottom: all, top: all };
    let mut recognizer = Recognizer::new(pad.width(), pad.height(), strips);
    touchpad::register(window)?;
    println!("Wait 2 s. Then slide one finger on the touchpad and lift it, {count} times.");

    let (mut message, mut landed, mut fired) = (MSG::default(), 0, 0);
    // When the last pulse was asked for. It starts late, so that the first one
    // waits for the microphone to settle.
    let mut last = now() + SECOND * 3 / 2;
    while fired < count && unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        let received = now();
        if message.message == WM_INPUT
            && let Some(mut input) = touchpad::Input::read(HRAWINPUT(message.lParam.0 as _))
        {
            for touches in input.reports().filter_map(|report| pad.read(report)) {
                if recognizer.is_idle() && !touches.fingers.is_empty() {
                    landed = received;
                }
                let event = recognizer.update(&touches.fingers, false);
                // Half a second apart, so that each pulse has quiet before it.
                if matches!(event, Some(Event::Started(_))) && received - last >= SECOND / 2 {
                    last = received;
                    fired += 1;
                    if !fire(received, Some(landed)) {
                        return Ok(());
                    }
                    println!("{fired} of {count}");
                }
            }
        }
        unsafe { DispatchMessageW(&message) };
    }
    Ok(())
}
