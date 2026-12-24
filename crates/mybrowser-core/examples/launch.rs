//! P0 helper: launch the engine through the native Juggler driver.
use mybrowser_core::config::Config;
use mybrowser_core::engine::{self, LaunchSpec};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let config = Config::from_env().map_err(std::io::Error::other)?;
    let profile = std::env::args().nth(1).map(std::path::PathBuf::from);
    let spec = LaunchSpec {
        profile_dir: profile,
        ..Default::default()
    };
    let options = engine::build_launch_options(&config, &spec)?;
    eprintln!("executable: {:?}", options.executable_path);
    eprintln!("headless: {:?}", options.headless);
    let mut browser = camoufox_juggler::launch_with_juggler(&options).await?;
    eprintln!("connected: {:?}", browser.info().await);
    let page = browser.new_page().await?;
    let url = page.goto("http://127.0.0.1:8765/").await?;
    eprintln!("url: {url}");
    let title = page.evaluate("document.title").await?;
    eprintln!("title: {title}");
    browser.close().await?;
    Ok(())
}
