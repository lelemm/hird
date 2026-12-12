#!/bin/sh
# Logs and undoes any move of focus to the SPIKE monitor while experiments run.
while [ -e /tmp/bspike/guard.on ]; do
  f=$(hyprctl monitors -j | python3 -c 'import json,sys;print([m["name"] for m in json.load(sys.stdin) if m["focused"]][0])')
  if [ "$f" != "DP-1" ]; then echo "$(date +%T) focus went to $f; returned" >> /tmp/bspike/guard.log; hyprctl dispatch 'hl.dsp.focus({ monitor = "DP-1" })' >/dev/null; fi
  sleep 0.2
done
