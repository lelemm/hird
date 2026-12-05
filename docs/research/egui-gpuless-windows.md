# HIRD on Windows without GPU passthrough

## Recommendation

**Option A. Use egui with Mesa llvmpipe through glow on Windows systems with software-only graphics.** Retain hardware renderer selection for real GPUs. Retain WPF as a compatibility choice while a non-GPU Windows 365 pilot validates the remoting path. The owner selected a single executable with explicit WGL DLL binding. The measured capture used a separate package with Mesa named opengl32.dll beside the executable. The explicit binding design below is the production route.

The 960×600 capped glow run reached its first UI pass in **157.4 ms**. At a 15 Hz spinner cadence, idle used **28.1% of one vCPU at 14.8 fps**. At the 30 fps follow-up cap, typing used **51.9% at 30.0 fps**, long-transcript scroll **53.1% at 29.8 fps**, and streaming **61.2% at 29.2 fps**. The fixture received all 50 characters, all 150 wheel steps and 98 stream ticks. Stock glow without the cap used 51.6% at idle and about 105% during typing and scrolling. WARP at the same viewport used 344% at idle and 350–400% under load at approximately 6 fps.

A separate latency-check build passed an upper bound of **33.334 ms from synthetic input enqueue to egui raw-input handling** for all 50 spaced keyboard events and the first wheel event. Its first UI pass took 158.6 ms. This measures local event dispatch in the console session. Input-to-display latency and IME or touchpad behavior remain for the RDP pilot. [Latency run receipt](results/mesa-llvmpipe-latency/receipt.json)

Vulkan lavapipe also rendered successfully. With the cap it used 33–37% idle, about 66% typing and 68% scrolling in the first capped run. Its first UI took 685 and 778 ms on two fresh-process repeats. The original launch took 2.51 s. Driver disk shader caching is excluded on Windows by the pinned Mesa Meson build. The capped launches were independent tests, so the startup variation cannot be attributed to a persistent shader cache. Egui-wgpu currently passes no persisted pipeline cache when creating its pipeline. The measured interval includes WSI, device and pipeline setup. [Mesa 26.3.1 upstream source](https://archive.mesa3d.org/mesa-26.3.1.tar.xz) · [Egui-wgpu renderer](https://github.com/emilk/egui/blob/0.37.0/crates/egui-wgpu/src/renderer.rs)

## Implementation outline

### Renderer selection and fallback

1. Preserve viable explicit choices. For Windows Auto, check a real, usable graphics device for the current session. For DXGI, enumerate adapters and ignore DXGI_ADAPTER_FLAG_SOFTWARE, including Microsoft Basic Render Driver, then validate device creation and window support. A usable hardware GL context can also qualify. An enumerated hardware device without a usable window path does not qualify. Treat virtual GPUs that actually render in hardware as eligible. A WMI display-controller label alone cannot make the decision.
2. When hardware initialization is unavailable, initialize glow on the verified app-local Mesa WGL driver. Record the actual GL_VENDOR, GL_RENDERER and GL_VERSION after creating the context. Match the returned software adapter to llvmpipe before enabling the software cadence. Ship the same D128 startup marker and Settings fallback explanation for this new lane.
3. If Mesa load, context setup or initial rendering fails, try DX12 WARP through the existing startup planner. Keep WPF available for degraded software rendering or a failed first-frame probe. Preserve current launch caps and an explicit override. Exercise a removed DLL, mismatched DLL, invalid GL context and renderer device loss in the release pilot.

### Bind every WGL call through the same module

The Windows GNU executable currently imports opengl32.dll in its PE import table. Glutin's GLUTIN_WGL_OPENGL_DLL reads an alternate module in [display.rs:51–83](https://github.com/rust-windowing/glutin/blob/v0.32.3/glutin/src/api/wgl/display.rs#L51). That does not redirect the following sites.

| Glutin 0.32.3 site | Current dispatch |
| --- | --- |
| [wgl/mod.rs:31–36](https://github.com/rust-windowing/glutin/blob/v0.32.3/glutin/src/api/wgl/mod.rs#L31) | Process-wide WGL_EXTRA initialized with the imported wglGetProcAddress. |
| [wgl/mod.rs:117–138](https://github.com/rust-windowing/glutin/blob/v0.32.3/glutin/src/api/wgl/mod.rs#L117) | Dummy context uses imported SetPixelFormat, wglCreateContext, wglMakeCurrent and wglDeleteContext. |
| [wgl/display.rs:182–193](https://github.com/rust-windowing/glutin/blob/v0.32.3/glutin/src/api/wgl/display.rs#L182) | Uses imported wglGetProcAddress first, then the chosen DLL's export lookup. |
| [wgl/context.rs:53–59](https://github.com/rust-windowing/glutin/blob/v0.32.3/glutin/src/api/wgl/context.rs#L53), [332–342](https://github.com/rust-windowing/glutin/blob/v0.32.3/glutin/src/api/wgl/context.rs#L332), [431–469](https://github.com/rust-windowing/glutin/blob/v0.32.3/glutin/src/api/wgl/context.rs#L431) | Imported context creation, sharing, current-context access, context switches and destruction. |
| [wgl/config.rs:121–133](https://github.com/rust-windowing/glutin/blob/v0.32.3/glutin/src/api/wgl/config.rs#L121), [305](https://github.com/rust-windowing/glutin/blob/v0.32.3/glutin/src/api/wgl/config.rs#L305), [532](https://github.com/rust-windowing/glutin/blob/v0.32.3/glutin/src/api/wgl/config.rs#L532), [wgl/surface.rs:210](https://github.com/rust-windowing/glutin/blob/v0.32.3/glutin/src/api/wgl/surface.rs#L210) | Imported pixel-format selection, description and setting, and default buffer swap. |

Introduce an owned WGL dispatch table per selected module and pass it to the dummy context, display, configuration, context and surface. Load the system module with a System32-constrained lookup. Load Mesa by absolute path from a dedicated installer-owned renderer directory with DLL-dependency search confined to that directory and System32. Leave the executable's own directory free of a replacement opengl32.dll so the operating-system import resolver cannot select Mesa before policy runs. Resolve the complete base WGL table with the correct Windows ABI, including pixel-format and swap operations. The staged Mesa DLL exports wglChoosePixelFormat, wglDescribePixelFormat, wglGetPixelFormat, wglSetPixelFormat and wglSwapBuffers. Load extension pointers through the selected module after binding a context, reject WGL sentinel addresses, and use export lookup on that same module for core GL functions. Replace process-global extension caching with a table tied to the chosen module/context. Keep its library handle alive until the final HGLRC, HWND surface and GL function table are released.

Audit the rebuilt executable with the PE import table and run a GPU-on/GPU-off launch in the same installed layout. Verify the native path loads the System32 module, the software path loads the intended Mesa module, and fallback releases the failed Mesa context before a system renderer starts. Budget roughly 1–2 weeks for the glutin integration and hardware regression tests, plus the Windows 365 pilot.

### Frame-cap policy

On the selected software adapter, schedule a visible spinner at 15 Hz with a time-based angle. Skip wakeups for hidden and clipped animations. Bound follow-up frames at 30 fps using a per-viewport deadline in the native event loop. Keep the input queue active and coalesce repaint requests to the next permissible deadline. Admit the first keyboard, IME, pointer button or wheel event in a new input burst immediately, including when a spinner frame just ran. The spike uses a 66 ms gap to identify a new burst. Preserve normal resize and visibility behavior and keep the timer-driven usage and unmute deadlines. The 66 ms policy is a measured spike choice for event grouping and should be checked against mouse wheels, smooth touchpad scrolling, IME and key-repeat on actual Windows.

### Packaging and CI

- The selected x64 software driver ships as one opengl32.dll of **58,366,464 bytes (55.66 MiB)**. SHA-256 is 7b3235a70bf390d6b15cd3877fa63d3bd303117f162a329ce48f7af5068a4b3b. The binary imports the Windows API set, Kernel32, User32, GDI32, Shell32, Ole32, Advapi32 and Ntdll. The published recipe links the MSVC CRT and LLVM statically. The tested WGL path needed no other shipped driver DLL or ICD. Install Mesa in a dedicated versioned subdirectory.
- The publisher archive mesa-llvmpipe-x64-26.3.1.7z is 16,312,168 bytes and contains other GL variants. Its SHA-256 is 08145a3717e0c1be0d97b74b53070f14eb39cb2f7de22f84fe20d1a581299c12. CI can pin the release and both hashes, extract only the selected DLL, and reproduce the exact input bytes. The third-party recipe at commit 73f7cfb6d2ec725d1c036c33eba62f420f87818e verifies the upstream Mesa 26.3.1 and LLVM 23.1.5 source hashes. It also applies its published patches. Building the recipe in CI is feasible. A claim of byte-identical source rebuilds requires pinning the rest of the Windows/MSVC tooling and verifying the resulting output. [Pinned release](https://github.com/mmozeiko/build-mesa/releases/tag/26.3.1) · [Pinned source recipe](https://github.com/mmozeiko/build-mesa/blob/73f7cfb6d2ec725d1c036c33eba62f420f87818e/build.cmd)
- Preserve Mesa's MIT and component-specific copyright/license notices and include the LLVM Apache-2.0 with LLVM-exception text and applicable NOTICE entries. Produce an inventory from the selected recipe's static link inputs and include the relevant third-party notices. The PE import list covers dynamic dependencies. The publisher archive did not include a notice bundle beside the DLL. [Mesa license inventory](https://docs.mesa3d.org/license.html) · [LLVM license](https://llvm.org/LICENSE.txt)

## Partial redraw alternatives

| Approach | Evidence and effort |
| --- | --- |
| **Retained framebuffer with a scissored spinner patch** | Render into a persistent offscreen texture with LoadOp::Load, restoring the previous spinner bounds and clipping new draws. Rebuild or invalidate on underlying content changes, overlapping UI, clipping, resize, theme and DPI. Ordinary wgpu swap-chain textures cannot be treated as preserved frame history. On WARP a single full-screen textured quad still cost **220% of one vCPU at 6.8 fps** or **324 CPU-ms/frame**. The clear-only control used **2.5% idle, 4 CPU-ms/frame**, yet preserved the roughly 6 fps acquisition bottleneck. A hardware copy path could differ from the sampled quad. About 1–2 weeks for a correct proof and comparison. |
| **DXGI Present1 with dirty rectangles** | Use a custom D3D11/D3D12 FLIP_SEQUENTIAL swap chain and maintain damage across the buffer ring, including copying the required intersections. Issue clipped render commands for damaged areas and pass the same dirty or scroll region to Present1. This reduces submitted work by construction. DWM and remoting can consume the metadata. The WARP and RDP savings remain unmeasured. Roughly 1–2 weeks for a one-window proof and 3–6 weeks for a robust integration. [DXGI damage rules](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/dxgi-1-2-presentation-improvements) |
| **Tiny native overlay** | A layered child HWND or DirectComposition visual can animate a spinner without redrawing the base UI. UpdateLayeredWindow updates the whole overlay; 24×24 pixels are only 0.1% of the 960×600 fixture area. Use parent client geometry, pixel-perfect DPI conversion, click-through behavior and consistent clipping when the source row moves. Keep menus, popovers, minimization and hidden states above or outside the visual. PMv2 child DPI messages support moving between scales. These rules need visual and hit-test validation in the app. About 3–5 days for one spinner proof and 2–3 weeks for lifecycle and multiple animation sites. [Layered update API](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-updatelayeredwindow) · [DPI messages](https://learn.microsoft.com/en-us/windows/win32/hidpi/wm-dpichanged-afterparent) |

## RDP validation

The capture runs exercised the console display path. Windows 365 uses an RDP display and graphics transport with separate composition and encoding. Its adapter selection and client-visible frame timing may differ. The VM can run the fixture under RDP after the capture owner coordinates the session transition for the dedicated account and confirms both session ID and WTS client protocol. Keep the existing pinned host, overlay and one-job queue guards. Repeat the same scene on the owner's non-GPU Windows 365 machine to compare app CPU, DWM/encoder CPU, present timing, input-to-display latency and WPF behavior at matched pixel size and scale.

## Scope and controls

The spike is based on `c6731c79` and uses the Windows GNU release build with the usual desktop features. The benchmark code lives only in this worktree. The libvirt domain `windows11-pro` has 8 vCPUs, 12 GiB RAM, an emulated VGA adapter with 16 MiB video memory and a SPICE console. The domain XML shows no GPU passthrough. The capture account uses the `hird-capture` overlay and Windows session 2. Results from that desktop measure host-side application costs. Windows 365 client-visible latency, encoder CPU and network traffic require an RDP capture.

The executable starts the fleet demo against HIRD's in-memory synthetic hub, loads the long parser conversation and settles for 3 seconds. Each phase runs for 5 seconds, with 1 second between phases. Idle receives no scripted input. Typing schedules 50 ASCII characters through the actual egui editor path. Scrolling schedules 150 wheel steps of three lines upward, with the pointer over the transcript. Streaming starts a demo turn and releases fixed deltas on HIRD's normal demo timer. The process uses dedicated config, data and runtime directories and exits by itself.

`cpuMs` is process user plus kernel CPU, including worker threads. One fully used vCPU is 100% by the formula `100 × cpuMs / wallMs`, or 12.5% of the eight-vCPU guest. `frames` counts eframe raw-input callbacks and approximates root frame attempts. It does not count actual DXGI presents. `repaintRequests` counts every egui request including duplicate and delayed requests. `proof` indicates typed draft length, frames displaced from the transcript end, or busy streaming passes. `firstUiMs` starts immediately before window setup and ends after the first application paint callback. It includes adapter creation and excludes presentation, encoding and display scanout.

## Results

Each scenario cell shows **percent of one vCPU / frame attempts per second / process CPU-ms per frame attempt**. An em dash in a workload cell indicates the fixture proof failed. Full receipts sit beside their corresponding metrics.

<!-- BEGIN MEASUREMENTS -->
| Run | Initial px | First UI ms | Idle | Typing | Scroll | Stream |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [auto](results/auto/metrics.jsonl) | 960×600 | 326.3 | 342.9% / 6.2 / 554 | 341.4% / 6.0 / 570 | 358.4% / 5.6 / 640 | — |
| [clear](results/clear/metrics.jsonl) | 960×600 | 274.0 | 2.5% / 6.2 / 4 | 0.9% / 6.0 / 2 | 0.9% / 6.2 / 2 | 0.9% / 6.2 / 2 |
| [diagnostic](results/diagnostic/metrics.jsonl) | 960×600 | 261.8 | 344.4% / 6.0 / 574 | 348.4% / 6.0 / 581 | 397.2% / 6.4 / 621 | 360.6% / 6.0 / 601 |
| [diagnostic-frozen](results/diagnostic-frozen/metrics.jsonl) | 960×600 | 260.1 | 0.0% / 0.0 / — | 352.5% / 6.6 / 534 | 394.3% / 6.4 / 616 | 366.5% / 6.0 / 611 |
| [diagnostic-small](results/diagnostic-small/metrics.jsonl) | 720×600 | 251.3 | 277.5% / 6.0 / 462 | 290.0% / 6.2 / 468 | 300.9% / 6.4 / 471 | 290.3% / 6.0 / 484 |
| [glow](results/glow/metrics.jsonl) | 960×600 | 286.0 | 355.2% / 6.0 / 594 | 347.5% / 5.8 / 599 | 414.0% / 6.4 / 647 | — |
| [mesa-lavapipe-cap](results/mesa-lavapipe-cap/metrics.jsonl) | 960×600 | 684.7 | 36.9% / 14.8 / 25 | 65.6% / 30.0 / 22 | 67.8% / 29.8 / 23 | 55.9% / 29.2 / 19 |
| [mesa-lavapipe-cap-repeat](results/mesa-lavapipe-cap-repeat/metrics.jsonl) | 960×600 | 777.9 | 33.4% / 14.6 / 23 | 65.6% / 30.0 / 22 | 65.9% / 29.8 / 22 | 65.0% / 29.2 / 22 |
| [mesa-lavapipe-stock](results/mesa-lavapipe-stock/metrics.jsonl) | 960×600 | 2510.6 | 65.0% / 29.6 / 22 | 340.9% / 146.6 / 23 | 405.7% / 158.3 / 26 | — |
| [mesa-llvmpipe-cap](results/mesa-llvmpipe-cap/metrics.jsonl) | 960×600 | 157.4 | 28.1% / 14.8 / 19 | 51.9% / 30.0 / 17 | 53.1% / 29.8 / 18 | 61.2% / 29.2 / 21 |
| [mesa-llvmpipe-latency](results/mesa-llvmpipe-latency/metrics.jsonl) | 960×600 | 158.6 | 22.8% / 14.8 / 15 | 60.0% / 30.0 / 20 | 49.7% / 29.8 / 17 | 57.5% / 29.2 / 20 |
| [mesa-llvmpipe-stock](results/mesa-llvmpipe-stock/metrics.jsonl) | 960×600 | 159.7 | 51.6% / 29.6 / 17 | 104.1% / 60.6 / 17 | 105.3% / 61.8 / 17 | — |
| [quad](results/quad/metrics.jsonl) | 960×600 | 275.0 | 220.0% / 6.8 / 324 | 223.1% / 7.2 / 310 | 211.0% / 6.8 / 311 | 221.2% / 6.8 / 325 |
| [quiet](results/quiet/metrics.jsonl) | 960×600 | 262.1 | 0.0% / 0.0 / — | 361.0% / 6.6 / 547 | 367.3% / 6.0 / 612 | 336.6% / 6.0 / 561 |
| [software](results/software/metrics.jsonl) | 960×600 | 275.1 | 355.0% / 6.0 / 592 | 358.1% / 6.0 / 598 | 407.8% / 6.0 / 680 | — |
| [software-cap](results/software-cap/metrics.jsonl) | 960×600 | 248.8 | 0.0% / 0.0 / — | 358.6% / 6.6 / 544 | 380.3% / 6.4 / 595 | — |
| [software-small](results/software-small/metrics.jsonl) | 720×450 | 246.5 | 283.7% / 6.0 / 473 | 291.5% / 6.4 / 456 | 301.2% / 6.0 / 502 | — |
| [software-spaced](results/software-spaced/metrics.jsonl) | 960×600 | 334.3 | 344.0% / 6.0 / 573 | 366.9% / 6.0 / 611 | 371.2% / 5.6 / 663 | 352.2% / 5.6 / 629 |
| [spin2](results/spin2/metrics.jsonl) | 960×600 | 251.4 | 114.7% / 2.0 / 573 | 367.8% / 6.4 / 576 | 365.3% / 6.0 / 609 | 356.8% / 6.0 / 596 |
| [spin4](results/spin4/metrics.jsonl) | 960×600 | 267.9 | 227.5% / 4.0 / 569 | 360.5% / 6.4 / 563 | 355.6% / 5.8 / 613 | 365.6% / 6.0 / 611 |
| [text-light](results/text-light/metrics.jsonl) | 960×600 | 268.5 | 343.1% / 6.2 / 554 | 362.7% / 6.0 / 606 | — | 362.1% / 6.0 / 604 |
| [vulkan](results/vulkan/metrics.jsonl) | 960×600 | 300.8 | 339.5% / 6.2 / 549 | 345.4% / 6.0 / 577 | 383.1% / 6.0 / 639 | — |
<!-- END MEASUREMENTS -->

All stock Windows renderer choices measured here converged on DX12 WARP. Auto, Glow and Vulkan explicitly reported fallback to Software. Wgpu reported Microsoft Basic Render Driver, type CPU, version 10.0.26100.9818. Windows separately reported Microsoft Basic Display Adapter as the display adapter. The stock rows establish fallback and reproducibility across launches. App-local Mesa is a separate experiment.

### A. Why the unattended window redraws

The 5-second diagnostic idle run recorded exactly 30 requests each at three sites. The visible sidebar spinner (`icons.rs:147`) asks for another frame in 33 ms. The next timed unmute (`app.rs:3466`) and the next account-usage transition (`limits_ui.rs:39`) resubmit farther deadlines when a frame runs.

The original spinner-only suppression, the diagnostic freeze of egui wakeups, and the unmodified repaint policy with all running fixture threads made idle each recorded **zero frames and zero process CPU-ms**. At 4 Hz the visible spinner delivered 4.0 fps and used 227.5% of one vCPU. At 2 Hz it delivered 2.0 fps and used 114.7%. Both retained the time-based angle. Both long-deadline paths can stay enabled with the spinner disabled because they respect their own due times. A narrow policy can also leave the spinner visible and time-based while reducing its wakeup rate.

### B. Cost of one WARP frame

The following rows show elapsed wall milliseconds per present call for instrumented wgpu stages. They exclude between-frame scheduling and count texture update bytes across the full 5-second phase. A timer that finishes after a phase boundary can shift totals by a frame.

<!-- BEGIN STAGE TIMINGS -->
| Run and phase | UI | Tessellate | Upload + encode | Acquire | Submit | Present | Presents | Texture bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| clear idle | 1.21 | 0.11 | 0.08 | 143.47 | 0.17 | 0.10 | 31 | 0 |
| clear typing | 1.12 | 0.10 | 0.08 | 158.90 | 0.17 | 0.10 | 30 | 0 |
| clear scroll | 2.02 | 0.13 | 0.09 | 151.69 | 0.18 | 0.11 | 31 | 85460 |
| clear stream | 1.55 | 0.13 | 0.09 | 145.10 | 0.17 | 0.10 | 31 | 16428 |
| diagnostic idle | 1.20 | 0.13 | 0.19 | 135.28 | 0.30 | 0.08 | 30 | 0 |
| diagnostic typing | 1.11 | 0.11 | 0.17 | 153.93 | 0.32 | 0.09 | 30 | 0 |
| diagnostic scroll | 2.11 | 0.14 | 0.18 | 143.56 | 0.31 | 0.08 | 32 | 109164 |
| diagnostic stream | 1.52 | 0.15 | 0.19 | 142.20 | 0.32 | 0.09 | 30 | 15488 |
| diagnostic-frozen typing | 1.08 | 0.10 | 0.17 | 154.23 | 0.31 | 0.09 | 32 | 0 |
| diagnostic-frozen scroll | 2.02 | 0.14 | 0.18 | 152.59 | 0.31 | 0.09 | 31 | 95892 |
| diagnostic-frozen stream | 1.50 | 0.13 | 0.19 | 142.07 | 0.32 | 0.09 | 30 | 15488 |
| diagnostic-small idle | 1.15 | 0.11 | 0.19 | 128.17 | 0.31 | 0.09 | 30 | 0 |
| diagnostic-small typing | 1.14 | 0.11 | 0.17 | 156.01 | 0.31 | 0.08 | 30 | 0 |
| diagnostic-small scroll | 2.03 | 0.13 | 0.18 | 151.19 | 0.31 | 0.09 | 32 | 89268 |
| diagnostic-small stream | 1.54 | 0.14 | 0.19 | 141.81 | 0.32 | 0.09 | 30 | 15928 |
| mesa-lavapipe-cap idle | 1.17 | 0.11 | 0.13 | 0.02 | 0.08 | 3.52 | 74 | 0 |
| mesa-lavapipe-cap typing | 1.19 | 0.12 | 0.13 | 0.02 | 0.07 | 3.62 | 150 | 0 |
| mesa-lavapipe-cap scroll | 1.55 | 0.14 | 0.13 | 0.02 | 0.07 | 3.90 | 149 | 113608 |
| mesa-lavapipe-cap stream | 1.44 | 0.14 | 0.13 | 0.02 | 0.07 | 3.78 | 146 | 15104 |
| mesa-lavapipe-cap-repeat idle | 1.24 | 0.12 | 0.14 | 0.02 | 0.08 | 3.93 | 73 | 0 |
| mesa-lavapipe-cap-repeat typing | 1.26 | 0.13 | 0.14 | 0.02 | 0.08 | 3.91 | 150 | 0 |
| mesa-lavapipe-cap-repeat scroll | 1.54 | 0.14 | 0.13 | 0.02 | 0.07 | 3.84 | 149 | 113624 |
| mesa-lavapipe-cap-repeat stream | 1.44 | 0.14 | 0.13 | 0.02 | 0.07 | 3.80 | 146 | 15104 |
| quad idle | 1.19 | 0.11 | 0.24 | 121.09 | 0.20 | 0.09 | 34 | 0 |
| quad typing | 1.12 | 0.11 | 0.14 | 136.21 | 0.20 | 0.09 | 36 | 0 |
| quad scroll | 1.96 | 0.14 | 0.16 | 137.30 | 0.20 | 0.10 | 34 | 81480 |
| quad stream | 1.50 | 0.13 | 0.16 | 129.47 | 0.21 | 0.09 | 34 | 16428 |
| quiet typing | 1.04 | 0.09 | 0.17 | 153.80 | 0.30 | 0.09 | 32 | 0 |
| quiet scroll | 2.11 | 0.13 | 0.19 | 163.50 | 0.31 | 0.09 | 29 | 95892 |
| quiet stream | 1.45 | 0.12 | 0.31 | 150.23 | 0.32 | 0.08 | 30 | 15488 |
| spin2 idle | 1.25 | 0.12 | 0.20 | 0.02 | 0.34 | 0.10 | 10 | 0 |
| spin2 typing | 1.08 | 0.10 | 0.18 | 155.09 | 0.32 | 0.09 | 31 | 0 |
| spin2 scroll | 2.13 | 0.14 | 0.21 | 159.42 | 0.32 | 0.09 | 29 | 91584 |
| spin2 stream | 1.48 | 0.13 | 0.18 | 150.49 | 0.31 | 0.08 | 30 | 15988 |
| spin4 idle | 1.18 | 0.11 | 0.19 | 0.02 | 0.34 | 0.10 | 20 | 0 |
| spin4 typing | 1.07 | 0.10 | 0.16 | 155.03 | 0.32 | 0.09 | 31 | 0 |
| spin4 scroll | 2.30 | 0.13 | 0.19 | 164.40 | 0.37 | 0.09 | 28 | 98292 |
| spin4 stream | 1.54 | 0.14 | 0.20 | 150.03 | 0.32 | 0.09 | 30 | 15988 |
| text-light idle | 0.83 | 0.10 | 0.18 | 134.91 | 0.31 | 0.08 | 32 | 0 |
| text-light typing | 0.91 | 0.11 | 0.20 | 153.18 | 0.35 | 0.10 | 30 | 0 |
| text-light scroll | 0.77 | 0.09 | 0.17 | 156.76 | 0.32 | 0.08 | 28 | 0 |
| text-light stream | 1.31 | 0.13 | 0.22 | 145.06 | 0.34 | 0.10 | 30 | 23696 |
<!-- END STAGE TIMINGS -->

At 960×600, idle consumed 17.22 CPU-seconds in five elapsed seconds. That is an average of 3.44 busy vCPU equivalents, or about 43% of total guest capacity. One UI thread can supply at most five CPU-seconds in that interval. At least 12.2 CPU-seconds therefore came from other threads in the HIRD process. The synchronous UI pass used 1.20 wall-ms per present, tessellation 0.13 ms, resource updates and command encoding 0.19 ms, queue submit 0.30 ms and the Present call 0.08 ms. Idle uploaded zero texture bytes. Swap-chain image acquisition spent 135.28 wall-ms per present. The same wait accounts for the bulk of elapsed time during typing, scrolling and streaming. The DX12 HAL waits on a frame-latency object before acquiring a back buffer in its default mode. Whole-process CPU and the acquisition wait indicate asynchronous rendering or presentation work. ETW stacks would identify which worker modules consume the CPU.

The matrix sampled one textured quad and the clear-only floor. Other shader, blending, atlas and swap-chain variants are staged in the experiment source but have no measured rows. A 720×600 start reduces pixels by 25% and lowers idle CPU from 344% to 277% of one vCPU at the same 6 fps. Frame acquisition costs and CPU are still high. At 960×600, using a short conversation instead of the long parser history kept idle CPU around 343% and typing around 363%, with the same frame rate. The short fixture stayed at the transcript end when wheeled, so it supplies no meaningful long-scroll comparison. The spaced stream was verified at roughly 20 timer ticks per five seconds on WARP, with app frame attempts around 6 fps.

Historical paired chat opening, using the same 11 pages and 654,516 bytes of transcript data across both processes, took 348.4 ms wall and 312.5 ms UI-thread CPU on Windows WPF, versus 100.0 ms wall and 34.6 ms UI-thread CPU on Arch egui. The 34.6 ms result measures CPU time. The owner's 280 ms WPF figure is a separate prior observation. These numbers characterize the layout/opening path and are unsuitable as Windows egui repaint costs. [Archived Windows measurement](../hird-capture-control/proof/performance/baseline-c94192a6/windows.jsonl) · [Archived Arch measurement](../hird-capture-control/proof/performance/baseline-c94192a6/arch.jsonl)

D132 records a prior Windows Auto result of about 3.5% of one core while animating and about 59 MB private memory. The decision log entry does not identify a software-only render adapter or establish that load for Windows 365. [Renderer decision log](docs/decisions.md)

## Where to look for CPU

- **Renderer selection.** Windows Auto resolves to wgpu GL (D132). Its GLES backend loads `libEGL.dll` and can use ANGLE if the DLL and compatible adapter are available. Explicit Software confines wgpu to DX12 and requires a CPU adapter. A successful DX12 selection of Microsoft Basic Render Driver means WARP. The desktop display adapter reported by Windows and the D3D render adapter are separate. Glow asks glutin to prefer WGL with EGL as a fallback. Linux lavapipe requires a Vulkan loader and CPU ICD. Windows Vulkan needs the Vulkan loader and an appropriate ICD. Lavapipe is available as a Windows CPU ICD through Mesa builds and can be selected per process with `VK_DRIVER_FILES`. The approved queue ships only the fixture executable. [Mesa Windows distribution](https://github.com/pal1000/mesa-dist-win) · [Mesa ICD selection](https://docs.mesa3d.org/install.html) [HIRD selection](crates/hird-core/src/display.rs) · [Microsoft WARP guide](https://learn.microsoft.com/en-us/windows/win32/direct3darticles/directx-warp)
- **Repaints.** The regular spinner requests a frame every 33 ms whenever visible, even on a running thread in the sidebar while the user does nothing. Streaming schedules 35 ms demo ticks. Egui can also paint while coasting after a wheel gesture. The `--cap` experiment suppresses spinner-only wakeups during idle and schedules spinner wakeups at 15 Hz during active phases. Input and streaming retain their existing cadence. This tests one source of wakeups.
- **Area, color and uploads.** MSAA is already zero in eframe 0.37 `NativeOptions::default`. The wgpu painter clears the full color target and issues scissored draws for the visible meshes. Glow also clears and swaps its framebuffer. Scissors clip widgets and do not preserve the last frame outside the changed area. Wgpu uploads texture deltas and updates geometry buffers on rendered frames. Large or frequently changing surfaces could raise the cost, although a static glyph atlas does not imply a full texture upload every frame. Use a settled same-layout area comparison and ETW CPU stacks to separate layout/tessellation, driver work, uploads and DWM. Startup dimensions are reported before window fitting, so the compact setting can be clamped upward to 720×600 DIP.
- **Present and remoting.** Wgpu HAL 30.0.2 on DX12 creates `FLIP_DISCARD` swap chains and calls `Present`. The wgpu surface API here accepts no dirty rectangles. DXGI `Present1` supports damage and scroll metadata, with corresponding preservation requirements. Saving software raster CPU also requires leaving unchanged pixels alone or reusing cached content. A dirty present by itself mainly targets composition and transport. The current glow integration swaps the whole surface and offers no damage control. [DXGI present API](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgiswapchain1-present1) · [DXGI damage and scroll rules](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/dxgi-1-2-presentation-improvements)

Older RDP paths include GDI drawing orders and caches. The modern graphics extension also supports surface updates and negotiated AVC codecs. D2D, WPF and egui drawing typically execute in the guest and yield composited surfaces. Native APIs do not automatically send DirectWrite operations to the client. UI invalidation, cached text layouts, composition damage, encoder rules and the session's display adapter all matter. Microsoft documents a policy for accelerating WPF over RDP when a GPU is available, along with separate AVD policies for rendering and encoding. P299's HIRD WPF path uses software rendering. [RDP GDI acceleration](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegdi) · [Graphics pipeline capability negotiation](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/31c6e2b1-335b-4a75-9454-bb2309958c21) · [WPF configuration](https://learn.microsoft.com/en-us/dotnet/core/runtime-config/wpf) · [AVD render and encode policies](https://learn.microsoft.com/en-us/azure/virtual-desktop/graphics-enable-gpu-acceleration)

## Options

Estimates are engineering time for one developer and depend on Windows validation coverage.

| Option | Effort | Risk and likely payoff |
| --- | --- | --- |
| **A. Existing egui with better backend or wakeups** | 2–5 days for an adapter policy and repaint change, plus real-Windows validation | Keeps UI parity and builds on the renderer settings. Low implementation risk. Replace WPF compatibility only after hardware-free Windows 365 input and scroll match its current baseline. |
| **B. Egui + D3D11 WARP** | 3–5 days for a rendering comparison, 2–5 weeks to ship and maintain the integration | Reuses epaint textured triangles, batching and clipping. D3D11 still uses a CPU rasterizer under WARP, so a full-frame port may achieve little. A retained offscreen surface with damage and a DXGI `Present1` experiment can test a materially different path. Candidate code exists in [egui-directx](https://github.com/ohchase/egui-directx) and [egui-directx11](https://github.com/NekomaruQwQ/egui-directx11). Validate conversion to egui 0.37, texture lifetime and updates, gamma/blend, DPI, resize, device loss, AccessKit and IME. |
| **B variant. Egui + Direct2D/DirectWrite** | 1–2 weeks for a narrow prototype, 4–8 weeks for parity | I did not find a maintained epaint-to-D2D backend. Translating semantic shapes before tessellation can reuse D2D primitives, but epaint meshes include interpolated colors, texture coordinates and glyph atlas coverage. Replacing those glyph meshes with DirectWrite requires preserving layout, wrapping and glyph positions upstream. This is substantially more work than mapping epaint meshes to D3D11. [D2D and DirectWrite interoperability](https://learn.microsoft.com/en-us/windows/win32/direct2d/direct2d-and-directwrite) |
| **C. Keep WPF and prototype a DirectWrite transcript text leaf** | 1 week for one representative text leaf, 3–6 weeks for production transcript coverage | Targets the existing measured UI-thread opening cost. Cache `IDWriteTextLayout` across measure, draw and hit-test by width, style, DPI and revision. Leave WPF's existing shell and interaction contract in place. Mixed markdown, selection, links, accessibility and text metric parity are the largest risks. Measure cold open, warm open, narrow wrapping and scrolling. [DirectWrite layout caching](https://learn.microsoft.com/en-us/windows/win32/direct2d/direct2d-and-directwrite) |
| **D. Egui software rasterizer with damage** | 1–2 weeks for a comparison, 4–8 weeks for feature parity | Can remove shader and driver overhead and rasterize only dirty tiles. Tiny-skia handles paths. Epaint still needs a sampler and blender for textured triangles, including glyphs and images. Start with the existing [egui_software_backend](https://github.com/DGriffin91/egui_software_backend) or a dedicated mesh rasterizer. Retain a framebuffer and accumulate per-buffer damage to cover resize, buffer age, moving content and removed widgets. Win32 Softbuffer supports `present_with_damage`. Scrolling can dirty the entire transcript unless a correct scroll copy or retained row surface is implemented. [Upstream software rasterizer discussion](https://github.com/emilk/egui/issues/1129) · [Softbuffer damage support](https://docs.rs/softbuffer/latest/softbuffer/struct.Buffer.html#method.present_with_damage) |

## Commands

Run in this worktree. Use the locked shared target and check host load, RAM, swap and disk before building.

```bash
uptime
free -g
df -h .
vmstat 1 3
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="$HOME/hird-exp/.wt/target-shared"
export CARGO_PROFILE_RELEASE_INCREMENTAL=true CARGO_PROFILE_RELEASE_LTO=off
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 HIRD_BUILD_ID=91088
python spike-support/stage-diagnostics.py
flock --close "$HOME/hird-exp/.wt/build.lock" \
  cargo --config "$PWD/spike-support/patch.toml" build --offline -j4 --release --locked --target x86_64-pc-windows-gnu \
    -p hird-app --features preview
mkdir -p dist/spike
cp "$CARGO_TARGET_DIR/x86_64-pc-windows-gnu/release/hird.exe" dist/spike/hird.exe
sha256sum dist/spike/hird.exe
```

For each renderer or flag combination use a new output directory. The capture channel applies its existing lock, host-key pinning, overlay and session checks.

```bash
control="$HOME/hird-exp/.wt/hird-capture-control/control.py"
binary="$PWD/dist/spike/hird.exe"
digest=$(sha256sum "$binary" | cut -d' ' -f1)
"$control" egui-spike --binary "$binary" --sha256 "$digest" \
  --renderer auto --output "$PWD/results/auto"
```


The diagnostics build stages pinned copies of eframe, egui and egui-wgpu 0.37 in the ignored dist/spike-deps directory. The original stock receipts used a build before that instrumentation. The software-spaced repeat corrected the demo's zero-delay deltas, which the demo releases together in one tick. Subsequent builds inherit the spaced stream. Run the extra fixed WARP variants with the locked build and queue wrapper below. Each variant has its own pinned executable and new output directory.

```bash
bash spike-support/run-variants.sh clear quad spin4 spin2
python spike-support/summarize.py
```

For the Mesa lane, build the capped scheduler and use the pinned publisher
archive named in Packaging and CI. The worker extracts the verified driver into
job-local storage and removes that job root after collection.

```bash
bash spike-support/run-mesa-build.sh
archive="$PWD/mesa-llvmpipe-x64-26.3.1.7z"
curl -fL -o "$archive" https://github.com/mmozeiko/build-mesa/releases/download/26.3.1/mesa-llvmpipe-x64-26.3.1.7z
digest=$(sha256sum "$PWD/dist/spike-mesa-cap/hird.exe" | cut -d' ' -f1)
"$control" egui-spike-mesa --binary "$PWD/dist/spike-mesa-cap/hird.exe" \
  --sha256 "$digest" --renderer glow --mesa-archive "$archive" \
  --output "$PWD/results/mesa-repeat"
```

Set `HIRD_SPIKE_LATENCY_CHECK=1` when running the capped build script to enable
the 51-event dispatch assertion. The figure is a verified upper bound. The
fixture exits with an error when any sample exceeds it.
