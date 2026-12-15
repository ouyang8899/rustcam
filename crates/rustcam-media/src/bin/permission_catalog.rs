//! Export the permission catalog as JSON for the SQL migration script.
//!
//! Usage:
//!
//! ```text
//! cargo run -p rustcam-media --bin permission_catalog -- sql/permissions.json
//! ```

use std::path::PathBuf;

use rustcam_media::auth::permissions::export_json;

fn main() {
    let path: PathBuf = match std::env::args().nth(1) {
        Some(arg) => PathBuf::from(arg),
        None => {
            eprintln!("usage: permission_catalog <output.json>");
            std::process::exit(2);
        }
    };

    if let Err(e) = std::fs::write(&path, export_json()) {
        eprintln!("failed to write {}: {e}", path.display());
        std::process::exit(1);
    }
}
