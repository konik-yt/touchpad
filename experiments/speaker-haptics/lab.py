"""Can the speakers be felt at the touchpad? DESIGN.md describes the test."""

import argparse
import hashlib
import json
import math
import secrets
import subprocess
import sys
import time
import tkinter as tk
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPException
from pathlib import Path

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np

HERE = Path(__file__).parent
PLAYER = HERE / "player/target/release/player.exe"
RATE = 48000
LOUDEST_DB = -6
SWEEP_HZ = 80, 400
SWEEP_HZ_PER_S = 10
WINDOW_S = 0.5
STEP_DB = 3
# Noise away from the pulse may grow with the pulse. More than this means rattling.
RATTLE_DB = STEP_DB + 6
TRIALS = 20
PASS_SCORE = 15


def new_run(name):
    folder = HERE / "runs" / f"{time.strftime('%Y%m%d-%H%M%S')}-{name}"
    folder.mkdir(parents=True)
    return folder


def save_json(path, data):
    path.write_text(json.dumps(data, indent=2), encoding="utf-8")


# Sound


def write_wav(path, wave):
    peak = np.abs(wave).max()
    if peak > 10 ** (LOUDEST_DB / 20) * 1.0001:
        sys.exit(f"Refusing to play above {LOUDEST_DB} dBFS.")
    data = wave.astype("<f4").tobytes()
    size = len(data).to_bytes(4, "little")
    head = np.array([3 | 1 << 16, RATE, RATE * 4, 4 | 32 << 16], "<u4").tobytes()
    riff = (36 + len(data)).to_bytes(4, "little")
    path.write_bytes(b"RIFF" + riff + b"WAVEfmt \x10\0\0\0" + head + b"data" + size + data)


def read_wav(path):
    raw = path.read_bytes()
    return np.frombuffer(raw[raw.index(b"data") + 8 :], "<f4").astype(float)


def sweep_wave(level_db):
    low, high = SWEEP_HZ
    t = np.arange((high - low) / SWEEP_HZ_PER_S * RATE) / RATE
    wave = np.sin(2 * np.pi * (low * t + SWEEP_HZ_PER_S * t * t / 2))
    fade = np.clip(np.minimum(t, t[-1] - t) / 0.025, 0, 1)
    return 10 ** (level_db / 20) * wave * np.sin(fade * np.pi / 2) ** 2


def pulses(freq, ms, level_db, count):
    """Pulses 250 ms apart, with 100 ms of silence at both ends."""
    n = int(ms * RATE / 1000)
    pulse = np.hanning(n) * np.sin(2 * np.pi * freq * np.arange(n) / RATE)
    wave = np.zeros(int((0.2 + 0.25 * (count - 1)) * RATE) + n)
    for i in range(count):
        start = int((0.1 + 0.25 * i) * RATE)
        wave[start : start + n] = pulse
    return 10 ** (level_db / 20) * wave


def play(wav, log, mode, mic=None):
    command = [PLAYER, "play", "--mode", mode, "--wav", wav, "--log", log]
    done = subprocess.run(command + (["--mic", mic] if mic else []), capture_output=True, text=True)
    if done.returncode:
        sys.exit(f"The player failed: {done.stderr or done.returncode}")
    return json.loads(log.read_text(encoding="utf-8"))


# Phone


def fetch(url, path):
    with urllib.request.urlopen(f"{url}/{path}", timeout=3) as reply:
        return json.load(reply)


def sensor_buffers(url):
    """The names of the phyphox buffers for time, x, y and z."""
    inputs = {i["source"]: i.get("outputs") for i in fetch(url, "config")["inputs"]}
    # Acceleration without g is filtered by the phone.
    if "accelerometer" not in inputs:
        sys.exit("Open the experiment 'Acceleration (with g)' in phyphox.")
    found = {axis: name for output in inputs["accelerometer"] for axis, name in output.items()}
    return [found[axis] for axis in "txyz"]


def record(url, work, csv):
    """Records the phone while `work` runs. Returns its result and the samples, as rows of
    Unix time, x, y and z."""
    t, *axes = names = sensor_buffers(url)
    fetch(url, "control?cmd=clear")
    if not fetch(url, "control?cmd=start")["result"]:
        sys.exit("phyphox did not start.")
    parts, last, offset, missed = [], None, math.inf, 0
    with ThreadPoolExecutor(1) as pool:
        job = pool.submit(work)
        finished = False
        while not finished:
            finished = job.done()
            if last is None:
                query = "&".join(f"{name}=full" for name in names)
            else:
                query = "&".join([f"{t}={last}"] + [f"{name}={last}%7C{t}" for name in axes])
            try:
                buffers = fetch(url, f"get?{query}")["buffer"]
                missed = 0
            except (OSError, HTTPException):
                missed += 1
                if missed > 5:
                    raise
                finished = False
                time.sleep(0.2)
                continue
            columns = [buffers[name]["buffer"] for name in names]
            size = min(map(len, columns))
            new = np.array([column[:size] for column in columns], float).T
            new = new[np.isfinite(new).all(axis=1)]
            if last is not None:
                new = new[new[:, 0] > last]
            if len(new):
                last = float(new[-1, 0])
                offset = min(offset, time.time() - last)
                parts.append(new)
            time.sleep(0.2)
    if not parts:
        sys.exit("The phone sent no samples.")
    samples = np.concatenate(parts)
    samples[:, 0] += offset
    np.savetxt(csv, samples, "%.6f", ",", header="unix_s,x_m_s2,y_m_s2,z_m_s2", comments="")
    fetch(url, "control?cmd=stop")
    return job.result(), samples


def sampling_rate(samples):
    return 1 / np.median(np.diff(samples[:, 0]))


def highest_hz(rate):
    return 0.45 * rate


def fold(freq, rate):
    """Where a tone shows up after sampling."""
    return abs(freq - round(freq / rate) * rate)


def is_visible(freq, rate):
    """Whether the tone lands away from 0 Hz and from half the rate."""
    return 5 <= fold(freq, rate) <= rate / 2 - 2


def movement(samples, start, end, freq):
    """RMS acceleration near `freq`, over all axes. NaN if samples are missing."""
    rate = sampling_rate(samples)
    t = samples[:, 0]
    part = samples[(t >= start) & (t < end)]
    n = len(part)
    if n < 0.9 * (end - start) * rate:
        return math.nan
    window = np.hanning(n)
    near = np.abs(np.fft.rfftfreq(n, 1 / rate) - freq) <= 4.5
    energy = 0
    for axis in part[:, 1:].T:
        energy += (np.abs(np.fft.rfft((axis - axis.mean()) * window))[near] ** 2).sum()
    return math.sqrt(2 * energy / (n * (window**2).sum()))


def describe_rate(rate):
    limit = highest_hz(rate)
    if limit < SWEEP_HZ[0]:
        reach = "It cannot measure any frequency in the sweep."
    else:
        reach = f"It cannot measure above {limit:.0f} Hz."
    return f"The phone takes {rate:.0f} samples per second. {reach}"


# Commands


def phone(args):
    _, samples = record(args.url, lambda: time.sleep(5), new_run("phone") / "phone.csv")
    print(describe_rate(sampling_rate(samples)))


def compare(args):
    """Plays the same tones raw and normal, in turns, and compares them at the laptop's microphone."""
    folder = new_run("compare")
    tones = [80, 100, 125, 160, 200, 250, 315, 400]
    n = RATE // 2
    t = np.arange(n) / RATE
    fade = np.clip(np.minimum(t, t[-1] - t) / 0.025, 0, 1)
    write_wav(folder / "tones.wav", 10 ** (args.level / 20) * np.concatenate([fade * np.sin(2 * np.pi * f * t) for f in tones]))
    heard, logs = {"raw": [], "normal": []}, []
    for i in range(5):
        for mode in heard:
            mic = folder / f"{mode}{i + 1}-mic.wav"
            log = play(folder / "tones.wav", folder / f"{mode}{i + 1}.json", mode, mic)
            wave = read_wav(mic)
            # 100 ms of slack at the end of each tone, because the sound arrives late.
            begin = round((log["first_sample_unix"] - log["mic_first_sample_unix"] + 0.2) * RATE)
            tone_at = lambda at, f: abs(np.mean(wave[at : at + n // 2] * np.exp(-2j * np.pi * f * t[: n // 2])))
            heard[mode].append([(tone_at(begin + k * n, f), tone_at(0, f)) for k, f in enumerate(tones)])
            logs.append(log)
    save_json(folder / "run.json", {"level_db": args.level, "tones": tones, "heard": heard, "player": logs})
    print("Microphone level in dBFS, median and range of 5. Room noise is the same measure before the tones.")
    for k, f in enumerate(tones):
        for mode, runs in heard.items():
            loud, room = 20 * np.log10(2 * np.array(runs)[:, k] + 1e-12).T
            print(f"{f:4} Hz {mode:6} {np.median(loud):6.1f} ({loud.min():.1f} to {loud.max():.1f}), room {np.median(room):6.1f}")
    print(folder)


def sweep(args):
    folder = new_run("sweep")
    write_wav(folder / "sweep.wav", sweep_wave(args.level))
    seconds = (SWEEP_HZ[1] - SWEEP_HZ[0]) / SWEEP_HZ_PER_S
    print("Recording silence, then two sweeps. Do not touch the laptop for two minutes.")
    _, silence = record(args.url, lambda: time.sleep(seconds + 1), folder / "silence.csv")
    recordings, logs = [(silence, silence[0, 0])], []
    for name in ("sweep1", "sweep2"):
        files = folder / "sweep.wav", folder / f"{name}.json", args.mode, folder / f"{name}-mic.wav"
        log, samples = record(args.url, lambda: play(*files), folder / f"{name}.csv")
        recordings.append((samples, log["first_sample_unix"]))
        logs.append(log)

    rate = sampling_rate(silence)
    rows = analyse(recordings, rate)
    header = "hz,silence,sweep1,sweep2,moved"
    np.savetxt(folder / "movement.csv", rows, "%.6g", ",", header=header, comments="")
    plot(rows, rate, folder / "movement.png")
    save_json(folder / "run.json", {"level_db": args.level, "phone_rate": rate, "player": logs})
    seen = rows[rows[:, 4] == 1, 0]
    measured = seen[seen <= highest_hz(rate)]
    print(describe_rate(rate))
    print(f"Moved, measured: {len(measured)} windows. Moved, size unknown: {len(seen) - len(measured)}.")
    print(folder)


def analyse(recordings, rate):
    """One row per window: frequency, movement in silence and both sweeps, and whether both
    sweeps moved more than 3 times the silence."""
    rows = []
    for at in np.arange(0, (SWEEP_HZ[1] - SWEEP_HZ[0]) / SWEEP_HZ_PER_S - WINDOW_S, WINDOW_S / 2):
        freq = SWEEP_HZ[0] + SWEEP_HZ_PER_S * (at + WINDOW_S / 2)
        if is_visible(freq, rate):
            quiet, *loud = (
                movement(samples, start + at, start + at + WINDOW_S, fold(freq, rate))
                for samples, start in recordings
            )
            rows.append([freq, quiet, *loud, all(x > 3 * quiet for x in loud)])
    return np.array(rows, float)


def plot(rows, rate, path):
    freq, *lines, moved = rows.T
    limit = highest_hz(rate)
    measured = freq <= limit
    figure, axes = plt.subplots(figsize=(9, 5), layout="constrained")
    for values, name, color in zip(lines, ("Silence", "Sweep 1", "Sweep 2"), ("gray", "C0", "C1")):
        axes.semilogy(freq[measured], values[measured], color=color, label=name)
        axes.semilogy(freq[~measured], values[~measured], "o", mfc="none", ms=4, color=color)
    for x in freq[moved == 1]:
        axes.axvline(x, color="C2", alpha=0.15)
    if limit < SWEEP_HZ[1]:
        axes.axvspan(max(limit, SWEEP_HZ[0]), SWEEP_HZ[1], color="gray", alpha=0.2)
        axes.plot([], [], "o", mfc="none", color="black", label="Cannot be measured, size unknown")
    axes.plot([], [], color="C2", alpha=0.4, label="Both sweeps above 3 times silence")
    axes.set(xlim=SWEEP_HZ, xlabel="Speaker frequency (Hz)", ylabel="Acceleration (m/s², RMS)")
    axes.set_title(describe_rate(rate))
    axes.legend()
    figure.savefig(path, dpi=150)
    plt.close(figure)


def noise_away_from(freq, wave):
    """Microphone energy above 30 Hz, without the pulse and its first harmonics."""
    hz = np.fft.rfftfreq(len(wave), 1 / RATE)
    energy = np.abs(np.fft.rfft(wave * np.hanning(len(wave)))) ** 2
    keep = hz > 30
    for harmonic in range(1, 6):
        keep &= np.abs(hz - harmonic * freq) > 150
    return energy[keep].sum()


def level(args):
    """A window to find the loudest level that does not rattle, one 3 dB step at a time."""
    folder = new_run("level")
    pool = ThreadPoolExecutor(1)
    now = {200: -40, 315: -40}
    # The highest level allowed. It drops when the user hears rattling.
    top = dict.fromkeys(now, -7)
    noise, steps = {}, []

    window = tk.Tk()
    window.title("Speaker level")
    window.attributes("-topmost", True)
    freq = tk.IntVar(value=200)
    status = tk.StringVar(value="Rest a finger on the touchpad, then press Play.")

    def show():
        f = freq.get()
        number["text"] = f"{now[f]} dBFS"
        for name, button in buttons.items():
            blocked = name == "Louder" and now[f] >= top[f] or name == "Quieter" and now[f] <= -40
            button["state"] = "disabled" if blocked else "normal"

    def step(change):
        f = freq.get()
        now[f] += change
        show()
        for widget in [*buttons.values(), *choices]:
            widget["state"] = "disabled"
        status.set("Playing...")
        name = f"{len(steps) + 1:02}-{f}hz-{-now[f]}db-below"
        wav, mic = folder / f"{name}.wav", folder / f"{name}-mic.wav"
        write_wav(wav, pulses(f, 20, now[f], 5))
        wait(pool.submit(play, wav, folder / f"{name}.json", "raw", mic), f, mic)

    def wait(job, f, mic):
        if not job.done():
            window.after(50, wait, job, f, mic)
            return
        for widget in choices:
            widget["state"] = "normal"
        show()
        if job.exception():
            status.set(str(job.exception()))
            return
        heard = noise[f, now[f]] = noise_away_from(f, read_wav(mic))
        new = heard > noise.get((f, now[f] - STEP_DB), math.inf) * 10 ** (RATTLE_DB / 10)
        status.set("The microphone heard new noise. Is it rattling?" if new else "Played.")
        steps.append({"freq": f, "level_db": now[f], "noise": heard, "new_noise": bool(new)})
        save()

    def rattles():
        f = freq.get()
        now[f] = max(now[f] - STEP_DB, -40)
        top[f] = now[f]
        status.set(f"Went back to {now[f]} dBFS, which is now the loudest for {f} Hz.")
        show()
        save()

    def save():
        save_json(folder / "run.json", {"chosen_db": now, "loudest_db": top, "steps": steps})

    choices = [
        tk.Radiobutton(window, text=f"{f} Hz", variable=freq, value=f, command=show, font=("Segoe UI", 12))
        for f in now
    ]
    for choice in choices:
        choice.pack(pady=2)
    number = tk.Label(window, font=("Segoe UI", 28))
    number.pack(padx=40, pady=8)
    actions = {
        "Louder": lambda: step(STEP_DB), "Play": lambda: step(0),
        "Quieter": lambda: step(-STEP_DB), "It rattles": rattles,
    }
    buttons = {name: tk.Button(window, text=name, width=24, command=run, font=("Segoe UI", 12)) for name, run in actions.items()}
    for button in buttons.values():
        button.pack(padx=24, pady=3)
    tk.Label(window, textvariable=status, wraplength=300, font=("Segoe UI", 10)).pack(padx=16, pady=12)
    show()
    window.mainloop()
    save()
    for f, db in now.items():
        print(f"{f} Hz: {db} dBFS")
    print(folder)


def chance(score, trials):
    """The odds of at least this score by guessing."""
    return sum(math.comb(trials, k) for k in range(score, trials + 1)) / 2**trials


def blind(args):
    finger = "lifted off" if args.control else "resting on"
    for check in ("Noise plays in your earbuds from another device", f"Your finger is {finger} the touchpad"):
        if input(f"{check}? (y) ") != "y":
            sys.exit("The test did not start.")
    folder = new_run("control" if args.control else "blind")
    wave = pulses(args.freq, args.ms, args.level, 3)
    write_wav(folder / "pulse.wav", wave)
    write_wav(folder / "silence.wav", wave * 0)
    key = [secrets.choice("12") for _ in range(TRIALS)]
    salt = secrets.token_hex(16)
    seal = hashlib.sha256((salt + "".join(key)).encode()).hexdigest()
    options = {name: value for name, value in vars(args).items() if name != "run"}
    run = {**options, "finished": False, "seal": seal}
    save_json(folder / "run.json", run)
    print(f"Seal of the answers: {seal}\nAnswer 1 or 2, or p to play the trial again.")

    answers, replays, logs = [], 0, []
    while len(answers) < TRIALS:
        print(f"\nTrial {len(answers) + 1} of {TRIALS}")
        for interval in "12":
            print(f"  {interval}", flush=True)
            sound = "pulse" if interval == key[len(answers)] else "silence"
            logs.append(play(folder / f"{sound}.wav", folder / "last.json", args.mode))
        while (answer := input("Which one had the pulse? ").strip()) not in ("1", "2", "p"):
            pass
        if answer == "p":
            replays += 1
        else:
            answers.append(answer)

    score = sum(a == k for a, k in zip(answers, key))
    run |= {
        "finished": True, "score": score, "chance": chance(score, TRIALS), "salt": salt,
        "key": "".join(key), "answers": "".join(answers), "replays": replays, "player": logs,
    }
    save_json(folder / "run.json", run)
    print(f"\n{verdict(run)}\nAnswers: {run['key']}, salt: {salt}\n{folder}")


def verdict(run):
    text = f"{run['score']} of {TRIALS}. Guessing gets this or better {run['chance']:.2%} of the time. "
    passed = run["score"] >= PASS_SCORE
    if run["control"]:
        return text + ("The control passed, so the pulse was not only felt." if passed else "The control failed, as it should.")
    return text + ("You felt it." if passed else "You could not feel this pulse with the sound masked.")


def scores(args):
    """Prints every finished blind test, with Holm's correction for the number of pulses."""
    runs = [json.loads((folder / "run.json").read_text(encoding="utf-8")) for folder in args.runs]
    real = sorted((r for r in runs if r["finished"] and not r["control"]), key=lambda r: r["chance"])
    corrected = 0
    for i, run in enumerate(real):
        corrected = min(1, max(corrected, run["chance"] * (len(real) - i)))
        print(f"{run['freq']:g} Hz: {verdict(run)} Corrected for {len(real)} pulses: {corrected:.2%}.")
        if run["score"] >= PASS_SCORE and corrected > 0.05:
            print("  That is too likely by luck after testing several pulses, so it does not count.")
    for run in runs:
        if run["control"] and run["finished"]:
            print(f"{run['freq']:g} Hz, finger lifted: {verdict(run)}")
        elif not run["finished"]:
            print(f"{run['freq']:g} Hz: not finished, so it does not count.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True)

    def command(run, *options):
        sub = commands.add_parser(run.__name__)
        sub.set_defaults(run=run)
        for name, settings in options:
            sub.add_argument(name, **settings)

    url = "--url", {"required": True, "help": "the address that phyphox shows"}
    mode = "--mode", {"choices": ["raw", "normal"], "default": "raw"}
    pulse = [
        ("--freq", {"type": float, "required": True}),
        ("--ms", {"type": int, "choices": [10, 15, 20], "default": 15}),
        mode,
    ]
    command(phone, url)
    command(compare, ("--level", {"type": float, "default": -40}))
    command(sweep, url, mode, ("--level", {"type": float, "default": -40}))
    command(level)
    command(
        blind, *pulse,
        ("--level", {"type": float, "required": True}),
        ("--control", {"action": "store_true"}),
    )
    command(scores, ("runs", {"nargs": "+", "type": Path}))
    args = parser.parse_args()
    if getattr(args, "url", None):
        args.url = args.url.rstrip("/")
    args.run(args)


if __name__ == "__main__":
    main()
