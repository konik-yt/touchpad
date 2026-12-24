"""Tests for lab.py using a fake phyphox HTTP server and fake player."""

from __future__ import annotations

import contextlib
import hashlib
import http.server
import io
import json
import math
import sys
import tempfile
import threading
import time
import unittest
import urllib.parse
from pathlib import Path
from typing import Any, Callable

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lab


class FakePhyphoxState:
    """Thread-safe state for an HTTP server imitating phyphox remote access."""

    def __init__(
        self,
        sample_rate_hz: float = 100.0,
        signal_fn: Callable[[float], tuple[float, float, float]] | None = None,
        x_buf: str = "custom_ax",
        y_buf: str = "custom_ay",
        z_buf: str = "custom_az",
        t_buf: str = "custom_at",
        missing_buffers: bool = False,
    ) -> None:
        self.lock = threading.Lock()
        self.sample_rate_hz = sample_rate_hz
        self.signal_fn = signal_fn or (lambda t: (0.0, 0.0, 9.81))
        self.x_buf = x_buf
        self.y_buf = y_buf
        self.z_buf = z_buf
        self.t_buf = t_buf
        self.missing_buffers = missing_buffers
        self.session = "fake-session-1"
        self.measuring = False
        self.start_unix = 0.0
        self.generated_count = 0
        self.t_vals: list[float] = []
        self.x_vals: list[float] = []
        self.y_vals: list[float] = []
        self.z_vals: list[float] = []

    def advance_samples(self) -> None:
        with self.lock:
            if not self.measuring:
                return
            elapsed = max(0.0, time.time() - self.start_unix)
            target_count = int(elapsed * self.sample_rate_hz) + 1
            dt = 1.0 / self.sample_rate_hz
            while self.generated_count < target_count:
                t_rel = self.generated_count * dt
                x, y, z = self.signal_fn(self.start_unix + t_rel)
                self.t_vals.append(t_rel)
                self.x_vals.append(float(x))
                self.y_vals.append(float(y))
                self.z_vals.append(float(z))
                self.generated_count += 1

    def control(self, cmd: str) -> dict[str, Any]:
        with self.lock:
            if cmd == "clear":
                self.measuring = False
                self.generated_count = 0
                self.t_vals.clear()
                self.x_vals.clear()
                self.y_vals.clear()
                self.z_vals.clear()
                return {"result": True}
            if cmd == "start":
                self.measuring = True
                self.start_unix = time.time()
                return {"result": True}
            if cmd == "stop":
                self.measuring = False
                return {"result": True}
            return {"result": False}

    def config_payload(self) -> dict[str, Any]:
        if self.missing_buffers:
            return {
                "crc32": "deadbeef",
                "title": "Audio Spectrum",
                "localTitle": "Audio Spectrum",
                "category": "Acoustics",
                "localCategory": "Acoustics",
                "buffers": [{"name": "freq", "size": 1024}],
                "inputs": [{"source": "audio", "outputs": [{"out": "freq"}]}],
                "export": [],
            }
        return {
            "crc32": "1234abcd",
            "title": "Acceleration with g",
            "localTitle": "Acceleration with g",
            "category": "Sensors",
            "localCategory": "Sensors",
            "buffers": [
                {"name": self.x_buf, "size": 0},
                {"name": self.y_buf, "size": 0},
                {"name": self.z_buf, "size": 0},
                {"name": self.t_buf, "size": 0},
            ],
            "inputs": [
                {
                    "source": "accelerometer",
                    "outputs": [
                        {"x": self.x_buf},
                        {"y": self.y_buf},
                        {"z": self.z_buf},
                        {"t": self.t_buf},
                    ],
                }
            ],
            "export": [],
        }

    def get_payload(self, query_params: dict[str, list[str]]) -> dict[str, Any]:
        self.advance_samples()
        with self.lock:
            buf_map = {
                self.t_buf: self.t_vals,
                self.x_buf: self.x_vals,
                self.y_buf: self.y_vals,
                self.z_buf: self.z_vals,
            }
            out_buffers: dict[str, Any] = {}
            for name, raw_vals in query_params.items():
                if name not in buf_map:
                    continue
                spec = raw_vals[0] if raw_vals else ""
                arr = buf_map[name]
                if spec == "full":
                    out_buffers[name] = {"size": 0, "updateMode": "full", "buffer": list(arr)}
                elif spec == "":
                    out_buffers[name] = {
                        "size": 0,
                        "updateMode": "single",
                        "buffer": [arr[-1]] if arr else [],
                    }
                else:
                    if "|" in spec:
                        thresh_s, ref_name = spec.split("|", 1)
                    else:
                        thresh_s, ref_name = spec, name
                    thresh = float(thresh_s)
                    ref_arr = buf_map.get(ref_name, [])
                    idx = 0
                    while idx < len(ref_arr) and ref_arr[idx] <= thresh:
                        idx += 1
                    sliced = arr[idx:] if idx < len(arr) else []
                    out_buffers[name] = {"size": 0, "updateMode": "partial", "buffer": sliced}

            return {
                "buffer": out_buffers,
                "status": {
                    "session": self.session,
                    "measuring": self.measuring,
                    "timedRun": False,
                    "countDown": 0,
                },
            }


def start_fake_phone(state: FakePhyphoxState) -> tuple[http.server.ThreadingHTTPServer, str]:
    """Start a local HTTP server imitating phyphox and return (server, base_url)."""

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            parsed = urllib.parse.urlparse(self.path)
            if parsed.path == "/config":
                body = json.dumps(state.config_payload()).encode("utf-8")
            elif parsed.path == "/control":
                params = urllib.parse.parse_qs(parsed.query, keep_blank_values=True)
                cmd = params.get("cmd", [""])[0]
                body = json.dumps(state.control(cmd)).encode("utf-8")
            elif parsed.path == "/get":
                params = urllib.parse.parse_qs(parsed.query, keep_blank_values=True)
                body = json.dumps(state.get_payload(params)).encode("utf-8")
            else:
                self.send_response(404)
                self.end_headers()
                return

            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, format: str, *args: Any) -> None:
            return

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    host, port = server.server_address
    return server, f"http://{host}:{port}"


def make_fake_player(
    play_delay_s: float = 0.0,
    mic_fn: Callable[[Path, np.ndarray, int], None] | None = None,
    on_play: Callable[[Path, np.ndarray, str], None] | None = None,
) -> Callable[..., dict[str, Any]]:
    """Return a fake player function that verifies the WAV and writes the contract JSON log."""

    def fake_player(
        wav_path: Path,
        log_path: Path,
        mode: str = "raw",
        mic_path: Path | None = None,
    ) -> dict[str, Any]:
        sr, samples, info = lab.read_wav(wav_path)
        assert sr == lab.SAMPLE_RATE
        assert info["channels"] == 1
        assert info["audio_format"] == 3
        assert info["bits_per_sample"] == 32
        assert float(np.max(np.abs(samples))) <= lab.MAX_WAV_PEAK * (1.0 + 1e-5)

        if on_play is not None:
            on_play(wav_path, samples, mode)

        first_sample_unix = time.time()
        if play_delay_s > 0.0:
            time.sleep(play_delay_s)

        mic_unix = None
        if mic_path is not None and mic_fn is not None:
            mic_fn(mic_path, samples, sr)
            if mic_path.exists():
                mic_unix = first_sample_unix - 0.300

        payload = {
            "device_id": "fake-realtek-speakers",
            "device_name": "Speakers (Realtek(R) Audio)",
            "mode": mode,
            "raw": mode == "raw",
            "path": "client3",
            "period_frames": 128,
            "buffer_frames": 256,
            "sample_rate": sr,
            "channels": 2,
            "stream_latency_ms": 5.33,
            "volume_scalar": 0.5,
            "volume_db": -6.0,
            "first_sample_unix": first_sample_unix,
            "glitches": 0,
            "mic_first_sample_unix": mic_unix,
        }
        lab.write_json(log_path, payload)
        return payload

    return fake_player


def synthetic_recording(
    fs_hz: float,
    duration_s: float,
    tones: list[tuple[float, float, float, float]] | None = None,
    noise_sigma: float = 0.002,
    seed: int = 42,
) -> dict[str, Any]:
    """Generate synthetic phone acceleration data with optional windowed tones (t0, t1, freq, amp)."""
    rng = np.random.default_rng(seed)
    n = int(round(duration_s * fs_hz))
    t = np.arange(n, dtype=np.float64) / fs_hz
    x = rng.normal(0.0, noise_sigma, size=n)
    y = rng.normal(0.0, noise_sigma, size=n)
    z = 9.81 + rng.normal(0.0, noise_sigma, size=n)
    for t0, t1, freq, amp in tones or []:
        mask = (t >= t0) & (t < t1)
        z[mask] += amp * np.sin(2.0 * np.pi * freq * t[mask])
    return {
        "t": t,
        "unix_t": 1700000000.0 + t,
        "x": x,
        "y": y,
        "z": z,
        "sample_rate_hz": fs_hz,
        "max_direct_hz": lab.DIRECT_RATE_FRACTION * fs_hz,
        "clock_mapping": {"offset_s": 1700000000.0, "uncertainty_s": 0.01},
    }


class TestWavAndPulse(unittest.TestCase):
    def test_pulse_starts_and_ends_at_zero(self) -> None:
        for dur_ms in (10, 15, 20):
            for freq in (83.0, 157.5, 340.0):
                p = lab.make_pulse(freq, dur_ms, -12.0)
                self.assertEqual(p[0], 0.0)
                self.assertEqual(p[-1], 0.0)
                with tempfile.TemporaryDirectory() as tmp:
                    wav_p = lab.write_wav(Path(tmp) / "p.wav", p)
                    loaded = lab.validate_pulse_wav(wav_p)
                    self.assertEqual(loaded[0], 0.0)
                    self.assertEqual(loaded[-1], 0.0)

    def test_wav_cap_enforced_in_single_writer(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            ok = np.sin(2.0 * np.pi * 120.0 * np.arange(480) / 48000.0) * lab.dbfs_to_peak(-6.0)
            lab.write_wav(tmp_dir / "ok.wav", ok)

            for bad_db in (-5.9, 0.0, 3.0):
                bad = np.sin(2.0 * np.pi * 120.0 * np.arange(480) / 48000.0) * lab.dbfs_to_peak(bad_db)
                with self.assertRaises(ValueError):
                    lab.write_wav(tmp_dir / f"bad_{bad_db}.wav", bad)


class TestStatistics(unittest.TestCase):
    def test_exact_binomial_known_values(self) -> None:
        p_15_20 = lab.exact_binomial_p_value(15, 20)
        self.assertAlmostEqual(p_15_20, 0.020694732666015625, places=6)
        self.assertEqual(round(p_15_20, 4), 0.0207)
        self.assertAlmostEqual(lab.exact_binomial_p_value(20, 20), 1.0 / (2 ** 20), places=10)
        self.assertAlmostEqual(lab.exact_binomial_p_value(1, 1), 0.5, places=10)

    def test_holm_correction(self) -> None:
        adj = lab.holm_correction([0.01, 0.04, 0.03])
        self.assertAlmostEqual(adj[0], 0.03)
        self.assertAlmostEqual(adj[1], 0.06)
        self.assertAlmostEqual(adj[2], 0.06)


class TestSyntheticSweepAnalysis(unittest.TestCase):
    def test_500hz_present_absent_and_folded(self) -> None:
        dur = 32.0  # 80 to 400 Hz at 10 Hz/s
        # Window at 120 Hz: t = (120 - 80) / 10 = 4.0 s -> [3.5, 4.5]
        # Window at 310 Hz: t = (310 - 80) / 10 = 23.0 s -> [22.5, 23.5], folds to |310 - 500| = 190 Hz
        tones = [
            (3.5, 4.5, 120.0, 0.08),
            (22.5, 23.5, 310.0, 0.08),
        ]
        sil = synthetic_recording(500.0, dur, tones=[], seed=1)
        sw1 = synthetic_recording(500.0, dur, tones=tones, seed=2)
        sw2 = synthetic_recording(500.0, dur, tones=tones, seed=3)

        analysis = lab.analyze_sweep(
            sil,
            sw1,
            sw2,
            float(sw1["unix_t"][0]),
            float(sw2["unix_t"][0]),
        )
        self.assertAlmostEqual(analysis["sample_rate_hz"], 500.0, places=3)
        self.assertAlmostEqual(analysis["max_direct_hz"], 225.0, places=3)

        rows = analysis["rows"]
        row_120 = min(rows, key=lambda r: abs(r["freq_hz"] - 120.0))
        row_180 = min(rows, key=lambda r: abs(r["freq_hz"] - 180.0))
        row_310 = min(rows, key=lambda r: abs(r["freq_hz"] - 310.0))

        self.assertTrue(row_120["direct_measurable"])
        self.assertTrue(row_120["detected"])
        self.assertFalse(row_120["folded_detection"])

        self.assertTrue(row_180["direct_measurable"])
        self.assertFalse(row_180["detected"])

        self.assertFalse(row_310["direct_measurable"])
        self.assertTrue(row_310["usable"])
        self.assertAlmostEqual(row_310["f_fold_hz"], 190.0, places=2)
        self.assertTrue(row_310["detected"])
        self.assertTrue(row_310["folded_detection"])

        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            lab.save_sweep_csv(tmp_dir / "sweep.csv", analysis)
            lab.plot_sweep(tmp_dir / "sweep.png", analysis)
            self.assertTrue((tmp_dir / "sweep.csv").exists())
            self.assertGreater((tmp_dir / "sweep.png").stat().st_size, 1000)

    def test_100hz_iphone_all_above_limit_and_folded_rules(self) -> None:
        dur = 32.0
        # 220 Hz at t = 14.0 s folds to 20 Hz (usable); 102 Hz at t = 2.2 s folds to 2 Hz (<5 Hz, unusable);
        # 149 Hz at t = 6.9 s folds to 49 Hz (within 2 Hz of 50 Hz, unusable).
        tones = [
            (13.5, 14.5, 220.0, 0.08),
            (1.5, 2.5, 102.5, 0.08),
            (6.5, 7.5, 150.0, 0.08),
        ]
        sil = synthetic_recording(100.0, dur, tones=[], seed=10)
        sw1 = synthetic_recording(100.0, dur, tones=tones, seed=11)
        sw2 = synthetic_recording(100.0, dur, tones=tones, seed=12)

        analysis = lab.analyze_sweep(
            sil,
            sw1,
            sw2,
            float(sw1["unix_t"][0]),
            float(sw2["unix_t"][0]),
        )
        self.assertEqual(analysis["direct_measurable_count"], 0)
        rows = analysis["rows"]

        row_220 = min(rows, key=lambda r: abs(r["freq_hz"] - 220.0))
        row_170 = min(rows, key=lambda r: abs(r["freq_hz"] - 170.0))
        row_102 = min(rows, key=lambda r: abs(r["freq_hz"] - 102.5))
        row_150 = min(rows, key=lambda r: abs(r["freq_hz"] - 150.0))

        self.assertTrue(row_220["usable"])
        self.assertTrue(row_220["folded_detection"])
        self.assertFalse(row_170["detected"])
        self.assertFalse(row_102["usable"])
        self.assertFalse(row_102["detected"])
        self.assertFalse(row_150["usable"])
        self.assertFalse(row_150["detected"])


class TestPhoneAndSweepHttp(unittest.TestCase):
    def test_phone_discovers_custom_buffers_and_errors(self) -> None:
        state = FakePhyphoxState(sample_rate_hz=100.0)
        server, url = start_fake_phone(state)
        try:
            with tempfile.TemporaryDirectory() as tmp:
                run_dir = lab.cmd_phone(url, duration_s=0.6, poll_hz=5.0, runs_dir=Path(tmp))
                meta = json.loads((run_dir / "run.json").read_text(encoding="utf-8"))
                self.assertGreater(meta["sample_rate_hz"], 85.0)
                self.assertLess(meta["sample_rate_hz"], 115.0)
                self.assertEqual(meta["config"]["buffers"]["x"], "custom_ax")
                self.assertEqual(meta["config"]["buffers"]["t"], "custom_at")
                self.assertIn("uncertainty_s", meta["clock_mapping"])
                self.assertTrue((run_dir / "phone.csv").exists())
        finally:
            server.shutdown()
            server.server_close()

        bad_state = FakePhyphoxState(missing_buffers=True)
        bad_server, bad_url = start_fake_phone(bad_state)
        try:
            with self.assertRaises(lab.LabError) as ctx:
                lab.record_phone_for_duration(bad_url, duration_s=0.2)
            self.assertIn("Missing acceleration buffers", str(ctx.exception))
        finally:
            bad_server.shutdown()
            bad_server.server_close()

        with self.assertRaises(lab.LabError) as ctx2:
            lab.record_phone_for_duration("http://127.0.0.1:1", duration_s=0.2)
        self.assertIn("Cannot reach phone", str(ctx2.exception))

    def test_sweep_http_end_to_end(self) -> None:
        phase_ref = {"active": False}

        def signal(t_unix: float) -> tuple[float, float, float]:
            if phase_ref["active"]:
                return (0.0, 0.0, 9.81 + 0.12 * math.sin(2.0 * math.pi * 87.5 * t_unix))
            return (0.0, 0.0, 9.81)

        state = FakePhyphoxState(sample_rate_hz=250.0, signal_fn=signal)
        server, url = start_fake_phone(state)
        try:
            def on_play(_p: Path, _s: np.ndarray, _m: str) -> None:
                phase_ref["active"] = True

            base_player = make_fake_player(play_delay_s=1.0, on_play=on_play)

            def wrapped_player(wav_path: Path, log_path: Path, mode: str = "raw", mic_path: Path | None = None) -> dict[str, Any]:
                try:
                    return base_player(wav_path, log_path, mode=mode, mic_path=mic_path)
                finally:
                    phase_ref["active"] = False

            with tempfile.TemporaryDirectory() as tmp:
                run_dir = lab.cmd_sweep(
                    url,
                    level_dbfs=-30.0,
                    f_start=80.0,
                    f_end=90.0,
                    rate_hz_s=10.0,
                    poll_hz=10.0,
                    runs_dir=Path(tmp),
                    player_fn=wrapped_player,
                )
                meta = json.loads((run_dir / "run.json").read_text(encoding="utf-8"))
                self.assertTrue((run_dir / "sweep.png").exists())
                self.assertTrue((run_dir / "sweep_analysis.csv").exists())
                self.assertGreater(len(meta["direct_detected_hz"]), 0)
        finally:
            server.shutdown()
            server.server_close()


class TestLadder(unittest.TestCase):
    def test_ladder_stops_on_mic_broadband_noise(self) -> None:
        state = FakePhyphoxState(sample_rate_hz=100.0)
        server, url = start_fake_phone(state)
        step_counter = {"n": 0}

        def mic_writer(mic_path: Path, samples: np.ndarray, sr: int) -> None:
            step_counter["n"] += 1
            n = len(samples)
            t = np.arange(n, dtype=np.float64) / sr
            # Step 1: clean fundamental only; Step 2: loud broadband rattle noise.
            sig = 0.01 * np.sin(2.0 * np.pi * 200.0 * t)
            if step_counter["n"] >= 2:
                rng = np.random.default_rng(99)
                sig += rng.normal(0.0, 0.05, size=n)
            lab.write_wav(mic_path, sig)

        player = make_fake_player(play_delay_s=0.35, mic_fn=mic_writer)
        try:
            with tempfile.TemporaryDirectory() as tmp:
                buf = io.StringIO()
                with contextlib.redirect_stdout(buf):
                    run_dir = lab.cmd_ladder(
                        url,
                        freq_hz=200.0,
                        start_level_dbfs=-30.0,
                        spacing_s=0.05,
                        baseline_s=0.3,
                        poll_hz=10.0,
                        runs_dir=Path(tmp),
                        player_fn=player,
                        key_fn=lambda: " ",
                    )
                out = buf.getvalue()
                meta = json.loads((run_dir / "run.json").read_text(encoding="utf-8"))
                self.assertIn("Movement check is off", out)
                self.assertFalse(meta["movement_check_on"])
                self.assertTrue(meta["mic_check_on"])
                self.assertEqual(meta["stop_reason"], "mic_broadband_noise")
                self.assertEqual(len(meta["steps"]), 2)
        finally:
            server.shutdown()
            server.server_close()

    def test_ladder_no_mic_and_movement_saturation(self) -> None:
        # 500 Hz phone measuring 120 Hz: movement saturates between step 1 and step 2 (< 1 dB).
        active_amp = {"val": 0.0}

        def signal(t_unix: float) -> tuple[float, float, float]:
            return (0.0, 0.0, 9.81 + active_amp["val"] * math.sin(2.0 * math.pi * 120.0 * t_unix))

        state = FakePhyphoxState(sample_rate_hz=500.0, signal_fn=signal)
        server, url = start_fake_phone(state)
        step_idx = {"n": 0}
        base_player = make_fake_player(play_delay_s=0.5, mic_fn=None)

        def player(wav_path: Path, log_path: Path, mode: str = "raw", mic_path: Path | None = None) -> dict[str, Any]:
            step_idx["n"] += 1
            active_amp["val"] = 0.08 if step_idx["n"] == 1 else 0.082  # +0.21 dB < 1 dB
            try:
                return base_player(wav_path, log_path, mode=mode, mic_path=mic_path)
            finally:
                active_amp["val"] = 0.0

        try:
            with tempfile.TemporaryDirectory() as tmp:
                buf = io.StringIO()
                with contextlib.redirect_stdout(buf):
                    run_dir = lab.cmd_ladder(
                        url,
                        freq_hz=120.0,
                        start_level_dbfs=-20.0,
                        spacing_s=0.05,
                        baseline_s=0.3,
                        poll_hz=10.0,
                        runs_dir=Path(tmp),
                        player_fn=player,
                        key_fn=lambda: " ",
                    )
                out = buf.getvalue()
                meta = json.loads((run_dir / "run.json").read_text(encoding="utf-8"))
                self.assertIn("Mic check is off", out)
                self.assertFalse(meta["mic_check_on"])
                self.assertTrue(meta["movement_check_on"])
                self.assertEqual(meta["stop_reason"], "movement_saturated")
        finally:
            server.shutdown()
            server.server_close()

    def test_ladder_rattle_key(self) -> None:
        state = FakePhyphoxState(sample_rate_hz=100.0)
        server, url = start_fake_phone(state)
        player = make_fake_player(play_delay_s=0.25)
        try:
            with tempfile.TemporaryDirectory() as tmp:
                run_dir = lab.cmd_ladder(
                    url,
                    freq_hz=150.0,
                    start_level_dbfs=-30.0,
                    spacing_s=0.05,
                    baseline_s=0.25,
                    poll_hz=10.0,
                    runs_dir=Path(tmp),
                    player_fn=player,
                    key_fn=lambda: "r",
                )
                meta = json.loads((run_dir / "run.json").read_text(encoding="utf-8"))
                self.assertEqual(meta["stop_reason"], "rattle_key")
                self.assertEqual(len(meta["steps"]), 1)
        finally:
            server.shutdown()
            server.server_close()


class TestBlindAndReport(unittest.TestCase):
    def test_ladder_without_a_phone(self) -> None:
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()):
            run_dir = lab.cmd_ladder(
                None, freq_hz=150.0, runs_dir=Path(tmp), player_fn=make_fake_player(), key_fn=lambda: " "
            )
            meta = json.loads((run_dir / "run.json").read_text(encoding="utf-8"))
            self.assertFalse(meta["movement_check_on"])
            self.assertEqual(meta["stop_reason"], "reached_cap")
            self.assertEqual(meta["steps"][-1]["level_dbfs"], -7.0)

    def test_blind_checklist_and_min_trials(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            pulse_p = lab.write_wav(Path(tmp) / "p.wav", lab.make_pulse(150.0, 15, -12.0))
            with self.assertRaises(lab.LabError):
                lab.cmd_blind(pulse_p, trials=19, pass_score=15, runs_dir=Path(tmp))
            with self.assertRaises(lab.LabError):
                lab.cmd_blind(
                    pulse_p,
                    trials=20,
                    pass_score=15,
                    runs_dir=Path(tmp),
                    confirm_fn=lambda _: False,
                )

    def test_blind_no_leak_and_early_quit(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            pulse_p = lab.write_wav(tmp_dir / "p.wav", lab.make_pulse(150.0, 15, -12.0))
            runs_dir = tmp_dir / "runs"
            played_lengths: list[int] = []

            def on_play(_p: Path, samples: np.ndarray, _m: str) -> None:
                played_lengths.append(len(samples))

            player = make_fake_player(on_play=on_play)
            seen_trials = {"n": 0}
            buf = io.StringIO()

            def check_no_leak_input(_prompt: str) -> str:
                seen_trials["n"] += 1
                run_folders = list(runs_dir.glob("*-blind"))
                self.assertEqual(len(run_folders), 1)
                rf = run_folders[0]
                meta = json.loads((rf / "run.json").read_text(encoding="utf-8"))
                for forbidden in ("answers", "key", "salt", "score", "passed"):
                    self.assertNotIn(forbidden, meta)
                self.assertFalse((rf / "_interval.wav").exists())
                self.assertFalse((rf / "_player.json").exists())
                if seen_trials["n"] < 4:
                    return "1"
                return "q"

            with contextlib.redirect_stdout(buf):
                run_dir = lab.cmd_blind(
                    pulse_p,
                    trials=20,
                    pass_score=15,
                    runs_dir=runs_dir,
                    player_fn=player,
                    confirm_fn=lambda _: True,
                    input_fn=check_no_leak_input,
                )

            out = buf.getvalue()
            self.assertNotIn("PASS", out)
            self.assertNotIn("FAIL", out)
            self.assertNotIn("p-value", out)
            self.assertNotIn("Salt", out)
            meta = json.loads((run_dir / "run.json").read_text(encoding="utf-8"))
            self.assertEqual(meta["status"], "incomplete")
            self.assertEqual(meta["completed_trials"], 3)
            for forbidden in ("answers", "key", "salt", "score", "passed"):
                self.assertNotIn(forbidden, meta)
            self.assertEqual(len(set(played_lengths)), 1)

    def test_blind_complete_and_report(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            runs_dir = tmp_dir / "runs"
            pulse1 = lab.write_wav(tmp_dir / "p150.wav", lab.make_pulse(150.0, 15, -12.0))
            pulse2 = lab.write_wav(tmp_dir / "p250.wav", lab.make_pulse(250.0, 15, -12.0))

            # Track which interval had non-zero energy so test can choose right or wrong deterministically.
            interval_energies: list[float] = []

            def on_play(_p: Path, samples: np.ndarray, _m: str) -> None:
                interval_energies.append(float(np.sum(samples * samples)))

            player = make_fake_player(on_play=on_play)

            def run_blind_with_target(pulse_path: Path, target_correct: int, control: bool = False) -> Path:
                interval_energies.clear()
                trial_idx = {"i": 0}
                did_replay = {"done": False}

                def input_fn(_prompt: str) -> str:
                    if not did_replay["done"]:
                        did_replay["done"] = True
                        return "p"
                    e1, e2 = interval_energies[-2], interval_energies[-1]
                    true_interval = "1" if e1 > e2 else "2"
                    wrong_interval = "2" if true_interval == "1" else "1"
                    idx = trial_idx["i"]
                    trial_idx["i"] += 1
                    return true_interval if idx < target_correct else wrong_interval

                return lab.cmd_blind(
                    pulse_path,
                    trials=20,
                    pass_score=15,
                    control=control,
                    runs_dir=runs_dir,
                    player_fn=player,
                    confirm_fn=lambda _: True,
                    input_fn=input_fn,
                )

            blind_pass = run_blind_with_target(pulse1, target_correct=16, control=False)
            blind_control_pass = run_blind_with_target(pulse1, target_correct=16, control=True)
            blind_fail = run_blind_with_target(pulse2, target_correct=10, control=False)

            meta_pass = json.loads((blind_pass / "run.json").read_text(encoding="utf-8"))
            self.assertEqual(meta_pass["status"], "complete")
            self.assertEqual(meta_pass["score"], 16)
            self.assertTrue(meta_pass["passed"])
            self.assertEqual(meta_pass["total_replays"], 1)
            expected_commit = hashlib.sha256(
                f"{meta_pass['salt']}:{meta_pass['key']}".encode("utf-8")
            ).hexdigest()
            self.assertEqual(meta_pass["commitment_sha256"], expected_commit)

            # Create synthetic 100 Hz sweep and ladder run folders for report test.
            sil = synthetic_recording(100.0, 32.0, seed=1)
            sw1 = synthetic_recording(100.0, 32.0, seed=2)
            sw2 = synthetic_recording(100.0, 32.0, seed=3)
            analysis = lab.analyze_sweep(sil, sw1, sw2, float(sw1["unix_t"][0]), float(sw2["unix_t"][0]))
            sweep_dir = lab.make_run_dir("sweep", runs_dir)
            lab.plot_sweep(sweep_dir / "sweep.png", analysis)
            lab.write_json(
                sweep_dir / "run.json",
                {
                    "command": "sweep",
                    "sample_rate_hz": 100.0,
                    "max_direct_hz": 45.0,
                    "direct_detected_hz": [],
                    "folded_detected_hz": [],
                    "note": "Phone rate is 100.0 Hz (limit 45.0 Hz), so none of the 80 to 400 Hz sweep can be measured directly.",
                },
            )

            ladder_dir = lab.make_run_dir("ladder", runs_dir)
            lab.write_json(
                ladder_dir / "run.json",
                {
                    "command": "ladder",
                    "freq_hz": 150.0,
                    "stop_reason": "rattle_key",
                    "steps": [
                        {"step": 1, "level_dbfs": -40.0, "vibration_rms": None, "movement_gain_db": None, "mic_jump_db": None}
                    ],
                },
            )

            report_path = lab.cmd_report(
                [sweep_dir, ladder_dir, blind_pass, blind_control_pass, blind_fail],
                out_path=tmp_dir / "report.md",
            )
            text = report_path.read_text(encoding="utf-8")
            self.assertIn("none of the 80 to 400 Hz sweep can be measured directly", text)
            self.assertIn("sweep.png", text)
            self.assertIn("| 150.0 | 1 | -40.0 |", text)
            self.assertIn("Holm p", text)
            self.assertIn("You could not feel this pulse with the sound masked.", text)
            self.assertIn("Control passed too, so the pulse was heard and not felt.", text)


if __name__ == "__main__":
    unittest.main(verbosity=2)
