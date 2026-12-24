use std::{env, fs, path::PathBuf};

use tanzanite_rust::RustAppExt;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dcp = PathBuf::from(env::var_os("TANZANITE_DCP_PATH").expect("the CLI must supply DCP"));
    let cache = PathBuf::from(env::var_os("TANZANITE_CACHE_DIR").unwrap()).canonicalize()?;
    assert!(dcp.is_absolute() && dcp.is_file());
    assert!(dcp.canonicalize()?.starts_with(cache));
    fs::write("observed-dcp.txt", dcp.to_str().unwrap())?;

    let app = tanzanite_host::Host::new();
    let worker = app.add_rust_app("worker", "worker/Cargo.toml")
        .command("report", |ctx| async move {
            fs::write("report.txt", ctx.status.state)?;
            Ok(())
        });
    if cfg!(unix) {
        worker.interactive();
    }
    app.run().await?;
    Ok(())
}
