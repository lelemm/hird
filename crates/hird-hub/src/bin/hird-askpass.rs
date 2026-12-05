//! The SSH askpass helper on its own (`hird` itself is the helper in a real install; this
//! binary lets the hub's tests run setup without the window's executable). See
//! `hird_hub::ssh::askpass`.

fn main() -> std::process::ExitCode {
    hird_hub::ssh::askpass::client_main().unwrap_or(std::process::ExitCode::FAILURE)
}
