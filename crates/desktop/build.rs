fn main() {
    #[cfg(target_os = "windows")]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/icons/icon.ico");
        res.set("ProductName", "PxPaste");
        res.set(
            "FileDescription",
            "PxPaste — Cross-platform native screenshot, annotation, OCR, and desktop pinning utility",
        );
        res.set("CompanyName", "PxPaste Contributors");
        res.set("LegalCopyright", "Copyright (c) 2026 PxPaste Contributors");
        if let Err(err) = res.compile() {
            println!("cargo:warning=winresource compile skipped: {err}");
        }
    }
}
