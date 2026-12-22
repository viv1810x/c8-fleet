#!/bin/bash
# Turns the pictures from make-shots.sh into the website's image files (website/img/*.webp).
# Usage: packaging/make-site-images.sh <folder with the pictures>
set -e
ROOT=$(cd "$(dirname "$0")/.." && pwd)
P=${1:?say where the pictures are: packaging/make-site-images.sh <folder>}
W=$ROOT/website/img
mkdir -p "$W"
web() { ffmpeg -loglevel error -y -i "$P/$1.png" -vf "$3" -c:v libwebp -quality 88 -compression_level 6 "$W/$2.webp"; }
web w01-computer computer-wide "crop=2560:1600:0:0,scale=1600:-1:flags=lanczos"
web w02-printer printer-wide "scale=1600:-1:flags=lanczos"
for pair in p01-computers:phone-computers p02-computer:phone-computer p04-printing:phone-printing p05-model:phone-model \
            p06-printers:phone-printers p07-settings:phone-settings p08-away:phone-away; do
  web "${pair%%:*}" "${pair##*:}" "scale=540:-1:flags=lanczos"
done
ls -la "$W" | awk 'NR>1 && $5>0 {print $5, $NF}'
