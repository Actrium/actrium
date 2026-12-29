#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "$script_dir/../.." && pwd)"
source_png="$repo_root/ios/Actrium/Resources/actrium-logo.icon/Assets/Actrium 2.png"

command -v python3 >/dev/null || { echo "Missing python3" >&2; exit 1; }
[[ -f "$source_png" ]] || { echo "Missing source artwork: $source_png" >&2; exit 1; }

python3 - "$repo_root" "$source_png" <<'PY'
import json
import os
import sys
from PIL import Image

repo_root, source_png = sys.argv[1], sys.argv[2]
base = Image.open(source_png).convert("RGBA")


def composite_on_white(size: int, inset_scale: float = 0.85) -> Image.Image:
    """Match iOS icon.json: 0.85-scaled mark centered on an opaque white plate."""
    canvas = Image.new("RGBA", (size, size), (255, 255, 255, 255))
    mark_size = max(1, round(size * inset_scale))
    mark = base.resize((mark_size, mark_size), Image.Resampling.LANCZOS)
    offset = (size - mark_size) // 2
    canvas.alpha_composite(mark, (offset, offset))
    return canvas


mac_icon_dir = os.path.join(repo_root, "macos/Actrium/Assets.xcassets/AppIcon.appiconset")
os.makedirs(mac_icon_dir, exist_ok=True)
for size in (16, 32, 64, 128, 256, 512, 1024):
    composite_on_white(size).save(
        os.path.join(mac_icon_dir, f"icon-{size}.png"),
        format="PNG",
        optimize=True,
    )

images = []
for size in (16, 32, 128, 256, 512):
    for scale in (1, 2):
        images.append({
            "filename": f"icon-{size * scale}.png",
            "idiom": "mac",
            "scale": f"{scale}x",
            "size": f"{size}x{size}",
        })
with open(os.path.join(mac_icon_dir, "Contents.json"), "w", encoding="utf-8") as output:
    json.dump({"images": images, "info": {"author": "xcode", "version": 1}}, output, indent=2)
    output.write("\n")

android_res = os.path.join(repo_root, "android/android/app/src/main/res")
for density, size in (("mdpi", 48), ("hdpi", 72), ("xhdpi", 96), ("xxhdpi", 144), ("xxxhdpi", 192)):
    out_dir = os.path.join(android_res, f"mipmap-{density}")
    os.makedirs(out_dir, exist_ok=True)
    composite_on_white(size).convert("RGB").save(
        os.path.join(out_dir, "ic_launcher.png"),
        format="PNG",
        optimize=True,
    )

windows_icon_dir = os.path.join(repo_root, "windows/assets")
os.makedirs(windows_icon_dir, exist_ok=True)
ico_sizes = [(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]
win_master = composite_on_white(256)
win_master.save(os.path.join(windows_icon_dir, "Actrium.ico"), format="ICO", sizes=ico_sizes)
PY
