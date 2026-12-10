fn main() {
    // Fluent with Prism's dark palette: std inputs (line edits, spin boxes, check boxes) match
    // the custom Prism-styled parts. The windows still go through the Qt backend.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/main.slint", config).expect("compile Slint UI");
}
