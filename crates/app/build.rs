fn main() {
    slint_build::compile("ui/app.slint").expect("compile the Slint UI");
    embed_resource::compile("invoke.rc", embed_resource::NONE).manifest_optional().expect("embed the icon");
}
