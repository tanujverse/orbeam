fn main() {
    println!("cargo:rerun-if-changed=orbeam.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new().set("ProductName", "Orbeam").set("FileDescription", "Orbeam").set_icon("orbeam.ico").compile().expect("add the program icon");
    }
}
