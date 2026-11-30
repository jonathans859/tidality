// The Windows manifest asks for comctl32 v6: wxWidgets imports GetWindowSubclass, which only
// v6 exports, and without it the exe dies before main with 0xC0000139. It also brings
// per-monitor DPI awareness, so magnifier users get a sharp window, and long paths.
//
// The version resource is what File Explorer shows in the exe's properties, and the commit
// hash tells the updater's development channel which build this is.
fn main() {
    let commit = shipfitter::build::embed_commit_info("TIDALITY");
    if let Err(e) = shipfitter::windows::embed_manifest("Tidality") {
        panic!("embedding the manifest: {e}");
    }
    let product_version = if commit.is_dev {
        format!("{} ({})", env!("CARGO_PKG_VERSION"), commit.short_hash)
    } else {
        env!("CARGO_PKG_VERSION").to_owned()
    };
    let info = shipfitter::windows::VersionInfo {
        product_name: "Tidality",
        company: "Jonathan Schuster",
        copyright: "Copyright (c) 2026 Jonathan Schuster",
        original_filename: "tidality.exe",
        product_version: Some(&product_version),
        icon: None,
    };
    if let Err(e) = info.embed() {
        panic!("embedding the version resource: {e}");
    }
}
