fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=app_icon.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("app_icon.ico");
        res.set("ProductName", "Dokumentasi Gambar Generator");
        res.set("FileDescription", "Dokumentasi Gambar Generator");
        res.set("CompanyName", "Antigravity");
        res.set("LegalCopyright", "MIT License");
        let _ = res.compile();
    }
}
