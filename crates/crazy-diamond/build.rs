fn main() {
    // Fluent with Prism's dark palette: std inputs (line edits, spin boxes, check boxes) match
    // the custom Prism-styled parts. On Linux the windows go through the Qt backend.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/main.slint", config).expect("compile Slint UI");

    // Windows: give the .exe the app icon (Explorer, taskbar, Start menu).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=../../packaging/windows/crazy-diamond.ico");
        winresource::WindowsResource::new()
            .set_icon("../../packaging/windows/crazy-diamond.ico")
            .compile()
            .expect("embed Windows icon");
    }
}
