fn main() {
    println!("cargo:rerun-if-changed=res/app.rc");
    println!("cargo:rerun-if-changed=res/dcctl.rc");
    println!("cargo:rerun-if-changed=res/app.manifest");
    println!("cargo:rerun-if-changed=res/app.ico");

    // Icon, version info and the application manifest (Per-Monitor-V2 DPI awareness).
    // dcctl gets its own version info and no icon, so only the app people should run
    // carries the app icon.
    embed_resource::compile_for("res/app.rc", ["DisplayControl"], embed_resource::NONE)
        .manifest_optional()
        .unwrap();
    embed_resource::compile_for("res/dcctl.rc", ["dcctl"], embed_resource::NONE)
        .manifest_optional()
        .unwrap();

    // Only load these DLLs the first time they are actually used. On a setup where
    // every display is in HDR mode, DDC/CI (dxva2) is never touched, so it never loads.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:dxva2.dll");
        // Only the tray app reads keyboard HID reports; dcctl never imports hid.dll.
        println!("cargo:rustc-link-arg-bin=DisplayControl=/DELAYLOAD:hid.dll");
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
}
