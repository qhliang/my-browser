//! P0 helper: install the pinned/latest engine through the rebranded installer.
use camoufox_pkgman::CamoufoxFetcher;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let fetcher = CamoufoxFetcher::new();
    let (version, url) = fetcher.latest_asset().await?;
    println!(
        "asset: {} {} -> {}",
        version.version.clone().unwrap_or_default(),
        version.release,
        url
    );
    fetcher.install().await?;
    println!("installed at {}", camoufox_pkgman::install_dir().display());
    Ok(())
}
