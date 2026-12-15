#!/bin/sh
for p in $(pgrep -f "/opt/(google|microsoft)/.*bspike"); do kill -9 $p 2>/dev/null; done
pgrep -fa "/opt/(google|microsoft)/.*bspike" | wc -l
