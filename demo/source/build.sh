#!/bin/sh
# Render ../reclaim-demo.mp4 from comp.html, data.js and audio.mjs. Needs Node, ffmpeg, and
# Playwright's headless Chromium (npx playwright install chromium-headless-shell).
# If data.js is only a few lines long, fetch it first: git lfs pull --include=demo --exclude=""
set -e
cd "$(dirname "$0")"
node audio.mjs
rm -rf frames
node render.mjs frames
ffmpeg -y -v error -framerate 30 -i frames/%05d.png -i music.wav \
  -af loudnorm=I=-15:TP=-1.5:LRA=11,aresample=48000 \
  -c:v libx264 -preset slow -crf 16 -pix_fmt yuv420p -profile:v high \
  -colorspace bt709 -color_primaries bt709 -color_trc bt709 \
  -vf scale=out_color_matrix=bt709:out_range=tv \
  -c:a aac -b:a 192k -shortest -movflags +faststart ../reclaim-demo.mp4
rm -rf frames music.wav
