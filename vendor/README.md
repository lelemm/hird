# Local graphics dependency patches

[glutin 0.32.3](https://github.com/rust-windowing/glutin/tree/v0.32.3/glutin)
is vendored from the published Cargo crate. The Windows WGL backend loads
System32 by default. Its scoped driver option selects an absolute path with
restricted dependency search. The display owns the module and its base and
extension tables. Contexts, pixel formats and swaps use that display's
dispatch. The WGL hardware probe uses a temporary window. Other platforms
use the upstream backend code.

[eframe 0.37.0](https://github.com/emilk/egui/tree/0.37.0/crates/eframe)
is vendored from the published Cargo crate. Its native software GL option
passes the selected driver to glutin, verifies llvmpipe and makes a hidden
test present before constructing the app. The native event loop caps frames
per window when that option is active.

[wgpu-hal 30.0.2](https://github.com/gfx-rs/wgpu/tree/v30.0.2/wgpu-hal)
is vendored from the published Cargo crate. Its Windows GLES/WGL backend still
uses System32 OpenGL and now resolves the five WGL entry points from the
library it already loads. This removes the remaining PE imports while
preserving the D132 hardware renderer and explicit OpenGL (wgpu) choice.

The application supplies the timing policy from `hird_core::display::software_gl`.
The workspace patches these dependency versions in `Cargo.toml`.
