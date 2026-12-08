use super::*;

#[tokio::test]
async fn startup_timeout_includes_waiting_for_another_discovery() -> Result<()> {
    let alias = "calendar".to_owned();
    let pool = McpPool::new(std::iter::once(&alias));
    let config = ServerConfig {
        startup_timeout_sec: 1,
        ..ServerConfig::default()
    };
    let owner = pool.servers[&alias].startup.lock().await;
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        pool.connect(&alias, &config, Path::new(".")),
    )
    .await
    .context("the connector deadline did not expire while waiting for discovery")?;
    let error = result.err().context("the discovery slot was still owned")?;
    assert_eq!(error.to_string(), "MCP discovery timed out");
    drop(owner);
    Ok(())
}
