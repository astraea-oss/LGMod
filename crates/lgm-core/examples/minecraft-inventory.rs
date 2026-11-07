//! Read-only mod metadata/dependency report; never starts a launcher or game.
use anyhow::{Context, Result};
fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let root = args
        .next()
        .context("Usage: minecraft-inventory <instances-root> <folder-id>")?;
    let id = args.next().context("Missing instance folder ID")?;
    let instance = lgm_core::prism::discover(std::path::Path::new(&root))?
        .instances
        .into_iter()
        .find(|instance| instance.instance_id == id)
        .context("Native Prism instance not found")?;
    let inventory = lgm_core::minecraft::inventory(&instance)?;
    println!("{}", serde_json::to_string_pretty(&inventory)?);
    Ok(())
}
