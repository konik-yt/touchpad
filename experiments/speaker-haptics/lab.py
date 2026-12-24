"""Speaker-to-touchpad haptics experiment controller and analyzer."""

from __future__ import annotations

import argparse
import csv
import hashlib
import json
import math
import msvcrt
import secrets
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from datetime import datetime
from pathlib import Path
from typing import Any, Callable

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np

SAMPLE_RATE = 48000
MAX_LEVEL_DBFS = -6.0
MAX_WAV_PEAK = 10.0 ** (MAX_LEVEL_DBFS / 20.0)

SWEEP_MIN_HZ = 80.0
SWEEP_MAX_HZ = 400.0
SWEEP_RATE_HZ_S = 10.0
SWEEP_DEFAULT_LEVEL_DBFS = -40.0
SWEEP_WIN_S = 0.5
SWEEP_STEP_S = 0.25
SWEEP_BAND_HALF_HZ = 4.5
SWEEP_DETECTION_RATIO = 3.0
DIRECT_RATE_FRACTION = 0.45
MIN_FOLDED_HZ = 5.0
NYQUIST_GUARD_HZ = 2.0

PHONE_POLL_HZ = 5.0
PHONE_DEFAULT_DURATION_S = 5.0

LADDER_START_DBFS = -40.0
LADDER_STEP_DB = 3.0
LADDER_PULSES_PER_STEP = 20
LADDER_PULSE_SPACING_S = 0.250
LADDER_MIN_MOVEMENT_GAIN_DB = 1.0
LADDER_SILENCE_BASELINE_S = 2.0
# Broadband rattle check: exclude DC (< 30 Hz) and the first 5 harmonics of the pulse
# (half-width max(50 Hz, 1.5 / pulse_dur)), then flag a step if the remaining mic
# broadband energy jumps more than the 3 dB drive step plus 6 dB (9 dB total).
MIC_DC_CUTOFF_HZ = 30.0
MIC_HARMONIC_COUNT = 5
MIC_BROADBAND_EXCESS_DB = 6.0

BLIND_MIN_TRIALS = 20
BLIND_REPEAT_COUNT = 3
BLIND_REPEAT_SPACING_S = 0.250
BLIND_PAD_S = 0.100

BASE_DIR = Path(__file__).resolve().parent
DEFAULT_PLAYER_PATH = BASE_DIR / "player" / "target" / "release" / "player.exe"
DEFAULT_RUNS_DIR = BASE_DIR / "runs"


class LabError(Exception):
    """Error raised for user-facing failures in the experiment workflow."""


def dbfs_to_peak(level_dbfs: float) -> float:
    """Convert a dBFS peak level to linear amplitude."""
    return float(10.0 ** (level_dbfs / 20.0))


def write_wav(path: Path | str, samples: np.ndarray, sample_rate: int = SAMPLE_RATE) -> Path:
    """Write a mono 32-bit IEEE float WAV, enforcing the -6 dBFS peak cap."""
    if sample_rate != SAMPLE_RATE:
        raise ValueError(f"Sample rate must be {SAMPLE_RATE} Hz, got {sample_rate}")
    arr = np.asarray(samples, dtype=np.float64)
    if arr.ndim != 1:
        raise ValueError(f"WAV samples must be 1D mono, got shape {arr.shape}")
    if arr.size == 0:
        raise ValueError("WAV samples must not be empty")
    if not np.all(np.isfinite(arr)):
        raise ValueError("WAV samples contain NaN or Inf")

    peak = float(np.max(np.abs(arr)))
    if peak > MAX_WAV_PEAK * (1.0 + 1e-6):
        raise ValueError(
            f"WAV peak {peak:.6f} exceeds {MAX_LEVEL_DBFS:.1f} dBFS cap ({MAX_WAV_PEAK:.6f})"
        )

    f32 = arr.astype("<f4")
    f32_peak = float(np.max(np.abs(f32)))
    if f32_peak > MAX_WAV_PEAK * (1.0 + 1e-5):
        raise ValueError(
            f"WAV float32 peak {f32_peak:.6f} exceeds {MAX_LEVEL_DBFS:.1f} dBFS cap"
        )

    out_path = Path(path)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    raw = f32.tobytes()
    data_size = len(raw)
    riff_size = 36 + data_size
    fmt_chunk = struct.pack(
        "<4sIHHIIHH",
        b"fmt ",
        16,
        3,  # WAVE_FORMAT_IEEE_FLOAT
        1,
        sample_rate,
        sample_rate * 4,
        4,
        32,
    )
    header = struct.pack("<4sI4s", b"RIFF", riff_size, b"WAVE") + fmt_chunk + struct.pack(
        "<4sI", b"data", data_size
    )
    with out_path.open("wb") as f:
        f.write(header)
        f.write(raw)
    return out_path


def read_wav(path: Path | str) -> tuple[int, np.ndarray, dict[str, int]]:
    """Read a RIFF WAV file and return (sample_rate, float64 samples, format_info)."""
    wav_path = Path(path)
    data = wav_path.read_bytes()
    if len(data) < 12 or data[:4] != b"RIFF" or data[8:12] != b"WAVE":
        raise ValueError(f"Not a valid RIFF/WAVE file: {wav_path}")

    pos = 12
    fmt_info: dict[str, int] | None = None
    audio_bytes: bytes | None = None
    while pos + 8 <= len(data):
        chunk_id = data[pos : pos + 4]
        chunk_size = struct.unpack_from("<I", data, pos + 4)[0]
        payload = data[pos + 8 : pos + 8 + chunk_size]
        pos += 8 + chunk_size + (chunk_size & 1)
        if chunk_id == b"fmt " and len(payload) >= 16:
            audio_format, channels, sr, _, _, bits = struct.unpack_from("<HHIIHH", payload, 0)
            if audio_format == 0xFFFE and len(payload) >= 40:
                # Extensible format stores actual format tag in first 2 bytes of SubFormat GUID.
                audio_format = struct.unpack_from("<H", payload, 24)[0]
            fmt_info = {
                "audio_format": audio_format,
                "channels": channels,
                "sample_rate": sr,
                "bits_per_sample": bits,
            }
        elif chunk_id == b"data":
            audio_bytes = payload

    if fmt_info is None or audio_bytes is None:
        raise ValueError(f"Missing fmt or data chunk in WAV: {wav_path}")

    sr = fmt_info["sample_rate"]
    channels = fmt_info["channels"]
    fmt = fmt_info["audio_format"]
    bits = fmt_info["bits_per_sample"]

    if fmt == 3 and bits == 32:
        arr = np.frombuffer(audio_bytes, dtype="<f4").astype(np.float64)
    elif fmt == 1 and bits == 16:
        arr = np.frombuffer(audio_bytes, dtype="<i2").astype(np.float64) / 32768.0
    elif fmt == 1 and bits == 32:
        arr = np.frombuffer(audio_bytes, dtype="<i4").astype(np.float64) / 2147483648.0
    else:
        raise ValueError(f"Unsupported WAV format={fmt}, bits={bits} in {wav_path}")

    if channels > 1:
        frames = len(arr) // channels
        arr = arr[: frames * channels].reshape(frames, channels)
    return sr, arr, fmt_info


def validate_pulse_wav(path: Path | str) -> np.ndarray:
    """Load and validate a pulse WAV against the contract."""
    sr, arr, info = read_wav(path)
    if info["audio_format"] != 3 or info["bits_per_sample"] != 32:
        raise LabError(f"Pulse WAV must be 32-bit float: {path}")
    if info["channels"] != 1:
        raise LabError(f"Pulse WAV must be mono: {path}")
    if sr != SAMPLE_RATE:
        raise LabError(f"Pulse WAV must be {SAMPLE_RATE} Hz, got {sr}: {path}")
    if arr.size == 0:
        raise LabError(f"Pulse WAV is empty: {path}")
    peak = float(np.max(np.abs(arr)))
    if peak > MAX_WAV_PEAK * (1.0 + 1e-5):
        raise LabError(f"Pulse WAV exceeds {MAX_LEVEL_DBFS:.1f} dBFS cap: {path}")
    return arr


def make_pulse(freq_hz: float, duration_ms: int, level_dbfs: float, sample_rate: int = SAMPLE_RATE) -> np.ndarray:
    """Generate a raised-cosine windowed sine pulse that starts and ends at zero."""
    if duration_ms not in (10, 15, 20):
        raise ValueError(f"Pulse duration must be 10, 15, or 20 ms, got {duration_ms}")
    if freq_hz <= 0.0:
        raise ValueError(f"Frequency must be positive, got {freq_hz}")
    if level_dbfs > MAX_LEVEL_DBFS:
        raise ValueError(f"Level {level_dbfs} dBFS exceeds {MAX_LEVEL_DBFS} dBFS cap")

    n = int(round(duration_ms * 1e-3 * sample_rate))
    t = np.arange(n, dtype=np.float64) / sample_rate
    window = 0.5 * (1.0 - np.cos(2.0 * np.pi * np.arange(n, dtype=np.float64) / (n - 1)))
    wave = dbfs_to_peak(level_dbfs) * window * np.sin(2.0 * np.pi * freq_hz * t)
    wave[0] = 0.0
    wave[-1] = 0.0
    return wave


def make_sweep(
    f_start: float = SWEEP_MIN_HZ,
    f_end: float = SWEEP_MAX_HZ,
    rate_hz_s: float = SWEEP_RATE_HZ_S,
    level_dbfs: float = SWEEP_DEFAULT_LEVEL_DBFS,
    sample_rate: int = SAMPLE_RATE,
) -> tuple[np.ndarray, float]:
    """Generate a linear sine sweep starting and ending smoothly at zero."""
    if rate_hz_s <= 0.0 or rate_hz_s > SWEEP_RATE_HZ_S:
        raise ValueError(f"Sweep rate must be in (0, {SWEEP_RATE_HZ_S}] Hz/s, got {rate_hz_s}")
    if level_dbfs > MAX_LEVEL_DBFS:
        raise ValueError(f"Level {level_dbfs} dBFS exceeds {MAX_LEVEL_DBFS} dBFS cap")

    duration_s = abs(f_end - f_start) / rate_hz_s
    n = int(round(duration_s * sample_rate))
    t = np.arange(n, dtype=np.float64) / sample_rate
    slope = (f_end - f_start) / duration_s
    phase = 2.0 * np.pi * (f_start * t + 0.5 * slope * t * t)
    wave = dbfs_to_peak(level_dbfs) * np.sin(phase)

    fade_n = min(int(round(0.025 * sample_rate)), n // 4)
    if fade_n > 1:
        fade_in = 0.5 * (1.0 - np.cos(np.pi * np.arange(fade_n) / (fade_n - 1)))
        wave[:fade_n] *= fade_in
        wave[-fade_n:] *= fade_in[::-1]
    wave[0] = 0.0
    wave[-1] = 0.0
    return wave, duration_s


def make_pulse_train(
    pulse: np.ndarray,
    count: int = LADDER_PULSES_PER_STEP,
    spacing_s: float = LADDER_PULSE_SPACING_S,
    sample_rate: int = SAMPLE_RATE,
) -> np.ndarray:
    """Place count pulses spacing_s apart in a zero-padded mono buffer."""
    step_n = int(round(spacing_s * sample_rate))
    total_n = max(count * step_n, (count - 1) * step_n + len(pulse))
    buf = np.zeros(total_n, dtype=np.float64)
    for i in range(count):
        start = i * step_n
        buf[start : start + len(pulse)] = pulse
    return buf


def make_run_dir(name: str, runs_dir: Path = DEFAULT_RUNS_DIR) -> Path:
    """Create a unique, non-overwriting runs/<timestamp>-<name>/ directory."""
    runs_dir.mkdir(parents=True, exist_ok=True)
    stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
    candidate = runs_dir / f"{stamp}-{name}"
    idx = 1
    while True:
        try:
            candidate.mkdir(parents=False, exist_ok=False)
            return candidate
        except FileExistsError:
            candidate = runs_dir / f"{stamp}-{name}-{idx}"
            idx += 1


def write_json(path: Path, data: Any) -> None:
    """Write formatted JSON to disk."""
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


def run_player(
    wav_path: Path,
    log_path: Path,
    mode: str = "raw",
    mic_path: Path | None = None,
    player_exe: Path = DEFAULT_PLAYER_PATH,
) -> dict[str, Any]:
    """Invoke player.exe to play a WAV and return its parsed JSON log."""
    if not player_exe.exists():
        raise LabError(f"Player binary not found: {player_exe}")
    cmd = [
        str(player_exe),
        "play",
        "--mode",
        mode,
        "--wav",
        str(wav_path),
        "--log",
        str(log_path),
    ]
    if mic_path is not None:
        cmd.extend(["--mic", str(mic_path)])
    proc = subprocess.run(cmd, capture_output=True, text=True)
    if proc.returncode == 3:
        raise LabError("Speakers are muted (player exited with code 3). Unmute them and retry.")
    if proc.returncode != 0:
        detail = proc.stderr.strip() or proc.stdout.strip() or f"exit code {proc.returncode}"
        raise LabError(f"Player failed: {detail}")
    return json.loads(log_path.read_text(encoding="utf-8"))


# ---------------------------------------------------------------------------
# Phyphox HTTP client
# ---------------------------------------------------------------------------


def normalize_phone_url(url: str) -> str:
    """Normalize a phone base URL without trailing slash."""
    cleaned = url.strip().rstrip("/")
    if not cleaned:
        raise LabError("Phone URL cannot be empty.")
    if "://" not in cleaned:
        cleaned = f"http://{cleaned}"
    return cleaned


def _http_get_json(url: str, timeout: float = 5.0) -> Any:
    """Perform an HTTP GET request and decode the JSON body."""
    try:
        with urllib.request.urlopen(url, timeout=timeout) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except urllib.error.URLError as exc:
        raise LabError(
            f"Cannot reach phone at {url}: {exc.reason}. "
            "Make sure phyphox is open with Allow remote access enabled."
        ) from exc
    except TimeoutError as exc:
        raise LabError(f"Timed out talking to phone at {url}.") from exc
    except json.JSONDecodeError as exc:
        raise LabError(f"Invalid JSON from phone at {url}: {exc}") from exc


def find_accel_buffers(config: dict[str, Any]) -> dict[str, str]:
    """Extract x, y, z, and t buffer names from a phyphox /config payload."""
    declared_buffers = {
        b.get("name")
        for b in config.get("buffers", [])
        if isinstance(b, dict) and b.get("name")
    }
    inputs = config.get("inputs", [])
    if not isinstance(inputs, list):
        inputs = []

    for preferred_source in ("accelerometer", "linear_acceleration"):
        for inp in inputs:
            if not isinstance(inp, dict):
                continue
            source = inp.get("source") or inp.get("type") or inp.get("sensor")
            if source != preferred_source:
                continue
            outputs = inp.get("outputs")
            comp_map: dict[str, str] = {}
            if isinstance(outputs, list):
                for item in outputs:
                    if isinstance(item, dict):
                        for k, v in item.items():
                            if isinstance(k, str) and isinstance(v, str):
                                comp_map[k] = v
            elif isinstance(outputs, dict):
                for k, v in outputs.items():
                    if isinstance(k, str) and isinstance(v, str):
                        comp_map[k] = v

            if all(comp in comp_map and comp_map[comp] for comp in ("x", "y", "z", "t")):
                selected = {c: comp_map[c] for c in ("x", "y", "z", "t")}
                if declared_buffers and not all(buf in declared_buffers for buf in selected.values()):
                    missing = [b for b in selected.values() if b not in declared_buffers]
                    raise LabError(
                        f"Phyphox /config lists outputs missing from buffers: {', '.join(missing)}"
                    )
                selected["source"] = str(source)
                return selected

    title = config.get("title") or config.get("localTitle") or "unknown experiment"
    raise LabError(
        f"Missing acceleration buffers (x, y, z, t) in phyphox /config for '{title}'. "
        "Open an Acceleration experiment in phyphox."
    )


def phyphox_control(base_url: str, cmd: str, timeout: float = 5.0) -> None:
    """Send a /control command (start, stop, clear) to phyphox."""
    data = _http_get_json(f"{base_url}/control?cmd={urllib.parse.quote(cmd)}", timeout=timeout)
    if not isinstance(data, dict) or not data.get("result"):
        raise LabError(f"Phyphox rejected /control?cmd={cmd}: {data}")


def _extract_buffer_values(buf_obj: Any) -> list[float | None]:
    if not isinstance(buf_obj, dict):
        return []
    vals = buf_obj.get("buffer", [])
    return vals if isinstance(vals, list) else []


def record_phone_stream(
    base_url: str,
    stop_condition: Callable[[], bool],
    poll_hz: float = PHONE_POLL_HZ,
    on_started: Callable[[], None] | None = None,
) -> dict[str, Any]:
    """Record acceleration samples from phyphox until stop_condition() returns True."""
    base_url = normalize_phone_url(base_url)
    config = _http_get_json(f"{base_url}/config")
    buf_map = find_accel_buffers(config)
    xb, yb, zb, tb = buf_map["x"], buf_map["y"], buf_map["z"], buf_map["t"]

    phyphox_control(base_url, "clear")
    phyphox_control(base_url, "start")

    if on_started is not None:
        on_started()

    t_list: list[float] = []
    x_list: list[float] = []
    y_list: list[float] = []
    z_list: list[float] = []

    last_t: float | None = None
    session_id: str | None = None
    diffs: list[float] = []
    rtts: list[float] = []
    best_offset: float | None = None
    best_rtt: float | None = None

    poll_period = 1.0 / max(poll_hz, 0.5)

    def poll_once() -> None:
        nonlocal last_t, session_id, best_offset, best_rtt
        if last_t is None:
            query = f"{tb}=full&{xb}=full&{yb}=full&{zb}=full"
        else:
            thresh = f"{last_t:.9g}"
            q_ref = urllib.parse.quote(f"{thresh}|{tb}", safe="")
            q_t = urllib.parse.quote(thresh, safe="")
            query = f"{tb}={q_t}&{xb}={q_ref}&{yb}={q_ref}&{zb}={q_ref}"

        t0 = time.time()
        payload = _http_get_json(f"{base_url}/get?{query}")
        t_arrival = time.time()
        rtt = t_arrival - t0

        status = payload.get("status", {})
        cur_session = status.get("session")
        if cur_session is not None:
            if session_id is None:
                session_id = str(cur_session)
            elif str(cur_session) != session_id:
                raise LabError("Phyphox session changed during recording.")

        buffers = payload.get("buffer", {})
        ts = _extract_buffer_values(buffers.get(tb))
        xs = _extract_buffer_values(buffers.get(xb))
        ys = _extract_buffer_values(buffers.get(yb))
        zs = _extract_buffer_values(buffers.get(zb))

        n = min(len(ts), len(xs), len(ys), len(zs))
        newest_t: float | None = None
        for i in range(n):
            tv, xv, yv, zv = ts[i], xs[i], ys[i], zs[i]
            if tv is None or xv is None or yv is None or zv is None:
                continue
            tf, xf, yf, zf = float(tv), float(xv), float(yv), float(zv)
            if not (math.isfinite(tf) and math.isfinite(xf) and math.isfinite(yf) and math.isfinite(zf)):
                continue
            if last_t is not None and tf <= last_t:
                continue
            t_list.append(tf)
            x_list.append(xf)
            y_list.append(yf)
            z_list.append(zf)
            last_t = tf
            newest_t = tf

        if newest_t is not None:
            diff = t_arrival - newest_t
            diffs.append(diff)
            rtts.append(rtt)
            if best_offset is None or diff < best_offset:
                best_offset = diff
                best_rtt = rtt

    stopped = False
    try:
        while not stop_condition():
            loop_start = time.monotonic()
            poll_once()
            remaining = poll_period - (time.monotonic() - loop_start)
            if remaining > 0 and not stop_condition():
                time.sleep(remaining)
        poll_once()
        phyphox_control(base_url, "stop")
        stopped = True
        # Drain any samples buffered between the last poll and stop.
        poll_once()
    finally:
        if not stopped:
            try:
                phyphox_control(base_url, "stop")
            except LabError:
                pass

    if len(t_list) < 2:
        raise LabError("Too few valid acceleration samples received from phone.")

    t_arr = np.asarray(t_list, dtype=np.float64)
    x_arr = np.asarray(x_list, dtype=np.float64)
    y_arr = np.asarray(y_list, dtype=np.float64)
    z_arr = np.asarray(z_list, dtype=np.float64)

    dts = np.diff(t_arr)
    pos_dts = dts[dts > 0]
    if pos_dts.size == 0:
        raise LabError("Phone sensor timestamps did not advance.")
    dt_med = float(np.median(pos_dts))
    fs = 1.0 / dt_med

    assert best_offset is not None and best_rtt is not None
    unix_t = t_arr + best_offset
    uncertainty_s = float(max(best_rtt + dt_med, max(diffs) - best_offset if diffs else dt_med))

    return {
        "config": {
            "title": config.get("title"),
            "buffers": buf_map,
        },
        "t": t_arr,
        "unix_t": unix_t,
        "x": x_arr,
        "y": y_arr,
        "z": z_arr,
        "sample_rate_hz": fs,
        "max_direct_hz": DIRECT_RATE_FRACTION * fs,
        "dt_median_s": dt_med,
        "clock_mapping": {
            "offset_s": best_offset,
            "uncertainty_s": uncertainty_s,
            "min_diff_s": best_offset,
            "max_diff_s": float(max(diffs)),
            "best_rtt_s": best_rtt,
            "polls_with_data": len(diffs),
        },
    }


def record_phone_for_duration(
    base_url: str,
    duration_s: float,
    poll_hz: float = PHONE_POLL_HZ,
) -> dict[str, Any]:
    """Record phone samples for a fixed wall-clock duration."""
    deadline = [0.0]

    def set_deadline() -> None:
        deadline[0] = time.monotonic() + duration_s

    return record_phone_stream(
        base_url,
        stop_condition=lambda: time.monotonic() >= deadline[0],
        poll_hz=poll_hz,
        on_started=set_deadline,
    )


def save_phone_csv(path: Path, recording: dict[str, Any]) -> None:
    """Save raw phone samples as CSV."""
    with path.open("w", newline="", encoding="utf-8") as f:
        writer = csv.writer(f)
        writer.writerow(["sensor_t_s", "unix_t_s", "x_m_s2", "y_m_s2", "z_m_s2"])
        for t, ut, x, y, z in zip(
            recording["t"], recording["unix_t"], recording["x"], recording["y"], recording["z"]
        ):
            writer.writerow([f"{t:.9f}", f"{ut:.9f}", f"{x:.9g}", f"{y:.9g}", f"{z:.9g}"])


# ---------------------------------------------------------------------------
# Signal analysis
# ---------------------------------------------------------------------------


def folded_frequency(freq_hz: float, fs_hz: float) -> float:
    """Return drive frequency if <= fs/2, else its aliased/folded frequency in [0, fs/2]."""
    return float(abs(freq_hz - round(freq_hz / fs_hz) * fs_hz))


def is_band_usable(freq_hz: float, fs_hz: float) -> bool:
    """Return False when the target or folded tone falls too close to DC or Nyquist."""
    f_fold = folded_frequency(freq_hz, fs_hz)
    return f_fold >= MIN_FOLDED_HZ and abs(f_fold - fs_hz / 2.0) >= NYQUIST_GUARD_HZ


def band_rms_3axis(
    t: np.ndarray,
    x: np.ndarray,
    y: np.ndarray,
    z: np.ndarray,
    t_start: float,
    t_end: float,
    fs_hz: float,
    target_freq_hz: float,
    half_bw_hz: float = SWEEP_BAND_HALF_HZ,
) -> float | None:
    """Compute vector-sum RMS acceleration (m/s^2) in [target-bw, target+bw] after mean removal."""
    mask = (t >= t_start) & (t < t_end)
    if np.count_nonzero(mask) < 6:
        return None

    win_dur = t_end - t_start
    n_grid = max(8, int(round(win_dur * fs_hz)))
    t_grid = t_start + (np.arange(n_grid, dtype=np.float64) + 0.5) * (win_dur / n_grid)

    # Interpolate onto a uniform window grid so sensor timestamp jitter does not shift bins.
    t_sub = t[mask]
    if t_sub[-1] - t_sub[0] < 0.5 * win_dur:
        return None
    win = np.hanning(n_grid)
    win_norm = float(np.sum(win * win))
    if win_norm <= 0.0:
        return None

    freqs = np.fft.rfftfreq(n_grid, d=win_dur / n_grid)
    lo = max(1e-6, target_freq_hz - half_bw_hz)
    hi = min(fs_hz / 2.0 - 1e-6, target_freq_hz + half_bw_hz)
    bin_mask = (freqs >= lo) & (freqs <= hi)
    if not np.any(bin_mask):
        # Fallback to closest interior bin if window is very short.
        interior = np.where((freqs > 0.0) & (freqs < fs_hz / 2.0))[0]
        if interior.size == 0:
            return None
        nearest = interior[int(np.argmin(np.abs(freqs[interior] - target_freq_hz)))]
        bin_mask = np.zeros_like(freqs, dtype=bool)
        bin_mask[nearest] = True

    total_energy = 0.0
    for axis in (x[mask], y[mask], z[mask]):
        uniform = np.interp(t_grid, t_sub, axis)
        centered = uniform - np.mean(uniform)
        spec = np.fft.rfft(centered * win)
        power = (np.abs(spec) ** 2) / (n_grid * win_norm)
        # Double non-DC, non-Nyquist bins to conserve real-signal variance (Parseval).
        scale = np.full_like(power, 2.0)
        scale[0] = 1.0
        if n_grid % 2 == 0:
            scale[-1] = 1.0
        power *= scale
        total_energy += float(np.sum(power[bin_mask]))

    return float(math.sqrt(max(0.0, total_energy)))


def analyze_sweep(
    silence_rec: dict[str, Any],
    sweep1_rec: dict[str, Any],
    sweep2_rec: dict[str, Any],
    sweep1_start_unix: float,
    sweep2_start_unix: float,
    f_start: float = SWEEP_MIN_HZ,
    f_end: float = SWEEP_MAX_HZ,
    rate_hz_s: float = SWEEP_RATE_HZ_S,
    win_s: float = SWEEP_WIN_S,
    step_s: float = SWEEP_STEP_S,
) -> dict[str, Any]:
    """Analyze silence and two sweeps in short windows, handling direct and folded bands."""
    fs = float(
        np.median(
            [
                silence_rec["sample_rate_hz"],
                sweep1_rec["sample_rate_hz"],
                sweep2_rec["sample_rate_hz"],
            ]
        )
    )
    max_direct = DIRECT_RATE_FRACTION * fs
    duration_s = abs(f_end - f_start) / rate_hz_s
    slope = (f_end - f_start) / duration_s

    sil_t = silence_rec["unix_t"] - float(silence_rec["unix_t"][0])
    sw1_t = sweep1_rec["unix_t"] - sweep1_start_unix
    sw2_t = sweep2_rec["unix_t"] - sweep2_start_unix

    rows: list[dict[str, Any]] = []
    t_cur = 0.0
    while t_cur + win_s <= duration_s + 1e-9:
        t_end = t_cur + win_s
        t_mid = 0.5 * (t_cur + t_end)
        f_drive = f_start + slope * t_mid
        f_fold = folded_frequency(f_drive, fs)
        direct = f_drive <= max_direct
        usable = is_band_usable(f_drive, fs)

        if usable:
            sil_amp = band_rms_3axis(
                sil_t, silence_rec["x"], silence_rec["y"], silence_rec["z"],
                t_cur, t_end, fs, f_fold,
            )
            sw1_amp = band_rms_3axis(
                sw1_t, sweep1_rec["x"], sweep1_rec["y"], sweep1_rec["z"],
                t_cur, t_end, fs, f_fold,
            )
            sw2_amp = band_rms_3axis(
                sw2_t, sweep2_rec["x"], sweep2_rec["y"], sweep2_rec["z"],
                t_cur, t_end, fs, f_fold,
            )
        else:
            sil_amp = sw1_amp = sw2_amp = None

        if sil_amp is not None and sw1_amp is not None and sw2_amp is not None:
            eps = 1e-12
            r1 = sw1_amp / max(sil_amp, eps)
            r2 = sw2_amp / max(sil_amp, eps)
            detected = (r1 > SWEEP_DETECTION_RATIO) and (r2 > SWEEP_DETECTION_RATIO)
        else:
            r1 = r2 = None
            detected = False

        rows.append(
            {
                "t_start_s": t_cur,
                "t_end_s": t_end,
                "freq_hz": f_drive,
                "f_fold_hz": f_fold,
                "direct_measurable": direct,
                "usable": usable,
                "silence_rms": sil_amp,
                "sweep1_rms": sw1_amp,
                "sweep2_rms": sw2_amp,
                "ratio1": r1,
                "ratio2": r2,
                "detected": detected,
                "folded_detection": bool(detected and not direct),
            }
        )
        t_cur += step_s

    direct_detected = [r["freq_hz"] for r in rows if r["detected"] and r["direct_measurable"]]
    folded_detected = [r["freq_hz"] for r in rows if r["folded_detection"]]
    return {
        "sample_rate_hz": fs,
        "max_direct_hz": max_direct,
        "direct_measurable_count": sum(1 for r in rows if r["direct_measurable"]),
        "direct_detected_hz": direct_detected,
        "folded_detected_hz": folded_detected,
        "rows": rows,
    }


def save_sweep_csv(path: Path, analysis: dict[str, Any]) -> None:
    """Save sweep window analysis table to CSV."""
    cols = [
        "freq_hz",
        "f_fold_hz",
        "direct_measurable",
        "usable",
        "silence_rms",
        "sweep1_rms",
        "sweep2_rms",
        "ratio1",
        "ratio2",
        "detected",
        "folded_detection",
    ]
    with path.open("w", newline="", encoding="utf-8") as f:
        writer = csv.writer(f)
        writer.writerow(cols)
        for row in analysis["rows"]:
            writer.writerow([row[c] if row[c] is not None else "" for c in cols])


def plot_sweep(path: Path, analysis: dict[str, Any]) -> None:
    """Plot sweep1, sweep2, and silence vibration against frequency on a log y-axis."""
    fs = analysis["sample_rate_hz"]
    max_direct = analysis["max_direct_hz"]
    rows = analysis["rows"]

    fig, ax = plt.subplots(figsize=(9, 5))
    ax.set_yscale("log")

    if max_direct < SWEEP_MAX_HZ:
        shade_lo = max(SWEEP_MIN_HZ, max_direct)
        ax.axvspan(
            shade_lo,
            SWEEP_MAX_HZ,
            color="#e5e5e5",
            alpha=0.75,
            zorder=0,
            label=f"Cannot measure directly (> {max_direct:.1f} Hz)",
        )
        if max_direct >= SWEEP_MIN_HZ:
            ax.axvline(max_direct, color="#666666", linestyle="--", linewidth=1.0)

    direct_rows = [
        r for r in rows if r["direct_measurable"] and r["usable"] and r["silence_rms"] is not None
    ]
    if direct_rows:
        f_d = [r["freq_hz"] for r in direct_rows]
        ax.plot(f_d, [max(r["silence_rms"], 1e-7) for r in direct_rows], color="#777777", lw=1.4, label="Silence")
        ax.plot(f_d, [max(r["sweep1_rms"], 1e-7) for r in direct_rows], color="#1f77b4", lw=1.6, label="Sweep 1")
        ax.plot(f_d, [max(r["sweep2_rms"], 1e-7) for r in direct_rows], color="#d62728", lw=1.6, label="Sweep 2")

        det_d = [r for r in direct_rows if r["detected"]]
        if det_d:
            ax.plot(
                [r["freq_hz"] for r in det_d],
                [max(0.5 * (r["sweep1_rms"] + r["sweep2_rms"]), 1e-7) for r in det_d],
                "o",
                color="#111111",
                markersize=5,
                label="Moved (> 3x silence, both)",
            )

    folded_rows = [
        r for r in rows if (not r["direct_measurable"]) and r["usable"] and r["silence_rms"] is not None
    ]
    if folded_rows:
        f_u = [r["freq_hz"] for r in folded_rows]
        ax.plot(
            f_u,
            [max(r["silence_rms"], 1e-7) for r in folded_rows],
            linestyle="none",
            marker="^",
            markersize=4,
            markerfacecolor="none",
            color="#888888",
            alpha=0.65,
            label="Silence (folded band)",
        )
        ax.plot(
            f_u,
            [max(r["sweep1_rms"], 1e-7) for r in folded_rows],
            linestyle="none",
            marker="o",
            markersize=4.5,
            markerfacecolor="none",
            color="#1f77b4",
            alpha=0.65,
            label="Sweep 1 (folded, size unknown)",
        )
        ax.plot(
            f_u,
            [max(r["sweep2_rms"], 1e-7) for r in folded_rows],
            linestyle="none",
            marker="s",
            markersize=4.5,
            markerfacecolor="none",
            color="#d62728",
            alpha=0.65,
            label="Sweep 2 (folded, size unknown)",
        )

        det_f = [r for r in folded_rows if r["folded_detection"]]
        if det_f:
            ax.plot(
                [r["freq_hz"] for r in det_f],
                [max(0.5 * (r["sweep1_rms"] + r["sweep2_rms"]), 1e-7) for r in det_f],
                linestyle="none",
                marker="o",
                markersize=8,
                markerfacecolor="none",
                markeredgewidth=1.8,
                color="#111111",
                label="Folded detection (> 3x silence, both)",
            )

    ax.set_xlim(SWEEP_MIN_HZ - 5.0, SWEEP_MAX_HZ + 5.0)
    ax.set_xlabel("Drive frequency (Hz)")
    ax.set_ylabel("Vibration RMS (m/s^2)")
    ax.set_title(f"Phone rate: {fs:.1f} Hz | Max direct frequency: {max_direct:.1f} Hz")
    ax.grid(True, which="both", alpha=0.3)
    ax.legend(loc="best", fontsize=8)
    fig.tight_layout()
    fig.savefig(path, dpi=150)
    plt.close(fig)


# ---------------------------------------------------------------------------
# Microphone broadband rattle check (ladder)
# ---------------------------------------------------------------------------


def mic_broadband_energy(
    mic_wav_path: Path,
    pulse_freq_hz: float,
    pulse_duration_ms: int,
) -> float | None:
    """Measure mic energy outside DC and the first harmonics of pulse_freq_hz."""
    if not mic_wav_path.exists():
        return None
    sr, samples, _ = read_wav(mic_wav_path)
    if samples.ndim > 1:
        samples = samples[:, 0]
    if samples.size < 64:
        return None

    # Trim the 300 ms pre/post margins added by player when recording is long enough.
    margin = int(round(0.300 * sr))
    if samples.size > 2 * margin + sr // 4:
        samples = samples[margin:-margin]

    n = samples.size
    win = np.hanning(n)
    win_norm = float(np.sum(win * win))
    if win_norm <= 0.0:
        return None

    centered = samples - np.mean(samples)
    spec = np.fft.rfft(centered * win)
    power = (np.abs(spec) ** 2) / (n * win_norm)
    scale = np.full_like(power, 2.0)
    scale[0] = 1.0
    if n % 2 == 0:
        scale[-1] = 1.0
    power *= scale

    freqs = np.fft.rfftfreq(n, d=1.0 / sr)
    bw = max(50.0, 1.5 / (pulse_duration_ms * 1e-3))
    keep = freqs > MIC_DC_CUTOFF_HZ
    for k in range(1, MIC_HARMONIC_COUNT + 1):
        center = k * pulse_freq_hz
        keep &= (freqs < center - bw) | (freqs > center + bw)

    if not np.any(keep):
        return None
    return float(np.sum(power[keep]))


# ---------------------------------------------------------------------------
# Statistics
# ---------------------------------------------------------------------------


def exact_binomial_p_value(successes: int, trials: int, p: float = 0.5) -> float:
    """Exact one-sided binomial test P(X >= successes) under null p."""
    if trials <= 0 or successes < 0 or successes > trials:
        raise ValueError(f"Invalid binomial parameters: successes={successes}, trials={trials}")
    if successes == 0:
        return 1.0
    if p == 0.5:
        total = sum(math.comb(trials, k) for k in range(successes, trials + 1))
        return total / (2 ** trials)
    return float(
        sum(
            math.comb(trials, k) * (p ** k) * ((1.0 - p) ** (trials - k))
            for k in range(successes, trials + 1)
        )
    )


def holm_correction(p_values: list[float]) -> list[float]:
    """Return Holm-Bonferroni adjusted p-values in the original order."""
    m = len(p_values)
    if m == 0:
        return []
    indexed = sorted(enumerate(p_values), key=lambda pair: pair[1])
    adjusted = [0.0] * m
    running_max = 0.0
    for rank, (orig_idx, p_val) in enumerate(indexed):
        cand = (m - rank) * p_val
        running_max = max(running_max, cand)
        adjusted[orig_idx] = min(1.0, running_max)
    return adjusted


# ---------------------------------------------------------------------------
# Commands
# ---------------------------------------------------------------------------


def cmd_phone(
    url: str,
    duration_s: float = PHONE_DEFAULT_DURATION_S,
    poll_hz: float = PHONE_POLL_HZ,
    runs_dir: Path = DEFAULT_RUNS_DIR,
) -> Path:
    """Check phone connectivity and measure its actual sampling rate."""
    rec = record_phone_for_duration(url, duration_s=duration_s, poll_hz=poll_hz)
    run_dir = make_run_dir("phone", runs_dir)
    save_phone_csv(run_dir / "phone.csv", rec)

    fs = rec["sample_rate_hz"]
    max_direct = rec["max_direct_hz"]
    note = (
        f"Phone rate is {fs:.1f} Hz (limit {max_direct:.1f} Hz), so none of the 80 to 400 Hz sweep can be measured directly."
        if max_direct < SWEEP_MIN_HZ
        else f"Phone rate is {fs:.1f} Hz; direct measurements work up to {max_direct:.1f} Hz."
    )
    meta = {
        "command": "phone",
        "url": normalize_phone_url(url),
        "sample_rate_hz": fs,
        "max_direct_hz": max_direct,
        "sample_count": int(len(rec["t"])),
        "duration_s": float(rec["t"][-1] - rec["t"][0]),
        "clock_mapping": rec["clock_mapping"],
        "config": rec["config"],
        "note": note,
    }
    write_json(run_dir / "run.json", meta)

    print(f"Phone rate: {fs:.2f} Hz ({len(rec['t'])} samples)")
    print(f"Highest directly measurable frequency: {max_direct:.1f} Hz")
    print(
        f"Clock offset: {rec['clock_mapping']['offset_s']:.4f} s "
        f"(uncertainty <= {rec['clock_mapping']['uncertainty_s']*1000:.1f} ms)"
    )
    print(note)
    print(f"Saved: {run_dir}")
    return run_dir


def cmd_sweep(
    url: str,
    level_dbfs: float = SWEEP_DEFAULT_LEVEL_DBFS,
    mode: str = "raw",
    f_start: float = SWEEP_MIN_HZ,
    f_end: float = SWEEP_MAX_HZ,
    rate_hz_s: float = SWEEP_RATE_HZ_S,
    poll_hz: float = PHONE_POLL_HZ,
    runs_dir: Path = DEFAULT_RUNS_DIR,
    player_fn: Callable[..., dict[str, Any]] = run_player,
) -> Path:
    """Record silence, then play and record two 80 to 400 Hz sweeps, and plot."""
    if level_dbfs > MAX_LEVEL_DBFS:
        raise LabError(f"Level {level_dbfs} dBFS exceeds {MAX_LEVEL_DBFS} dBFS cap.")

    run_dir = make_run_dir("sweep", runs_dir)
    sweep_wave, sweep_dur = make_sweep(
        f_start=f_start, f_end=f_end, rate_hz_s=rate_hz_s, level_dbfs=level_dbfs
    )
    sweep_wav = write_wav(run_dir / "sweep.wav", sweep_wave)

    print(f"Recording silence ({sweep_dur:.1f} s)...")
    sil_rec = record_phone_for_duration(url, duration_s=sweep_dur, poll_hz=poll_hz)
    save_phone_csv(run_dir / "silence_phone.csv", sil_rec)

    sweep_recs: list[dict[str, Any]] = []
    player_logs: list[dict[str, Any]] = []

    for idx in (1, 2):
        print(f"Playing and recording sweep {idx} at {level_dbfs:.1f} dBFS...")
        done_flag = [False]
        holder: dict[str, Any] = {}

        def play_after_start() -> None:
            try:
                holder["log"] = player_fn(
                    sweep_wav,
                    run_dir / f"sweep{idx}_player.json",
                    mode=mode,
                    mic_path=run_dir / f"sweep{idx}_mic.wav",
                )
            except Exception as exc:  # propagate error after phone stops
                holder["error"] = exc
            finally:
                done_flag[0] = True

        # Wait briefly in background thread so phone captures full sweep plus tail.
        worker = threading.Thread(target=play_after_start, daemon=True)
        started = [False]

        def on_phone_started() -> None:
            if not started[0]:
                started[0] = True
                worker.start()

        rec = record_phone_stream(
            url,
            stop_condition=lambda: done_flag[0],
            poll_hz=poll_hz,
            on_started=on_phone_started,
        )
        worker.join()
        if "error" in holder:
            raise holder["error"]

        save_phone_csv(run_dir / f"sweep{idx}_phone.csv", rec)
        sweep_recs.append(rec)
        player_logs.append(holder["log"])

    analysis = analyze_sweep(
        sil_rec,
        sweep_recs[0],
        sweep_recs[1],
        float(player_logs[0]["first_sample_unix"]),
        float(player_logs[1]["first_sample_unix"]),
        f_start=f_start,
        f_end=f_end,
        rate_hz_s=rate_hz_s,
    )
    save_sweep_csv(run_dir / "sweep_analysis.csv", analysis)
    plot_sweep(run_dir / "sweep.png", analysis)

    fs = analysis["sample_rate_hz"]
    max_direct = analysis["max_direct_hz"]
    note = (
        f"Phone rate is {fs:.1f} Hz (limit {max_direct:.1f} Hz), so none of the 80 to 400 Hz sweep can be measured directly."
        if max_direct < SWEEP_MIN_HZ
        else (
            f"Phone rate is {fs:.1f} Hz; frequencies above {max_direct:.1f} Hz could not be measured directly."
            if max_direct < SWEEP_MAX_HZ
            else f"Phone rate is {fs:.1f} Hz; full 80 to 400 Hz sweep was measured directly."
        )
    )

    meta = {
        "command": "sweep",
        "url": normalize_phone_url(url),
        "level_dbfs": level_dbfs,
        "mode": mode,
        "rate_hz_s": rate_hz_s,
        "sample_rate_hz": fs,
        "max_direct_hz": max_direct,
        "direct_detected_hz": analysis["direct_detected_hz"],
        "folded_detected_hz": analysis["folded_detected_hz"],
        "note": note,
        "clock_mappings": {
            "silence": sil_rec["clock_mapping"],
            "sweep1": sweep_recs[0]["clock_mapping"],
            "sweep2": sweep_recs[1]["clock_mapping"],
        },
        "player_logs": player_logs,
    }
    write_json(run_dir / "run.json", meta)

    print(note)
    print(f"Direct detections: {len(analysis['direct_detected_hz'])}")
    print(f"Folded detections: {len(analysis['folded_detected_hz'])}")
    print(f"Saved: {run_dir}")
    return run_dir


def read_single_key() -> str:
    """Read a single keypress on Windows using msvcrt."""
    ch = msvcrt.getwch()
    if ch in ("\x00", "\xe0"):
        msvcrt.getwch()
        return ""
    return ch


def cmd_ladder(
    url: str | None,
    freq_hz: float,
    duration_ms: int = 15,
    mode: str = "raw",
    start_level_dbfs: float = LADDER_START_DBFS,
    spacing_s: float = LADDER_PULSE_SPACING_S,
    baseline_s: float = LADDER_SILENCE_BASELINE_S,
    poll_hz: float = PHONE_POLL_HZ,
    runs_dir: Path = DEFAULT_RUNS_DIR,
    player_fn: Callable[..., dict[str, Any]] = run_player,
    key_fn: Callable[[], str] = read_single_key,
) -> Path:
    """Step pulse level up by 3 dB until rattle, mic broadband noise, or < 1 dB movement gain."""
    if start_level_dbfs > MAX_LEVEL_DBFS:
        raise LabError(f"Start level {start_level_dbfs} dBFS exceeds {MAX_LEVEL_DBFS} dBFS cap.")

    run_dir = make_run_dir("ladder", runs_dir)

    fs = max_direct = None
    can_measure_f = False
    if url is not None:
        print("Measuring phone rate and noise baseline...")
        baseline_rec = record_phone_for_duration(url, duration_s=baseline_s, poll_hz=poll_hz)
        save_phone_csv(run_dir / "baseline_phone.csv", baseline_rec)
        fs = baseline_rec["sample_rate_hz"]
        max_direct = baseline_rec["max_direct_hz"]
        can_measure_f = (freq_hz <= max_direct) and is_band_usable(freq_hz, fs)
    if url is None:
        print("Movement check is off: no phone.")
    elif not can_measure_f:
        print(
            f"Movement check is off: phone rate {fs:.1f} Hz cannot measure {freq_hz:.1f} Hz directly "
            f"(limit {max_direct:.1f} Hz)."
        )
    else:
        print(f"Movement check is on at {freq_hz:.1f} Hz (phone rate {fs:.1f} Hz).")

    band_half = min(10.0, max(3.0, 0.5 * (freq_hz - MIN_FOLDED_HZ)))
    base_amp = None
    if can_measure_f:
        t0 = float(baseline_rec["unix_t"][0])
        base_amp = band_rms_3axis(
            baseline_rec["unix_t"] - t0,
            baseline_rec["x"],
            baseline_rec["y"],
            baseline_rec["z"],
            0.0,
            float(baseline_rec["unix_t"][-1] - t0),
            fs,
            freq_hz,
            half_bw_hz=band_half,
        )

    steps: list[dict[str, Any]] = []
    stop_reason = "reached_cap"
    prev_amp: float | None = None
    prev_mic_bb: float | None = None
    mic_check_ever_active = False

    level = start_level_dbfs
    step_idx = 0
    while level <= MAX_LEVEL_DBFS + 1e-9:
        pulse = make_pulse(freq_hz, duration_ms, level)
        train = make_pulse_train(pulse, count=LADDER_PULSES_PER_STEP, spacing_s=spacing_s)
        wav_path = write_wav(run_dir / f"step_{step_idx:02d}_{level:.1f}dbfs.wav", train)
        log_path = run_dir / f"step_{step_idx:02d}_player.json"
        mic_path = run_dir / f"step_{step_idx:02d}_mic.wav"

        print(f"Step {step_idx + 1}: playing {level:.1f} dBFS...")
        if url is None:
            player_log = player_fn(wav_path, log_path, mode=mode, mic_path=mic_path)
        else:
            done_flag = [False]
            holder: dict[str, Any] = {}

            def run_step_player() -> None:
                try:
                    holder["log"] = player_fn(wav_path, log_path, mode=mode, mic_path=mic_path)
                except Exception as exc:
                    holder["error"] = exc
                finally:
                    done_flag[0] = True

            worker = threading.Thread(target=run_step_player, daemon=True)
            started = [False]

            def on_started() -> None:
                if not started[0]:
                    started[0] = True
                    worker.start()

            rec = record_phone_stream(
                url,
                stop_condition=lambda: done_flag[0],
                poll_hz=poll_hz,
                on_started=on_started,
            )
            worker.join()
            if "error" in holder:
                raise holder["error"]
            player_log = holder["log"]
            save_phone_csv(run_dir / f"step_{step_idx:02d}_phone.csv", rec)

        amp = None
        gain_db = None
        if can_measure_f:
            t_start_unix = float(player_log["first_sample_unix"])
            t_rel = rec["unix_t"] - t_start_unix
            play_dur = len(train) / SAMPLE_RATE
            amp = band_rms_3axis(
                t_rel,
                rec["x"],
                rec["y"],
                rec["z"],
                0.0,
                play_dur,
                fs,
                freq_hz,
                half_bw_hz=band_half,
            )
            if amp is not None and prev_amp is not None and prev_amp > 0.0:
                gain_db = float(20.0 * math.log10(max(amp, 1e-12) / max(prev_amp, 1e-12)))

        mic_bb = mic_broadband_energy(mic_path, freq_hz, duration_ms)
        mic_jump_db = None
        if mic_bb is None:
            print("Mic check is off (no microphone file).")
        else:
            mic_check_ever_active = True
            if prev_mic_bb is not None and prev_mic_bb > 0.0:
                mic_jump_db = float(10.0 * math.log10(max(mic_bb, 1e-18) / max(prev_mic_bb, 1e-18)))

        step_info: dict[str, Any] = {
            "step": step_idx + 1,
            "level_dbfs": level,
            "vibration_rms": amp,
            "movement_gain_db": gain_db,
            "mic_broadband_energy": mic_bb,
            "mic_jump_db": mic_jump_db,
            "player_log": player_log,
        }
        steps.append(step_info)

        if (
            mic_jump_db is not None
            and mic_jump_db > LADDER_STEP_DB + MIC_BROADBAND_EXCESS_DB
        ):
            stop_reason = "mic_broadband_noise"
            print(
                f"Stopping: microphone broadband noise jumped {mic_jump_db:.1f} dB "
                f"(limit {LADDER_STEP_DB + MIC_BROADBAND_EXCESS_DB:.1f} dB)."
            )
            break

        if (
            can_measure_f
            and gain_db is not None
            and prev_amp is not None
            and (base_amp is None or prev_amp > 2.0 * base_amp)
            and gain_db < LADDER_MIN_MOVEMENT_GAIN_DB
        ):
            stop_reason = "movement_saturated"
            print(
                f"Stopping: step added {gain_db:.2f} dB of movement "
                f"(below {LADDER_MIN_MOVEMENT_GAIN_DB:.1f} dB)."
            )
            break

        if level + LADDER_STEP_DB > MAX_LEVEL_DBFS + 1e-9:
            stop_reason = "reached_cap"
            break

        print("Press r = rattle (stop), q = quit, or any other key for next step.")
        key = key_fn().lower()
        if key == "r":
            stop_reason = "rattle_key"
            break
        if key == "q":
            stop_reason = "quit_key"
            break

        prev_amp = amp
        if mic_bb is not None:
            prev_mic_bb = mic_bb
        level += LADDER_STEP_DB
        step_idx += 1

    meta = {
        "command": "ladder",
        "url": normalize_phone_url(url) if url else None,
        "freq_hz": freq_hz,
        "duration_ms": duration_ms,
        "mode": mode,
        "sample_rate_hz": fs,
        "max_direct_hz": max_direct,
        "movement_check_on": can_measure_f,
        "mic_check_on": mic_check_ever_active,
        "mic_rule": {
            "harmonic_count": MIC_HARMONIC_COUNT,
            "dc_cutoff_hz": MIC_DC_CUTOFF_HZ,
            "max_step_jump_db": LADDER_STEP_DB + MIC_BROADBAND_EXCESS_DB,
        },
        "stop_reason": stop_reason,
        "steps": steps,
    }
    write_json(run_dir / "run.json", meta)
    print(f"Ladder finished ({stop_reason}). Saved: {run_dir}")
    return run_dir


def _build_blind_intervals(pulse: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    """Build equal-length pulse (3 repeats) and silence interval arrays."""
    pad_n = int(round(BLIND_PAD_S * SAMPLE_RATE))
    spacing_n = int(round(BLIND_REPEAT_SPACING_S * SAMPLE_RATE))
    tail_start = pad_n + (BLIND_REPEAT_COUNT - 1) * spacing_n + len(pulse)
    total_n = tail_start + pad_n
    pulse_buf = np.zeros(total_n, dtype=np.float64)
    for k in range(BLIND_REPEAT_COUNT):
        pos = pad_n + k * spacing_n
        pulse_buf[pos : pos + len(pulse)] = pulse
    silence_buf = np.zeros(total_n, dtype=np.float64)
    return pulse_buf, silence_buf


def _default_confirm(prompt: str) -> bool:
    ans = input(prompt).strip().lower()
    return ans in ("y", "yes")


def _default_choice_input(prompt: str) -> str:
    return input(prompt).strip().lower()


def cmd_blind(
    pulse_file: Path,
    trials: int = BLIND_MIN_TRIALS,
    pass_score: int = 15,
    control: bool = False,
    mode: str = "raw",
    runs_dir: Path = DEFAULT_RUNS_DIR,
    player_fn: Callable[..., dict[str, Any]] = run_player,
    confirm_fn: Callable[[str], bool] = _default_confirm,
    input_fn: Callable[[str], str] = _default_choice_input,
) -> Path:
    """Run a 2-interval forced-choice blind test with hidden key commitment."""
    if trials < BLIND_MIN_TRIALS:
        raise LabError(f"Minimum {BLIND_MIN_TRIALS} trials required, got {trials}.")
    if pass_score < 1 or pass_score > trials:
        raise LabError(f"Pass score must be between 1 and {trials}, got {pass_score}.")

    pulse = validate_pulse_wav(pulse_file)
    pulse_buf, silence_buf = _build_blind_intervals(pulse)

    checklist = [
        "Masking noise playing in earbuds from another device? (y/n): ",
        (
            "Finger lifted off the touchpad? (y/n): "
            if control
            else "Finger resting on the touchpad? (y/n): "
        ),
    ]
    for item in checklist:
        if not confirm_fn(item):
            raise LabError("Checklist not confirmed. Aborting before trial 1.")

    run_name = "blind-control" if control else "blind"
    run_dir = make_run_dir(run_name, runs_dir)

    answers = [secrets.choice((1, 2)) for _ in range(trials)]
    salt = secrets.token_hex(16)
    key_str = "".join(str(a) for a in answers)
    commitment = hashlib.sha256(f"{salt}:{key_str}".encode("utf-8")).hexdigest()

    # Save only public metadata before the end so nothing in the run folder leaks answers.
    public_meta: dict[str, Any] = {
        "command": "blind",
        "status": "in_progress",
        "pulse_file": str(pulse_file),
        "trials": trials,
        "pass_score": pass_score,
        "control": control,
        "mode": mode,
        "commitment_sha256": commitment,
    }
    write_json(run_dir / "run.json", public_meta)

    # The salt stays hidden too. With it, trying all 2^20 keys would reveal the answers.
    print(f"Key commitment (SHA-256): {commitment}")

    scratch_wav = run_dir / "_interval.wav"
    scratch_log = run_dir / "_player.json"
    responses: list[int] = []
    replays: list[int] = []
    player_logs: list[dict[str, Any]] = []

    def play_interval(label: int, has_pulse: bool) -> dict[str, Any]:
        print(f"Interval {label}", flush=True)
        write_wav(scratch_wav, pulse_buf if has_pulse else silence_buf)
        try:
            log = player_fn(scratch_wav, scratch_log, mode=mode)
        finally:
            if scratch_wav.exists():
                scratch_wav.unlink()
            if scratch_log.exists():
                scratch_log.unlink()
        return log

    for idx in range(trials):
        target = answers[idx]
        trial_replays = 0
        while True:
            l1 = play_interval(1, target == 1)
            l2 = play_interval(2, target == 2)
            player_logs.append({"trial": idx + 1, "replay": trial_replays, "interval1": l1, "interval2": l2})

            while True:
                choice = input_fn(
                    f"Trial {idx + 1}/{trials} - Which interval had the pulse? (1, 2, p=replay, q=quit): "
                )
                if choice in ("1", "2", "p", "q"):
                    break
                print("Enter 1, 2, p, or q.")

            if choice == "p":
                trial_replays += 1
                continue
            if choice == "q":
                incomplete_meta = dict(public_meta)
                incomplete_meta.update(
                    {
                        "status": "incomplete",
                        "completed_trials": len(responses),
                        "replays": replays,
                    }
                )
                write_json(run_dir / "run.json", incomplete_meta)
                print(f"Stopped early after {len(responses)} trials. Saved as incomplete.")
                return run_dir

            responses.append(int(choice))
            replays.append(trial_replays)
            break

    score = sum(1 for a, r in zip(answers, responses) if a == r)
    p_value = exact_binomial_p_value(score, trials, p=0.5)
    passed = score >= pass_score

    # Copy pulse WAV only after all trials finish so the folder stays clean during the run.
    write_wav(run_dir / "pulse.wav", pulse)
    write_json(run_dir / "player_logs.json", player_logs)
    final_meta = dict(public_meta)
    final_meta.update(
        {
            "status": "complete",
            "answers": answers,
            "responses": responses,
            "replays": replays,
            "total_replays": sum(replays),
            "key": key_str,
            "salt": salt,
            "score": score,
            "passed": passed,
            "p_value": p_value,
        }
    )
    write_json(run_dir / "run.json", final_meta)

    verdict = "PASS" if passed else "FAIL"
    print(f"Result: {score}/{trials} ({verdict}), guessing p-value = {p_value:.4f}")
    print(f"Key: {key_str}  Salt: {salt}  SHA-256: {commitment}")
    return run_dir


def cmd_report(run_paths: list[Path], out_path: Path | None = None) -> Path:
    """Combine phone, sweep, ladder, and blind runs into a single Markdown report."""
    runs: list[tuple[Path, dict[str, Any]]] = []
    for raw_p in run_paths:
        p = Path(raw_p)
        json_p = p if p.is_file() else p / "run.json"
        if not json_p.exists():
            raise LabError(f"Missing run.json in {p}")
        runs.append((json_p.parent, json.loads(json_p.read_text(encoding="utf-8"))))

    target_out = out_path if out_path is not None else BASE_DIR / "report.md"
    lines: list[str] = ["# Speaker Haptics Report", ""]

    rates = [
        (meta["sample_rate_hz"], meta["max_direct_hz"])
        for _, meta in runs
        if meta.get("sample_rate_hz") and meta.get("max_direct_hz")
    ]
    if rates:
        fs, max_direct = rates[-1]
        lines.append("## Phone Sampling Rate")
        lines.append("")
        if max_direct < SWEEP_MIN_HZ:
            lines.append(
                f"The phone samples at {fs:.1f} Hz (limit {max_direct:.1f} Hz), so none of the 80 to 400 Hz sweep can be measured directly."
            )
        elif max_direct < SWEEP_MAX_HZ:
            lines.append(
                f"The phone samples at {fs:.1f} Hz; frequencies above {max_direct:.1f} Hz to 400 Hz could not be measured directly."
            )
        else:
            lines.append(
                f"The phone samples at {fs:.1f} Hz; the full 80 to 400 Hz sweep could be measured directly."
            )
        lines.append("")

    sweeps = [(d, m) for d, m in runs if m.get("command") == "sweep"]
    for d, m in sweeps:
        lines.append("## Sweep")
        lines.append("")
        lines.append(m.get("note", ""))
        png_path = d / "sweep.png"
        if png_path.exists():
            lines.append(f"![Sweep plot]({png_path.resolve().as_posix()})")
        direct_det = m.get("direct_detected_hz", [])
        folded_det = m.get("folded_detected_hz", [])
        lines.append(
            f"- Direct detections (> 3x silence in both sweeps): "
            + (", ".join(f"{f:.1f} Hz" for f in direct_det) if direct_det else "none")
        )
        lines.append(
            f"- Folded detections (size unknown, not ranked): "
            + (", ".join(f"{f:.1f} Hz" for f in folded_det) if folded_det else "none")
        )
        lines.append("")

    ladders = [(d, m) for d, m in runs if m.get("command") == "ladder"]
    if ladders:
        lines.append("## Ladder")
        lines.append("")
        lines.append("| Frequency (Hz) | Step | Level (dBFS) | Vibration (m/s^2) | Gain (dB) | Mic Jump (dB) | Stop |")
        lines.append("| --- | --- | --- | --- | --- | --- | --- |")
        for _, m in ladders:
            freq = m.get("freq_hz")
            steps = m.get("steps", [])
            for i, s in enumerate(steps):
                vib = f"{s['vibration_rms']:.5f}" if s.get("vibration_rms") is not None else "off"
                gain = f"{s['movement_gain_db']:.2f}" if s.get("movement_gain_db") is not None else "-"
                mic_j = f"{s['mic_jump_db']:.2f}" if s.get("mic_jump_db") is not None else "-"
                stop = m.get("stop_reason", "") if i == len(steps) - 1 else ""
                lines.append(
                    f"| {freq} | {s['step']} | {s['level_dbfs']:.1f} | {vib} | {gain} | {mic_j} | {stop} |"
                )
        lines.append("")

    blinds = [(d, m) for d, m in runs if m.get("command") == "blind"]
    if blinds:
        lines.append("## Blind Tests")
        lines.append("")
        completed = [(d, m) for d, m in blinds if m.get("status") == "complete"]
        real = [(d, m) for d, m in completed if not m.get("control")]
        holm_vals = holm_correction([float(m["p_value"]) for _, m in real])
        holm_by_dir = {d: f"{hv:.4f}" for (d, _), hv in zip(real, holm_vals)}

        control_passed_pulses = {
            m.get("pulse_file")
            for _, m in completed
            if m.get("control") and m.get("passed")
        }

        if len(completed) > 1:
            lines.append("| Pulse | Condition | Score | Guessing p | Holm p | Result |")
            lines.append("| --- | --- | --- | --- | --- | --- |")
        else:
            lines.append("| Pulse | Condition | Score | Guessing p | Result |")
            lines.append("| --- | --- | --- | --- | --- |")

        notes: list[str] = []
        for d, m in blinds:
            pulse_name = Path(m.get("pulse_file", "")).name
            cond = "control (lifted)" if m.get("control") else "finger on pad"
            if m.get("status") != "complete":
                if len(completed) > 1:
                    lines.append(f"| {pulse_name} | {cond} | incomplete | - | - | incomplete |")
                else:
                    lines.append(f"| {pulse_name} | {cond} | incomplete | - | incomplete |")
                continue
            score_str = f"{m['score']}/{m['trials']}"
            p_str = f"{m['p_value']:.4f}"
            res_str = "PASS" if m["passed"] else "FAIL"
            if len(completed) > 1:
                lines.append(
                    f"| {pulse_name} | {cond} | {score_str} | {p_str} | {holm_by_dir.get(d, "-")} | {res_str} |"
                )
            else:
                lines.append(f"| {pulse_name} | {cond} | {score_str} | {p_str} | {res_str} |")

            if (not m.get("control")) and (not m["passed"]):
                notes.append(f"- {pulse_name}: You could not feel this pulse with the sound masked.")
            if (not m.get("control")) and m["passed"] and (m.get("pulse_file") in control_passed_pulses):
                notes.append(f"- {pulse_name}: Control passed too, so the pulse was heard and not felt.")
            if m.get("control") and m["passed"]:
                notes.append(f"- {pulse_name} (control): Control passed, so the pulse was heard.")

        if notes:
            lines.append("")
            lines.extend(notes)
        lines.append("")

    target_out.parent.mkdir(parents=True, exist_ok=True)
    target_out.write_text("\n".join(lines), encoding="utf-8")
    print(f"Wrote report: {target_out}")
    return target_out


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Speaker haptics experiment lab.")
    sub = parser.add_subparsers(dest="command", required=True)

    p_phone = sub.add_parser("phone", help="Check the phone and measure its real sampling rate.")
    p_phone.add_argument("--url", required=True)
    p_phone.add_argument("--duration", type=float, default=PHONE_DEFAULT_DURATION_S)

    p_sweep = sub.add_parser("sweep", help="Silence, then 80 to 400 Hz sweep twice, then plot.")
    p_sweep.add_argument("--url", required=True)
    p_sweep.add_argument("--level", type=float, default=SWEEP_DEFAULT_LEVEL_DBFS)
    p_sweep.add_argument("--mode", choices=("raw", "normal"), default="raw")

    p_ladder = sub.add_parser("ladder", help="Step pulse level up 3 dB at a time.")
    p_ladder.add_argument("--url", help="Leave out to run without the movement check.")
    p_ladder.add_argument("--freq", type=float, required=True)
    p_ladder.add_argument("--duration-ms", type=int, choices=(10, 15, 20), default=15)
    p_ladder.add_argument("--level", type=float, default=LADDER_START_DBFS)
    p_ladder.add_argument("--mode", choices=("raw", "normal"), default="raw")

    p_pulse = sub.add_parser("pulse", help="Write a single raised-cosine sine pulse WAV.")
    p_pulse.add_argument("--freq", type=float, required=True)
    p_pulse.add_argument("--duration-ms", type=int, choices=(10, 15, 20), default=15)
    p_pulse.add_argument("--level", type=float, default=-12.0)
    p_pulse.add_argument("--out", type=Path, required=True)

    p_blind = sub.add_parser("blind", help="Run a 2-interval forced-choice blind test.")
    p_blind.add_argument("--pulse", type=Path, required=True)
    p_blind.add_argument("--trials", type=int, default=BLIND_MIN_TRIALS)
    p_blind.add_argument("--pass-score", type=int, required=True)
    p_blind.add_argument("--control", action="store_true")
    p_blind.add_argument("--mode", choices=("raw", "normal"), default="raw")

    p_report = sub.add_parser("report", help="Combine run folders into report.md.")
    p_report.add_argument("runs", nargs="+", type=Path)
    p_report.add_argument("--out", type=Path, default=None)

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        if args.command == "phone":
            cmd_phone(args.url, duration_s=args.duration)
        elif args.command == "sweep":
            cmd_sweep(args.url, level_dbfs=args.level, mode=args.mode)
        elif args.command == "ladder":
            cmd_ladder(
                args.url,
                freq_hz=args.freq,
                duration_ms=args.duration_ms,
                mode=args.mode,
                start_level_dbfs=args.level,
            )
        elif args.command == "pulse":
            wave = make_pulse(args.freq, args.duration_ms, args.level)
            write_wav(args.out, wave)
            print(f"Wrote pulse: {args.out}")
        elif args.command == "blind":
            cmd_blind(
                args.pulse,
                trials=args.trials,
                pass_score=args.pass_score,
                control=args.control,
                mode=args.mode,
            )
        elif args.command == "report":
            cmd_report(args.runs, out_path=args.out)
    except (LabError, ValueError) as exc:
        print(f"Error: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
