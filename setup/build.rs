//! Delay-loads optional Windows system DLLs on MSVC so resident and CLI processes skip unused GUI, COM and UIA
//! libraries.

fn main() {
    println!("cargo:rerun-if-changed=setup/build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    println!("cargo:rustc-link-arg-bin=hush=delayimp.lib");
    println!("cargo:rustc-link-arg-bin=hush=/IGNORE:4199");
    for dll in ["combase.dll", "shell32.dll", "user32.dll", "userenv.dll"] {
        println!("cargo:rustc-link-arg-bin=hush=/DELAYLOAD:{dll}");
    }
    if std::env::var("CARGO_FEATURE_GUI").is_ok() {
        println!("cargo:rustc-link-arg-bin=hush-gui=delayimp.lib");
        println!("cargo:rustc-link-arg-bin=hush-gui=/IGNORE:4199");
        for dll in [
            "advapi32.dll",
            "bcrypt.dll",
            "bcryptprimitives.dll",
            "combase.dll",
            "dwmapi.dll",
            "gdi32.dll",
            "imm32.dll",
            "ole32.dll",
            "oleaut32.dll",
            "shell32.dll",
            "uiautomationcore.dll",
            "uxtheme.dll",
            "ws2_32.dll",
        ] {
            println!("cargo:rustc-link-arg-bin=hush-gui=/DELAYLOAD:{dll}");
        }
    }
}
