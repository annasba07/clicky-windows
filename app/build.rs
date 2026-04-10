fn main() {
    // Embed the application manifest (DPI awareness, Windows 10+ compat)
    // and the tray icon resource into the binary.
    embed_resource::compile("app.manifest", embed_resource::NONE);
}
