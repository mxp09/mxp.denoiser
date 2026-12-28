fn main() {
    println!("cargo:rerun-if-changed=icons/logo.ico");
    println!("cargo:rerun-if-changed=windows-app-manifest.xml");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=capabilities/default.json");

    let windows = tauri_build::WindowsAttributes::new()
        .window_icon_path("icons/logo.ico")
        .app_manifest(include_str!("windows-app-manifest.xml"));

    tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(windows))
        .expect("failed to run tauri-build");
}
