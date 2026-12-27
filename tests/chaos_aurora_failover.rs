#[tokio::test]
#[ignore = "chaos suite — needs the compose harness with two knievel replicas (so the leader can fail over). Activate by flipping #[ignore] once the harness lands."]
async fn aurora_failover_simulated() {}
