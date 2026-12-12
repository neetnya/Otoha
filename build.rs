fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_manifest_file("app.manifest");
        let icon_path = std::path::Path::new("assets/otoha.ico");
        if icon_path.exists() {
            res.set_icon(icon_path.to_str().unwrap_or(""));
        }
        res.set("ProductName", "Otoha · 音羽");
        res.set("FileDescription", "Otoha · 音羽");
        res.set("CompanyName", "Otoha");
        let _ = res.compile();
    }
}
