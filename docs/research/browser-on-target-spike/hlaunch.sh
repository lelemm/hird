#!/bin/sh
# usage: hlaunch.sh <logfile> <bin> args...  — run on workspace 2 (SPIKE), silently, with throwaway HOME
log=$1; shift
f=/tmp/bspike/run-$(date +%s%N).sh
echo "export HOME=/tmp/bspike/home-hypr XDG_CONFIG_HOME=/tmp/bspike/home-hypr/.config XDG_CACHE_HOME=/tmp/bspike/home-hypr/.cache; exec $* >$log 2>&1" > $f
mkdir -p /tmp/bspike/home-hypr
hyprctl eval "hl.exec_cmd('sh $f', { workspace = '2 silent' })"
