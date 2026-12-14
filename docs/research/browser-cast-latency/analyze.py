# Reads a run of crates/hird-hub/tests/target_browser_latency.rs: decodes the marker in each
# JPEG to the move it shows, and prints fps, frame size and input-to-picture p50/p95.
# usage: python3 analyze.py <HIRD_CAST_OUT>  (needs Pillow)
import json,sys,glob,os
from PIL import Image
d=sys.argv[1]; J=json.load(open(d+"/frames.json"))
sends={s["i"]:s for s in J["sends"]}
files=sorted(glob.glob(d+"/*.jpg")); lat=[]; lastI=None
# A tile-picture run (HIRD_CAST_PICTURES=1) records the marker's colour in each frame instead.
tiles=J["state"]=="tiles"
for f,meta in zip(J["frames"] if tiles else files,J["frames"]):
    if tiles:
        w,h=meta["w"],meta["h"]; r,g,b=meta["rgb"]
    else:
        im=Image.open(f).convert("RGB"); w,h=im.size
        sx=w/J["viewport"]["width"]
        r,g,b=im.getpixel((int(20*sx),int(20*sx)))
    # find i with i&255==r and (i*37)&255==g approx
    best=None
    for i in range(250):
        e=abs((i&255)-r)+abs(((i*37)&255)-g)
        if best is None or e<best[0]: best=(e,i)
    if best[0]<24 and best[1] in sends and best[1]!=lastI:
        lastI=best[1]; lat.append(meta["arrive"]-sends[best[1]]["t"])
    meta["px"]=f"{w}x{h}"
fr=J["frames"]; span=(fr[-1]["arrive"]-fr[0]["arrive"])/1000 if len(fr)>1 else 0
inwin=[f for f in fr if f["arrive"]<J["sends"][-1]["t"]+500]
lat.sort()
p=lambda q: lat[min(len(lat)-1,int(q*len(lat)))] if lat else float('nan')
dur=(J["sends"][-1]["t"]-J["sends"][0]["t"])/1000
print(f'{J["state"]:7} {J["link"]:6} vp={J["viewport"]["width"]}x{J["viewport"]["height"]}@{J["viewport"]["scale"]} px={fr[0]["px"] if fr else "-"} frames_during_motion={len(inwin)} fps={len(inwin)/dur:.1f} avgKB={sum(f["bytes"] for f in fr)/max(1,len(fr))/1024:.1f} input->photon p50={p(.5):.0f} p95={p(.95):.0f} n={len(lat)}')
