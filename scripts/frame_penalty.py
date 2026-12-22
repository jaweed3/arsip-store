#!/usr/bin/env python3
"""Measure the size penalty of seekable (independent-frame) Zstd.

Question it answers, for arsip-store PR 6: if files >32 MB are stored
as independent Zstd frames of N MiB (so range-reads decompress one
frame, not the whole blob), how many extra bytes does that cost
versus one whole-file Zstd stream, for N in {1, 2, 4, 8} MiB?

Stats only: reads files on the machine that owns them, writes one
JSON with aggregates. No filenames, paths, or document content leave
the machine. Run it where the corpus lives, e.g. on the repository VM:

    nice -n 10 python3 frame_penalty.py /var/lib/repo/documents \
        --min-mb 32 --sample 60 --out frame_penalty.json

Sampling is stratified by file size (equal counts per size quantile)
with a fixed seed, so the sample is reproducible and not just the
largest files. Each sampled file is read once; the same bytes feed
the whole-file compressor and every frame-size compressor.

Requires the `zstandard` module (present where corpus_analyze ran).
Memory use is bounded by the largest frame size.
"""

import argparse
import json
import os
import random
import statistics
import sys

try:
    import zstandard
except ImportError:
    sys.exit("needs the `zstandard` module: pip install zstandard")

MIB = 1024 * 1024


class CountingSink:
    def __init__(self):
        self.n = 0

    def write(self, data):
        self.n += len(data)
        return len(data)

    def flush(self):
        pass


def measure_file(path, frame_sizes_mib, level=1):
    """Return (raw, whole, {frame_mib: framed_total}) byte counts."""
    max_frame = max(frame_sizes_mib) * MIB
    whole_sink = CountingSink()
    whole_writer = zstandard.ZstdCompressor(level=level).stream_writer(
        whole_sink, closefd=False
    )
    frame_totals = {m: 0 for m in frame_sizes_mib}
    frame_bufs = {m: bytearray() for m in frame_sizes_mib}
    raw = 0

    def flush_frame(mib):
        buf = frame_bufs[mib]
        if buf:
            frame_totals[mib] += len(
                zstandard.ZstdCompressor(level=level).compress(bytes(buf))
            )
            buf.clear()

    with open(path, "rb") as fh:
        while True:
            chunk = fh.read(max_frame)
            if not chunk:
                break
            raw += len(chunk)
            whole_writer.write(chunk)
            for mib in frame_sizes_mib:
                buf = frame_bufs[mib]
                buf += chunk
                limit = mib * MIB
                while len(buf) >= limit:
                    frame_totals[mib] += len(
                        zstandard.ZstdCompressor(level=level).compress(
                            bytes(buf[:limit])
                        )
                    )
                    del buf[:limit]
    whole_writer.close()
    for mib in frame_sizes_mib:
        flush_frame(mib)
    return raw, whole_sink.n, frame_totals


def collect(root, min_bytes):
    found = []
    for dirpath, _dirs, names in os.walk(root):
        for name in names:
            if not name.lower().endswith(".pdf"):
                continue
            path = os.path.join(dirpath, name)
            try:
                size = os.path.getsize(path)
            except OSError:
                continue
            if size >= min_bytes:
                found.append((size, path))
    return found


def stratified_sample(found, sample, seed):
    if len(found) <= sample:
        return found
    found = sorted(found)
    rng = random.Random(seed)
    picked = []
    buckets = 6
    per = sample // buckets
    for b in range(buckets):
        lo = b * len(found) // buckets
        hi = (b + 1) * len(found) // buckets
        take = per if b < buckets - 1 else sample - per * (buckets - 1)
        picked.extend(rng.sample(found[lo:hi], min(take, hi - lo)))
    return picked


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("root", help="directory holding the corpus")
    ap.add_argument("--min-mb", type=int, default=32)
    ap.add_argument("--sample", type=int, default=60)
    ap.add_argument("--seed", type=int, default=42)
    ap.add_argument("--frames", default="1,2,4,8",
                    help="frame sizes in MiB, comma-separated")
    ap.add_argument("--out", default="frame_penalty.json")
    args = ap.parse_args()

    frame_sizes = sorted(int(x) for x in args.frames.split(","))
    found = collect(args.root, args.min_mb * MIB)
    if not found:
        sys.exit(f"no PDFs >= {args.min_mb} MiB under {args.root}")
    picked = stratified_sample(found, args.sample, args.seed)
    print(f"{len(found)} PDFs >= {args.min_mb} MiB; measuring {len(picked)}")

    per_file = []
    for i, (size, path) in enumerate(picked, 1):
        try:
            raw, whole, framed = measure_file(path, frame_sizes)
        except OSError as exc:
            print(f"  skip unreadable file ({exc.strerror})")
            continue
        per_file.append({"raw": raw, "whole": whole, "framed": framed})
        print(f"  {i}/{len(picked)} raw={raw / MIB:.1f} MiB "
              f"whole={whole / MIB:.2f} MiB")

    total_raw = sum(f["raw"] for f in per_file)
    total_whole = sum(f["whole"] for f in per_file)
    summary = {}
    for mib in frame_sizes:
        total_framed = sum(f["framed"][mib] for f in per_file)
        penalties = [
            (f["framed"][mib] - f["whole"]) / f["whole"] * 100
            for f in per_file if f["whole"]
        ]
        penalties.sort()
        summary[f"frame_{mib}mib"] = {
            "total_framed_bytes": total_framed,
            "penalty_bytes": total_framed - total_whole,
            "penalty_pct_of_whole": round(
                (total_framed - total_whole) / total_whole * 100, 3),
            "penalty_pct_of_raw": round(
                (total_framed - total_whole) / total_raw * 100, 3),
            "per_file_penalty_pct_median": round(
                statistics.median(penalties), 3),
            "per_file_penalty_pct_p90": round(
                penalties[int(len(penalties) * 0.9)], 3),
        }

    result = {
        "eligible_files": len(found),
        "measured_files": len(per_file),
        "min_mb": args.min_mb,
        "sample_seed": args.seed,
        "total_raw_bytes": total_raw,
        "total_whole_zstd1_bytes": total_whole,
        "whole_saving_pct": round(
            (1 - total_whole / total_raw) * 100, 2),
        "frames": summary,
    }
    with open(args.out, "w") as fh:
        json.dump(result, fh, indent=2)
    print(json.dumps(result, indent=2))
    print(f"wrote {args.out} (aggregates only, no filenames)")


if __name__ == "__main__":
    main()
