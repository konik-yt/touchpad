"""Tests lab.py with a made-up phone and player. Makes no sound."""

import json
import time
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
from types import SimpleNamespace
from unittest.mock import patch

import numpy as np

import lab


def shaken(rate, tones=(), seconds=33, seed=0):
    """Phone samples during a sweep that moves only while it passes `tones`."""
    t = np.arange(int(seconds * rate)) / rate
    samples = np.random.default_rng(seed).normal(0, 0.001, (len(t), 4))
    samples[:, 0] = t
    freq = lab.SWEEP_HZ[0] + lab.SWEEP_HZ_PER_S * t
    phase = 2 * np.pi * (lab.SWEEP_HZ[0] * t + lab.SWEEP_HZ_PER_S * t * t / 2)
    for tone in tones:
        samples[:, 3] += 0.05 * np.sin(phase) * (abs(freq - tone) < 6)
    return samples, 0


class Analysis(unittest.TestCase):
    def moved(self, rate, tones):
        recordings = [shaken(rate)] + [shaken(rate, tones, seed=seed) for seed in (1, 2)]
        rows = lab.analyse(recordings, rate)
        return rows[rows[:, 4] == 1, 0]

    def test_finds_only_the_tones_that_moved(self):
        moved = self.moved(500, [120, 310])  # 310 Hz folds to 190 Hz.
        for tone in (120, 310):
            self.assertLess(min(abs(moved - tone)), 2)
        self.assertTrue(all(min(abs(f - 120), abs(f - 310)) < 12 for f in moved))

    def test_noise_never_counts_when_the_sweeps_start_between_samples(self):
        for i in range(20):
            silence, *sweeps = (shaken(99.7, seed=3 * i + j)[0] for j in range(3))
            rows = lab.analyse([(silence, 0)] + [(sweep, 0.005) for sweep in sweeps], 99.7)
            self.assertFalse(rows[:, 4].any())

    def test_a_gap_in_one_sweep_is_not_movement(self):
        gap, start = shaken(100, [220], seed=2)
        gap = gap[abs(gap[:, 0] - 14) > 2]
        rows = lab.analyse([shaken(100), shaken(100, [220], seed=1), (gap, start)], 100)
        self.assertFalse(rows[:, 4].any())

    def test_an_iphone_sees_only_folded_tones(self):
        self.assertLess(min(abs(self.moved(100, [220]) - 220)), 2)
        self.assertEqual(len(self.moved(100, [])), 0)
        self.assertFalse(lab.is_visible(102, 100))
        self.assertFalse(lab.is_visible(150, 100))
        self.assertIn("cannot measure any", lab.describe_rate(100))


class Phone(unittest.TestCase):
    def test_keeps_every_sample_once(self):
        begin = time.time()

        class Phyphox(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                now = np.arange(0, time.time() - begin, 0.01)
                if self.path == "/config":
                    axes = [{axis: f"acc{axis}"} for axis in "xyzt"]
                    reply = {"inputs": [{"source": "accelerometer", "outputs": axes}]}
                elif self.path.startswith("/get"):
                    after = self.path.split("acct=")[1].split("&")[0]
                    now = now if after == "full" else now[now > float(after)]
                    reply = {"buffer": {f"acc{axis}": {"buffer": list(now)} for axis in "xyzt"}}
                else:
                    reply = {"result": True}
                self.send_response(200)
                self.end_headers()
                self.wfile.write(json.dumps(reply).encode())

        server = HTTPServer(("127.0.0.1", 0), Phyphox)
        Thread(target=server.serve_forever, daemon=True).start()
        with TemporaryDirectory() as folder:
            url = f"http://127.0.0.1:{server.server_port}"
            _, samples = lab.record(url, lambda: time.sleep(1), Path(folder) / "phone.csv")
        server.shutdown()
        server.server_close()
        self.assertLess(abs(np.diff(samples[:, 0]) - 0.01).max(), 1e-6)
        self.assertGreater(len(samples), 100)
        self.assertLess(abs(samples[0, 0] - begin), 0.1)


class Sound(unittest.TestCase):
    def test_wav_and_pulse(self):
        pulse = lab.pulses(150, 15, -12, 1)
        self.assertEqual((pulse[4800], pulse[4800 + 719]), (0, 0))
        with TemporaryDirectory() as folder:
            path = Path(folder) / "a.wav"
            lab.write_wav(path, pulse)
            self.assertTrue(np.allclose(lab.read_wav(path), pulse, atol=1e-7))
            with self.assertRaises(SystemExit):
                lab.write_wav(path, lab.pulses(150, 15, -3, 1))


class Blind(unittest.TestCase):
    def run_test(self, right, quit_after=None):
        """Answers `right` trials correctly and the rest wrongly."""
        sounds = []

        def answer(prompt):
            if "(y)" in prompt:
                return "y"
            saved = json.loads(next(self.runs.glob("runs/*/run.json")).read_text())
            self.assertFalse({"key", "salt", "score", "answers"} & saved.keys())
            trial = len(sounds) // 2
            if trial == quit_after:
                raise KeyboardInterrupt
            truth = sounds[-2:].index("pulse.wav")
            return "12"[truth if trial <= right else 1 - truth]

        options = dict(freq=150, ms=15, level=-12, mode="raw", control=False)
        play = lambda wav, *_: sounds.append(wav.name) or {}
        with TemporaryDirectory() as folder, patch("builtins.input", answer), patch("builtins.print") as out:
            self.runs = Path(folder)
            with patch.object(lab, "HERE", self.runs), patch.object(lab, "play", play):
                try:
                    lab.blind(SimpleNamespace(**options, run=lab.blind))
                except KeyboardInterrupt:
                    pass
            run = json.loads(next(self.runs.glob("runs/*/run.json")).read_text())
        return run, " ".join(str(call) for call in out.call_args_list)

    def test_scores(self):
        run, text = self.run_test(right=15)
        self.assertEqual(run["score"], 15)
        self.assertAlmostEqual(run["chance"], 0.0207, 4)
        self.assertIn("You felt it", text)
        run, text = self.run_test(right=14)
        self.assertIn("You could not feel this pulse with the sound masked", text)

    def test_stopping_early_shows_nothing(self):
        run, text = self.run_test(right=20, quit_after=5)
        self.assertFalse(run["finished"])
        self.assertFalse({"key", "salt", "score", "answers"} & run.keys())
        self.assertNotIn("Guessing", text)


if __name__ == "__main__":
    unittest.main()
