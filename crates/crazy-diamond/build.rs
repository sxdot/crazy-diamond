fn main() {
    // Qt style on Linux so stock controls match the desktop theme (Breeze on KDE).
    let config = slint_build::CompilerConfiguration::new().with_style("qt".into());
    slint_build::compile_with_config("ui/main.slint", config).expect("compile Slint UI");
}
