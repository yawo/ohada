#!/usr/bin/env python3
"""Vérifie les rendus : durée, dimensions, codecs, poids (issue #183)."""
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ATTENDUS = {
    "ohada-pilote-9x16.mp4": (1080, 1920),
    "ohada-pilote-16x9.mp4": (1920, 1080),
}


def main() -> int:
    ok = True
    for nom, (w, h) in ATTENDUS.items():
        f = ROOT / "rendu" / nom
        if not f.exists():
            print(f"MANQUANT {f}")
            ok = False
            continue
        probe = subprocess.run(
            ["ffprobe", "-v", "error", "-show_streams", "-show_format",
             "-of", "json", str(f)],
            capture_output=True, text=True, check=True)
        data = json.loads(probe.stdout)
        video = next(s for s in data["streams"] if s["codec_type"] == "video")
        audio = next(s for s in data["streams"] if s["codec_type"] == "audio")
        duree = float(data["format"]["duration"])
        poids = f.stat().st_size / 1e6
        checks = {
            "dimensions": (video["width"], video["height"]) == (w, h),
            "codec vidéo h264": video["codec_name"] == "h264",
            "codec audio aac": audio["codec_name"] == "aac",
            "durée 75-80 s": 75 <= duree <= 80,
            "poids ≤ 16 Mo": poids <= 16,
        }
        print(f"{nom} : {video['width']}x{video['height']} "
              f"{video['codec_name']}/{audio['codec_name']} "
              f"{duree:.1f} s, {poids:.2f} Mo")
        for label, passed in checks.items():
            print(f"  {'OK ' if passed else 'KO '} {label}")
            ok = ok and passed
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
