#!/bin/bash
# Draws the two banners from the pictures of make-shots.sh:
#   website/img/social.png   1200 x 630, what a link to the website shows when it is shared
#   <out>/feature-graphic.png 1024 x 500, the banner Google Play asks for
# Usage: packaging/make-graphics.sh <folder with the pictures> <folder for the Play banner>
set -e
ROOT=$(cd "$(dirname "$0")/.." && pwd)
P=$(cd "${1:?the folder with the pictures}" && pwd)
OUT=${2:?the folder for the Play banner}
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
CHROME=${CHROME:-google-chrome-stable}

page() { # <file> <width> <height> <headline size> <what the small line says>
cat >"$T/$1.html" <<EOF
<!DOCTYPE html><meta charset="utf-8">
<style>
html,body{margin:0;width:$2px;height:$3px;overflow:hidden;background:#0b0c0f;color:#f2f4f8;font-family:system-ui,"Noto Sans",sans-serif}
.l{position:absolute;left:6.2%;top:0;bottom:0;width:41%;display:flex;flex-direction:column;justify-content:center}
.logo{display:flex;align-items:center;gap:16px;font-weight:760;font-size:$(($4 * 62 / 100))px;margin-bottom:26px}
.logo img{width:$(($4 * 105 / 100))px;height:$(($4 * 105 / 100))px;border-radius:24%}
h1{margin:0;font-size:$4px;line-height:1.06;letter-spacing:-1.4px;font-weight:780}
h1 em{font-style:normal;color:#5b8cff}
p{margin:20px 0 0;font-size:$(($4 * 42 / 100))px;color:#a8b0be}
.d{position:absolute;left:52%;top:13%;width:62%;border-radius:14px;box-shadow:0 30px 80px #000c,0 0 0 1px #ffffff1c}
.p{position:absolute;left:47%;bottom:-9%;width:19.5%;border-radius:22px;border:5px solid #23262e;box-shadow:0 26px 60px #000d}
</style>
<div class="l"><div class="logo"><img src="file://$ROOT/website/icon.png">Fleet</div><h1>All your machines, <em>in your pocket.</em></h1><p>$5</p></div>
<img class="d" src="file://$P/w02-printer.png"><img class="p" src="file://$P/p01-computers.png">
EOF
"$CHROME" --headless=new --no-first-run --hide-scrollbars --force-device-scale-factor=1 --user-data-dir="$T/chrome" \
  --window-size=$2,$3 --screenshot="$T/$1.png" "file://$T/$1.html" >/dev/null 2>&1
}

page social 1200 630 54 "Computers · Servers · 3D printers"
page feature 1024 500 46 "Computers · Servers · 3D printers"
cp "$T/social.png" "$ROOT/website/img/social.png"
cp "$T/feature.png" "$OUT/feature-graphic.png"
echo "website/img/social.png"
echo "$OUT/feature-graphic.png"
