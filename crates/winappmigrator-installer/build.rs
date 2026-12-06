//! Embed a Windows application manifest that requests administrator elevation.
//!
//! The installer writes to `Program Files`, `HKLM`, services, and shortcuts, all
//! of which require elevation, so it **always** requests `requireAdministrator`
//! (every build — release and debug). Windows prompts once via UAC on launch and
//! the whole installer runs elevated, so every write succeeds — the standard
//! behavior users expect from an installer.
//!
//! Because it is always elevated, a non-elevated process cannot spawn the
//! installer via `CreateProcess` (Windows returns `ERROR_ELEVATION_REQUIRED`);
//! the end-to-end test runs the reinstall only from an elevated shell and skips
//! otherwise.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }

    // Resolve the DLLs this executable imports from System32 only. An installer is
    // usually run from Downloads, where a planted DLL would otherwise load elevated
    // before `main` gets to run. `0x800` is `LOAD_LIBRARY_SEARCH_SYSTEM32`.
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");

    embed_file_details();

    use embed_manifest::manifest::ExecutionLevel;
    use embed_manifest::{embed_manifest, new_manifest};

    let manifest = new_manifest("WinAppMigrator.Installer")
        .requested_execution_level(ExecutionLevel::RequireAdministrator);
    if let Err(error) = embed_manifest(manifest) {
        fail_in_release(&format!("could not embed installer manifest: {error}"));
    }
}

fn fail_in_release(message: &str) {
    if std::env::var("PROFILE").is_ok_and(|profile| profile == "release") {
        println!("cargo:error={message}");
        std::process::exit(1);
    }
    println!("cargo:warning={message}");
}

/// Embed the icon and the details Explorer shows for every installer. The publisher
/// is deliberately left out: whoever builds an installer is its publisher, not the
/// author of this tool.
fn embed_file_details() {
    const ICON: &str = "../winappmigrator-ui/assets/winappmigrator.ico";
    println!("cargo:rerun-if-changed={ICON}");
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon(ICON)
        .set(
            "FileDescription",
            "Application installer built with WinAppMigrator",
        )
        .set("ProductName", "WinAppMigrator Installer");
    if let Err(error) = resource.compile_for("winappmigrator-installer") {
        fail_in_release(&format!(
            "could not embed the icon and file details: {error}"
        ));
    }
}
