//! The client takes a snapshot of Windows' drive and reads what only administrators can, so it asks
//! for elevation every time it starts.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    // Resolve the DLLs it imports from System32 only, as it is run from a USB stick or a share,
    // where a planted DLL would otherwise load elevated. Windows 7 ignores this, and has nothing
    // newer to load in its place.
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");

    embed_app_manifest();
    embed_file_details();
}

fn embed_app_manifest() {
    use embed_manifest::manifest::ExecutionLevel;
    use embed_manifest::{embed_manifest, new_manifest};

    let manifest = new_manifest("WinAppMigrator.Client")
        .requested_execution_level(ExecutionLevel::RequireAdministrator);
    if let Err(error) = embed_manifest(manifest) {
        fail_in_release(&format!("could not embed the client's manifest: {error}"));
    }
}

/// Embed the icon and version details Explorer and UAC prompts display. This adds only a
/// static `.rsrc` resource section and introduces no runtime DLL imports, preserving
/// Windows 7 SP1 compatibility and KnownDLLs-only loading.
fn embed_file_details() {
    const ICON: &str = "../winappmigrator-ui/assets/winappmigrator.ico";
    println!("cargo:rerun-if-changed={ICON}");
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon(ICON)
        .set("FileDescription", "WinAppMigrator Client")
        .set("ProductName", "WinAppMigrator Client")
        .set("CompanyName", "Randy Northrup")
        .set("LegalCopyright", "Copyright (c) 2026 Randy Northrup");
    if let Err(error) = resource.compile_for("winappmigrator-client") {
        fail_in_release(&format!(
            "could not embed the client's icon and file details: {error}"
        ));
    }
}

fn fail_in_release(message: &str) {
    if std::env::var("PROFILE").is_ok_and(|profile| profile == "release") {
        println!("cargo:error={message}");
        std::process::exit(1);
    }
    println!("cargo:warning={message}");
}
