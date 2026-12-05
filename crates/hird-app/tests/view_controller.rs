use std::process::{Command, Stdio};

#[test]
fn the_stdio_controller_serves_a_demo_frame_without_a_desktop_window() {
    for flag in ["--view-controller", "--wpf-controller"] {
        let output = Command::new(env!("CARGO_BIN_EXE_hird"))
            .args([flag, "fleet", "dark"])
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success(), "{flag}: {}", String::from_utf8_lossy(&output.stderr));
        let first_line = output.stdout.split(|&byte| byte == b'\n').next().unwrap();
        let frame: serde_json::Value = serde_json::from_slice(first_line).unwrap();
        assert_eq!(frame["views"]["shell"]["scenario"], "fleet", "{flag}");
    }
}
