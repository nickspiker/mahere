#!/bin/sh
# After a publish into data/published: the route bundles (mahere-route-bundles) and the coverage (mahere-coverage, which cells finer than the planet's depth exist) made again and uploaded, the bundles that changed and the coverage. Copy, never sync.
# Nick 2026-11-29: "The massive 404's are fucking annoying": a device asks the bucket for no cell the coverage does not list, so a cell published without its coverage uploaded is one no device fetches.
set -e
cd "$(dirname "$0")/.."
PUB=${1:-data/published}
cargo build --release -q -p mahere-tiles --bin mahere-route-bundles --bin mahere-coverage
LIST=$(mktemp)
target/release/mahere-route-bundles "$PUB" --changed "$LIST"
target/release/mahere-coverage "$PUB"
echo base/coverage.vsf >> "$LIST"
echo "uploading $(wc -l < "$LIST") files"
rclone copy "$PUB" r2:holdmyoscilloscope/mahere/cells --files-from "$LIST" --no-traverse --checksum \
    --header-upload Cache-Control:max-age=300 --header-upload Content-Type:application/octet-stream \
    --transfers 32 --checkers 32 --retries 10 --low-level-retries 20
rm -f "$LIST"
