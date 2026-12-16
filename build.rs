// Build script: компилирует C-мост к Accessibility API (только на macOS)
// и линкует необходимые системные фреймворки.

fn main() {
    println!("cargo:rerun-if-changed=assets/ax_bridge.c");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=assets/clipboard_row.m");
    println!("cargo:rerun-if-changed=assets/extras.m");
    println!("cargo:rerun-if-changed=assets/suggestion.m");

    #[cfg(target_os = "macos")]
    {
        cc::Build::new()
            .file("assets/ax_bridge.c")
            .warnings(true)
            .compile("ax_bridge");

        cc::Build::new()
            .file("assets/clipboard_row.m")
            .file("assets/suggestion.m")
            .file("assets/extras.m")
            .flag("-fobjc-arc")
            .compile("clipboard_row");
        println!("cargo:rustc-link-lib=framework=QuartzCore");
        println!("cargo:rustc-link-lib=framework=ImageIO");
        // Фреймворки, нужные для TIS/Carbon/AppKit/ApplicationServices/CoreGraphics.
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
        println!("cargo:rustc-link-lib=framework=Carbon");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=ApplicationServices");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
    }
}
