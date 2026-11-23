#!/bin/sh
# Launch Viso examples in a Linux container under X11 (Xvfb) and Wayland
# (headless sway), on Vulkan (lavapipe) and GLES (llvmpipe), screenshot each
# window and check it drew. Works with podman or docker on any host.
#
#   tools/linux-run/run.sh                     # every example below, both sessions
#   EXAMPLES="00-minimal" SESSIONS=x11 GPUS=vulkan tools/linux-run/run.sh
#
# The gallery's crate needs a VM of ~10 GiB to compile (`podman machine set
# --memory 11264`); the others build in 6.
#
# Screenshots and logs land in target/linux-run/. Exit status is non-zero when
# any run failed to start, crashed, or left its window blank.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
engine=${ENGINE:-$(command -v podman || command -v docker)}
image=${IMAGE:-localhost/viso-linux-run}
out="$root/target/linux-run"
mkdir -p "$out"
if ! "$engine" image exists "$image" 2>/dev/null && ! "$engine" image inspect "$image" >/dev/null 2>&1; then
  "$engine" build -t "$image" -f "$here/Containerfile" "$here"
fi
exec "$engine" run --rm \
  -v "$root:/src:ro" \
  -v viso-linux-run-target:/target \
  -v viso-linux-run-cargo:/usr/local/cargo/registry \
  -v "$out:/out" \
  -e CARGO_TARGET_DIR=/target -e CARGO_INCREMENTAL=0 \
  -e EXAMPLES="${EXAMPLES:-00-minimal gallery game3d}" \
  -e SESSIONS="${SESSIONS:-x11 wayland}" \
  -e GPUS="${GPUS:-vulkan gles}" \
  -e SETTLE="${SETTLE:-8}" \
  -w /src "$image" sh /src/tools/linux-run/inside.sh
