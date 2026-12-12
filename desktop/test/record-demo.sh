#!/bin/sh
# Record the real demo screens and assemble a silent, looping walkthrough.
# Run from desktop/ after npm ci. Use xvfb-run on a headless Linux host.
set -eu
cd "$(dirname "$0")/.."
frames=$(mktemp -d)
trap 'rm -rf "$frames"' EXIT
export SUI_DEMO_DIR="$frames"
npm run demo -- "$@"
images=../docs/images
mkdir -p "$images"
for shot in mission review mcp settings permissions; do
  cp "$frames/$shot.png" "$images/$shot.png"
done
cat > "$frames/screens" <<'TIMES'
file 'start.png'
duration 1.8
file 'options.png'
duration 2.4
file 'workers.png'
duration 1.6
file 'audit.png'
duration 1.2
file 'mission.png'
duration 2.4
file 'review.png'
duration 2.8
file 'review.png'
TIMES
ffmpeg -hide_banner -loglevel error -y -f concat -safe 1 -i "$frames/screens" \
  -filter_complex '[0:v]fps=5,split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle' \
  -loop 0 "$images/mission.gif"
npm run demo -- "$@" --background
cp "$frames/options.png" "$images/mission-options.png"
cp "$frames/background.png" "$images/background.png"
