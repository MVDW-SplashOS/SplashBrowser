//! Installs a Web Store extension into an extensions dir (tests):
//!   install EXTENSIONS_DIR ID
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let fetch = |url: &str| -> Result<Vec<u8>, String> {
        let out = std::process::Command::new("curl")
            .args(["-sSfL", "--max-time", "120", url])
            .output()
            .map_err(|e| e.to_string())?;
        if out.status.success() { Ok(out.stdout) } else { Err(String::from_utf8_lossy(&out.stderr).into_owned()) }
    };
    let mut registry = surf_extensions::Registry::open(std::path::Path::new(&args[1]));
    match registry.install_from_store(&args[2], &fetch) {
        Ok(e) => println!("installed {} in {}", e.id, e.dir.display()),
        Err(e) => println!("error: {e}"),
    }
}
