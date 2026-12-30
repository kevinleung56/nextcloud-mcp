use anyhow::Result;
use nextcloud_mcp::config::Config;
use nextcloud_mcp::tools::NextcloudMcp;
use nextcloud_mcp::webdav::WebDavClient;
use rmcp::ServiceExt;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .init();

    let config = match Config::from_env() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("configuration error: {error}");
            std::process::exit(2);
        }
    };

    let client = WebDavClient::new(&config)?;
    let server = NextcloudMcp::new(client);
    let service = server.serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
