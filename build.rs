fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/thod3d.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/thod3d.ico");
        res.set("FileDescription", "Thod3D");
        res.set("ProductName", "Thod3D");
        res.compile().expect("Не удалось встроить ресурсы Windows");
    }
}
