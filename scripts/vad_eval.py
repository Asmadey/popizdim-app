# /// script
# dependencies = ["numpy", "soundfile", "scikit-learn", "jiwer"]
# ///
"""Compare the voice activity detectors on recordings with known text.

    uv run scripts/vad_eval.py build <speech.tsv> <noise dir> <out dir>
    (run the `vad_eval` Rust test on <out dir>, see vad/eval.rs)
    uv run scripts/vad_eval.py score <out dir>
    uv run scripts/vad_eval.py auc <dir>     # after VAD_EVAL_PROBS=1

speech.tsv: "<wav path>\t<text>" per line. `build` joins two phrases with a
3 s pause, adds silence around them and mixes in background noise, so the
detectors have pauses to remove and the exact words are known.

`auc` needs <file>.json next to each wav: [[start, end], ...] of real speech.
"""

import json
import random
import re
import sys
from collections import defaultdict
from pathlib import Path

import jiwer
import numpy as np
import soundfile as sf
from sklearn.metrics import roc_auc_score

SR = 16_000
LEAD, PAUSE, TAIL = 2.0, 3.0, 2.0
STEP_SAMPLES = {"gigaam": 640, "silero": 480, "earshot": 256}
rng = np.random.default_rng(7)


def db(x):
    return 10 ** (x / 20)


def level(x, target_db):
    """Scale to a loudness in dBFS, measured on the non-silent part."""
    loud = x[np.abs(x) > np.abs(x).max() * 0.05]
    return x * db(target_db) / np.sqrt(np.mean(loud**2) + 1e-12)


def read(path):
    audio, sr = sf.read(path, dtype="float32", always_2d=True)
    audio = audio.mean(axis=1)
    if sr != SR:
        n = int(len(audio) * SR / sr)
        # Low-pass by FFT truncation, then resample.
        spectrum = np.fft.rfft(audio)[: n // 2 + 1]
        audio = np.fft.irfft(spectrum, n).astype("float32") * n / len(audio)
    return audio


def noise_bed(path, n):
    clip = read(path)
    start = rng.integers(len(clip))
    return np.roll(np.tile(clip, n // len(clip) + 2), -start)[:n]


# (name, speech dBFS, noise dBFS); None = only a quiet room floor at -70 dBFS.
CONDITIONS = [
    ("quiet_room", -25, None),
    ("whisper_level", -48, None),
    ("noise_15db", -25, -40),
    ("noise_5db", -25, -30),
]


def build(tsv, noise_dir, out):
    out.mkdir(parents=True, exist_ok=True)
    rows = [line.split("\t") for line in Path(tsv).read_text().splitlines() if line]
    random.Random(7).shuffle(rows)
    noises = sorted(noise_dir.glob("*.wav"))
    refs = {}

    def save(name, audio, text):
        floor = rng.normal(0, db(-70), len(audio))
        sf.write(out / f"{name}.wav", np.clip(audio + floor, -1, 1), SR, "PCM_16")
        refs[name] = text

    def gap(secs):
        return np.zeros(int(secs * SR))

    for i in range(0, len(rows) - 1, 2):
        (wav_a, text_a), (wav_b, text_b) = rows[i], rows[i + 1]
        for name, speech_db, noise_db in CONDITIONS:
            speech = np.concatenate(
                [
                    gap(LEAD),
                    level(read(wav_a), speech_db),
                    gap(PAUSE),
                    level(read(wav_b), speech_db),
                    gap(TAIL),
                ]
            )
            if noise_db is not None:
                bed = noise_bed(noises[i // 2 % len(noises)], len(speech))
                speech = speech + level(bed, noise_db)
            save(f"{name}-{i // 2:04}", speech, f"{text_a} {text_b}")
    for i, path in enumerate(noises):
        save(f"noise_only-{i:04}", level(noise_bed(path, 8 * SR), -35), "")
    (out / "refs.json").write_text(json.dumps(refs, ensure_ascii=False))
    print(len(refs), "recordings")


def words(text):
    text = text.lower().replace("ё", "е")
    return re.sub(r"[^\w\s]", " ", text).split()


def score(out):
    refs = json.loads((out / "refs.json").read_text())
    rows = [json.loads(line) for line in (out / "results.jsonl").open()]
    stats = defaultdict(lambda: defaultdict(float))
    per_file = defaultdict(dict)
    for row in rows:
        condition = row["file"].rsplit("-", 1)[0]
        ref, hyp = words(refs[row["file"]]), words(row["text"])
        s = stats[condition, row["detector"]]
        s["files"] += 1
        s["kept"] += row["kept_secs"]
        s["ms"] += row["vad_ms"]
        if ref:
            r = jiwer.process_words(" ".join(ref), " ".join(hyp) or "∅")
            errors = r.substitutions + r.deletions + r.insertions
            s["ref"] += len(ref)
            s["err"] += errors
            s["del"] += r.deletions
            s["ins"] += r.insertions
            per_file[condition, row["detector"]][row["file"]] = (errors, len(ref))
        else:
            s["texts"] += bool(hyp)
            s["ins"] += len(hyp)
    print(f"{'condition':14} {'detector':8} {'WER%':>6} {'lost%':>6} {'added':>6} {'kept s':>7} {'VAD ms':>7}")
    for (condition, detector), s in stats.items():
        n = s["files"]
        if s["ref"]:
            wer, lost = 100 * s["err"] / s["ref"], 100 * s["del"] / s["ref"]
            head = f"{wer:6.2f} {lost:6.2f} {s['ins']:6.0f}"
        else:
            head = f"{'':6} {'':6} {s['ins']:6.0f}"
        extra = "" if s["ref"] else f"  text in {s['texts']:.0f}/{n:.0f} files"
        print(f"{condition:14} {detector:8} {head} {s['kept'] / n:7.2f} {s['ms'] / n:7.1f}{extra}")

    # Paired bootstrap over files: is GigaAM's WER really different?
    print("\nWER difference to gigaam, 95% interval (positive = gigaam better)")
    for condition in dict.fromkeys(c for c, _ in per_file):
        base = per_file[condition, "gigaam"]
        files = list(base)
        for other in ("none", "silero", "earshot"):
            pairs = np.array(
                [(per_file[condition, other][f][0] - base[f][0], base[f][1]) for f in files]
            )
            picks = rng.integers(len(files), size=(4000, len(files)))
            d = 100 * pairs[picks, 0].sum(axis=1) / pairs[picks, 1].sum(axis=1)
            lo, hi = np.percentile(d, [2.5, 97.5])
            mean = 100 * pairs[:, 0].sum() / pairs[:, 1].sum()
            print(f"{condition:14} vs {other:8} {mean:+6.2f}  [{lo:+.2f}, {hi:+.2f}]")


def auc(folder):
    labels, scores = [], defaultdict(list)
    for path in sorted(folder.glob("*.json")):
        n = sf.info(path.with_suffix(".wav")).frames // 160
        speech = np.zeros(n, bool)
        for start, end in json.loads(path.read_text()):
            speech[int(start * 100) : int(end * 100)] = True
        labels.append(speech)
        centers = np.arange(n) * 160 + 80
        for detector, step in STEP_SAMPLES.items():
            raw = np.fromfile(path.with_suffix(f".{detector}.f32"), "<f4")
            scores[detector].append(raw[np.minimum(centers // step, len(raw) - 1)])
    y = np.concatenate(labels)
    print(f"{len(labels)} files, {len(y) / 360_000:.1f} h, speech {100 * y.mean():.0f}%")
    for detector, parts in scores.items():
        print(f"{detector:8} ROC-AUC {roc_auc_score(y, np.concatenate(parts)):.4f}")


command, args = sys.argv[1], [Path(a) for a in sys.argv[2:]]
{"build": build, "score": score, "auc": auc}[command](*args)
