"""Can the speakers be felt at the touchpad? DESIGN.md describes the test."""

import argparse
import hashlib
import json
import math
import msvcrt
import secrets
import subprocess
import sys
import time
import urllib.request
from concurrent.futures import ThreadPoolExecutor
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
    inputs = {i["source"]: i["outputs"] for i in fetch(url, "config")["inputs"]}
    # Acceleration without g is filtered by the phone, so it comes second.
    found = inputs.get("accelerometer") or inputs.get("linear_acceleration")
    if not found:
        sys.exit("Open the experiment 'Acceleration (with g)' in phyphox.")
    if isinstance(found, list):
        found = {axis: name for output in found for axis, name in output.items()}
    return [found[axis] for axis in "txyz"]


def record(url, work, csv):
    """Records the phone while `work` runs. Returns its result and the samples, as rows of
    Unix time, x, y and z."""
    t, *axes = names = sensor_buffers(url)
    fetch(url, "control?cmd=clear")
    fetch(url, "control?cmd=start")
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
            except OSError:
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
    fetch(url, "control?cmd=stop")
    result = job.result()
    if not parts:
        sys.exit("The phone sent no samples.")
    samples = np.concatenate(parts)
    samples[:, 0] += offset
    np.savetxt(csv, samples, "%.6f", ",", header="unix_s,x_m_s2,y_m_s2,z_m_s2", comments="")
    return result, samples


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
    n = int((end - start) * rate)
    if len(part) < 0.9 * n:
        return math.nan
    grid = np.linspace(start, end, n, endpoint=False)
    window = np.hanning(n)
    near = np.abs(np.fft.rfftfreq(n, 1 / rate) - freq) <= 4.5
    energy = 0
    for axis in part[:, 1:].T:
        even = np.interp(grid, part[:, 0], axis)
        energy += (np.abs(np.fft.rfft((even - even.mean()) * window))[near] ** 2).sum()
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
            rows.append([freq, quiet, *loud, min(loud) > 3 * quiet])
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


def ladder(args):
    folder = new_run(f"ladder-{args.freq:g}hz")
    steps, before = [], None
    reason = "loudest level reached"
    print("After each step press r if it rattles, q to stop, or another key to go on.")
    for level in range(-40, LOUDEST_DB + 1, STEP_DB):
        name = folder / f"{-level}db-below"
        wave = pulses(args.freq, args.ms, level, 20)
        write_wav(name.with_suffix(".wav"), wave)
        mic = folder / f"{name.name}-mic.wav"
        work = lambda: play(name.with_suffix(".wav"), name.with_suffix(".json"), args.mode, mic)
        moved = math.nan
        if args.url:
            log, samples = record(args.url, work, name.with_suffix(".csv"))
            if args.freq <= highest_hz(sampling_rate(samples)):
                start = log["first_sample_unix"]
                moved = movement(samples, start, start + len(wave) / RATE, args.freq)
        else:
            work()
        step = {"level_db": level, "movement": moved, "noise": noise_away_from(args.freq, read_wav(mic))}
        steps.append(step)
        print(f"{level} dBFS, movement {'not measured' if math.isnan(moved) else f'{moved:.4f} m/s²'}")
        if before and 10 * math.log10(step["noise"] / before["noise"]) > RATTLE_DB:
            reason = "the microphone heard new noise"
            break
        # Below 3 times the first and quietest step, the phone mostly reads its own noise.
        clear = before and before["movement"] > 3 * steps[0]["movement"]
        if clear and 20 * math.log10(moved / before["movement"]) < 1:
            reason = "more input added no movement"
            break
        key = msvcrt.getwch().lower()
        if key in "rq":
            reason = "you heard rattling" if key == "r" else "you stopped it"
            break
        before = step
    save_json(folder / "run.json", {"freq": args.freq, "ms": args.ms, "stopped": reason, "steps": steps})
    print(f"Stopped at {level} dBFS: {reason}.\n{folder}")


def chance(score, trials):
    """The odds of at least this score by guessing."""
    return sum(math.comb(trials, k) for k in range(score, trials + 1)) / 2**trials


def blind(args):
    if args.trials < 20:
        sys.exit("The test needs at least 20 trials.")
    finger = "lifted off" if args.control else "resting on"
    for check in ("Noise plays in your earbuds from another device", f"Your finger is {finger} the touchpad"):
        if input(f"{check}? (y) ") != "y":
            sys.exit("The test did not start.")
    folder = new_run("control" if args.control else "blind")
    wave = pulses(args.freq, args.ms, args.level, 3)
    write_wav(folder / "pulse.wav", wave)
    write_wav(folder / "silence.wav", wave * 0)
    key = [secrets.choice("12") for _ in range(args.trials)]
    salt = secrets.token_hex(16)
    seal = hashlib.sha256((salt + "".join(key)).encode()).hexdigest()
    options = {name: value for name, value in vars(args).items() if name != "run"}
    run = {**options, "finished": False, "seal": seal}
    save_json(folder / "run.json", run)
    print(f"Seal of the answers: {seal}\nAnswer 1 or 2, or p to play the trial again.")

    answers, replays, logs = [], 0, []
    while len(answers) < args.trials:
        print(f"\nTrial {len(answers) + 1} of {args.trials}")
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
        "finished": True, "score": score, "chance": chance(score, args.trials), "salt": salt,
        "key": "".join(key), "answers": "".join(answers), "replays": replays, "player": logs,
    }
    save_json(folder / "run.json", run)
    print(f"\n{verdict(run)}\n{folder}")


def verdict(run):
    text = f"{run['score']} of {run['trials']}. Guessing gets this or better {run['chance']:.2%} of the time. "
    passed = run["score"] >= run["pass_score"]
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
    command(sweep, url, mode, ("--level", {"type": float, "default": -40}))
    command(ladder, ("--url", {}), *pulse)
    command(
        blind, *pulse,
        ("--level", {"type": float, "required": True}),
        ("--trials", {"type": int, "default": 20}),
        ("--pass-score", {"type": int, "default": 15}),
        ("--control", {"action": "store_true"}),
    )
    command(scores, ("runs", {"nargs": "+", "type": Path}))
    args = parser.parse_args()
    if getattr(args, "url", None):
        args.url = args.url.rstrip("/")
    args.run(args)


if __name__ == "__main__":
    main()
