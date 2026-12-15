#!/bin/sh
# $1 = extra flags for the cast browser ("" or the anti-throttling set)
rm -f /tmp/bspike/hc.log /tmp/bspike/hv.log
./hlaunch.sh /tmp/bspike/hc.log /usr/bin/google-chrome-stable --remote-debugging-port=0 --user-data-dir=/tmp/bspike/ud-cast-$2 --no-first-run --no-default-browser-check $1 about:blank >/dev/null; sleep 4
WS=$(grep -o 'ws://.*' hc.log); (node watch.mjs $WS 16 > w5.log 2>&1 &); sleep 4
echo "$(date -u +%T) >> cover: second browser on workspace 2, fullscreen"
./hlaunch.sh /tmp/bspike/hv.log /usr/bin/google-chrome-stable --remote-debugging-port=0 --user-data-dir=/tmp/bspike/ud-cover --no-first-run --no-default-browser-check about:blank >/dev/null; sleep 3
WS2=$(grep -o 'ws://.*' hv.log)
node -e "import('./cdp.mjs').then(async({Cdp})=>{const c=await new Cdp('$WS2').open();const t=(await c.send('Target.getTargets')).targetInfos.find(x=>x.type==='page');const {windowId}=await c.send('Browser.getWindowForTarget',{targetId:t.targetId});await c.send('Browser.setWindowBounds',{windowId,bounds:{windowState:'fullscreen'}});process.exit(0)})"
sleep 1; echo "$(date -u +%T) >> clients $(hyprctl clients -j | python3 -c 'import json,sys;print([(c["workspace"]["name"],c["fullscreen"],c["size"]) for c in json.load(sys.stdin) if c["class"]=="google-chrome"])')"
sleep 4; echo "$(date -u +%T) >> uncover"; ./killdir.sh ud-cover
sleep 6; cat w5.log | grep -v '^{'
