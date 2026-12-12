#!/bin/sh
B=$1; BIN=/usr/bin/$2
L=/tmp/bspike/p2-$B; rm -f $L-*.log
show() { sleep 5; echo "-- $1"; grep -hE 'DevTools|debug|Opening in existing|existing browser|data dir' $2 | cut -c1-170; echo "   procs with this dir: $(pgrep -fc "user-data-dir=$3 " ) port-listen: $(ss -ltnp 2>/dev/null | grep -c chrome\\\|msedge)"; }
./hlaunch.sh $L-a.log $BIN --remote-debugging-port=0 --no-first-run --no-default-browser-check about:blank >/dev/null
show "A windowed, no --user-data-dir (default folder), with port" $L-a.log x
./reap.sh >/dev/null; sleep 1
D=/tmp/bspike/ud-open-$B
./hlaunch.sh $L-b.log $BIN --user-data-dir=$D --no-first-run --no-default-browser-check about:blank >/dev/null
show "B windowed, profile D, no debugging" $L-b.log $D
./hlaunch.sh $L-c.log $BIN --user-data-dir=$D --remote-debugging-port=0 --no-first-run about:blank >/dev/null
show "C second launch on open profile D with --remote-debugging-port" $L-c.log $D
env HOME=/tmp/bspike/home-hypr $BIN --headless=new --user-data-dir=$D --remote-debugging-port=0 about:blank > $L-d.log 2>&1 &
show "D headless launch on profile D open in a window" $L-d.log $D
./reap.sh >/dev/null; sleep 1
./hlaunch.sh $L-e.log $BIN --user-data-dir=$D --remote-debugging-port=0 --no-first-run about:blank >/dev/null
show "E windowed profile D with port (first)" $L-e.log $D
./hlaunch.sh $L-f.log $BIN --user-data-dir=$D --remote-debugging-port=0 --no-first-run https://example.invalid/ >/dev/null
show "F second windowed launch on D with port" $L-f.log $D
./reap.sh >/dev/null
