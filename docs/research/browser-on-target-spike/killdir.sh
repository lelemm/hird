#!/bin/sh
for p in $(pgrep -f "user-data-dir=/tmp/bspike/$1( |$)"); do kill $p 2>/dev/null; done
