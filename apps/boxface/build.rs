//! Embeds the web app's build, `web/dist`, when there is one: cargo never needs Bun, and a server
//! built without it says so at `/`.

use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    let web = PathBuf::from("web");
    let dist = web.join("dist");
    let built = dist.join("index.html").is_file();
    // Watching a path that isn't there reruns this every build: watch `web` until `dist` is made.
    println!(
        "cargo::rerun-if-changed={}",
        if built { &dist } else { &web }.display()
    );
    let mut files = Vec::new();
    if built {
        collect(&dist, &dist, &mut files)?;
    }
    files.sort();
    let mut out = String::from("&[\n");
    for (served, path) in &files {
        let absolute = std::fs::canonicalize(path)?;
        writeln!(
            out,
            "    crate::web::File {{ path: {served:?}, bytes: include_bytes!({:?}) }},",
            absolute.display().to_string()
        )?;
    }
    out.push(']');
    let out_dir = std::env::var_os("OUT_DIR").ok_or("OUT_DIR is unset")?;
    std::fs::write(PathBuf::from(out_dir).join("web.rs"), out)?;
    Ok(())
}

/// Every file under `dir`, with the path it is served at, relative to `root`.
fn collect(root: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect(root, &path, files)?;
        } else if let Ok(relative) = path.strip_prefix(root) {
            let served = relative
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            files.push((served, path));
        }
    }
    Ok(())
}
