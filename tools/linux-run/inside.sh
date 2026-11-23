#!/bin/sh
# Runs inside the container (see run.sh): builds each example per GPU
# backend, then launches it in each session, screenshots its window after
# $SETTLE seconds, and checks the picture is not one flat colour.
set -u
export XDG_RUNTIME_DIR=/tmp/xdg
mkdir -p "$XDG_RUNTIME_DIR" && chmod 700 "$XDG_RUNTIME_DIR"
failed=0
report() { echo "$1" | tee -a /out/summary.txt; }
: > /out/summary.txt

# A release build as fast as one, without the link-time optimization whose
# link a small VM cannot hold in memory.
export CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16

features() { [ "$1" = gles ] && echo "--features viso/gles" || echo ""; }

for gpu in $GPUS; do
  for ex in $EXAMPLES; do
    log=/out/build-$ex-$gpu.log
    # The example's own crate (its views lowered to Rust can be large) at a
    # lighter optimization, the framework at the release one; three jobs at a
    # time so the VM's memory holds them.
    if ! cargo build --release -j 3 -p "viso-example-$ex" $(features "$gpu") \
        --config "profile.release.package.viso-example-$ex.opt-level=1" >"$log" 2>&1; then
      report "FAIL build $ex $gpu (see $log)"; failed=1; continue
    fi
    cp "/target/release/viso-example-$ex" "/tmp/$ex-$gpu"
  done
done

# Starts the session's display server; sets the variables an app finds it by.
start_x11() {
  Xvfb :9 -screen 0 1280x800x24 -nolisten tcp >/tmp/xvfb.log 2>&1 &
  server=$!
  export DISPLAY=:9 VISO_SESSION=x11
  unset WAYLAND_DISPLAY
  for _ in $(seq 50); do xdpyinfo >/dev/null 2>&1 && return 0; sleep 0.1; done
  return 1
}
start_wayland() {
  mkdir -p /tmp/sway
  printf 'output HEADLESS-1 resolution 1280x800\ndefault_border none\n' > /tmp/sway/config
  WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
    sway -c /tmp/sway/config >/tmp/sway.log 2>&1 &
  server=$!
  unset DISPLAY
  export VISO_SESSION=wayland
  for _ in $(seq 50); do
    s=$(ls "$XDG_RUNTIME_DIR" 2>/dev/null | grep '^wayland-[0-9]*$' | head -n1)
    [ -n "$s" ] && export WAYLAND_DISPLAY=$s && return 0
    sleep 0.1
  done
  return 1
}
shot() {
  if [ "$1" = x11 ]; then import -window root "$2"; else grim "$2"; fi
}

for session in $SESSIONS; do
  for gpu in $GPUS; do
    for ex in $EXAMPLES; do
      bin=/tmp/$ex-$gpu
      [ -x "$bin" ] || continue
      name=$ex-$session-$gpu
      if ! "start_$session"; then
        report "FAIL $name: the $session server did not start"; failed=1; continue
      fi
      (cd "/src/examples/$ex" && exec "$bin") >"/out/$name.log" 2>&1 &
      app=$!
      sleep "$SETTLE"
      if ! kill -0 "$app" 2>/dev/null; then
        wait "$app"; code=$?
        report "FAIL $name: exited $code before its screenshot (see $name.log)"; failed=1
      else
        shot "$session" "/out/$name.png"
        kill "$app"; wait "$app" 2>/dev/null
        # A window that drew is more than one flat colour.
        spread=$(convert "/out/$name.png" -colorspace gray -format '%[fx:standard_deviation]' info:)
        if awk "BEGIN{exit !($spread > 0.01)}"; then
          report "ok   $name (spread $spread)"
        else
          report "FAIL $name: the screen is one colour (spread $spread)"; failed=1
        fi
      fi
      kill "$server" 2>/dev/null; wait "$server" 2>/dev/null
      rm -f "$XDG_RUNTIME_DIR"/wayland-* /tmp/.X9-lock
    done
  done
done
exit $failed
