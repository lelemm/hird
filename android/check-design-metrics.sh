#!/usr/bin/env bash
set -euo pipefail

repo_dir=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
base_revision=${1:-$(git -C "$repo_dir" merge-base HEAD main)}

git -C "$repo_dir" diff --no-color --no-ext-diff --unified=0 "$base_revision" -- \
    ':(glob)android/app/src/main/java/dev/yaac/android/ui/**/*.kt' \
    'android/app/src/main/java/dev/yaac/android/MainActivity.kt' |
awk '
    /^\+\+\+ b\// { path = substr($0, 7); next }
    /^@@ / {
        match($0, /\+[0-9]+/)
        line = substr($0, RSTART + 1, RLENGTH - 1) + 0
        next
    }
    /^\+/ {
        if ($0 ~ /[0-9][fF]?\.(dp|sp)([^[:alnum:]_]|$)/) {
            print path ":" line ": use a named design metric" > "/dev/stderr"
            failed = 1
        }
        line++
    }
    END { exit failed }
'
