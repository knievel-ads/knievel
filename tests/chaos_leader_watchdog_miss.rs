#[tokio::test]
#[ignore = "chaos suite — needs the compose harness with two replicas + a way to advance time (or set a low watchdog_hours via env). Activate by flipping #[ignore] once the harness lands."]
async fn leader_watchdog_miss_triggers_failover() {}
