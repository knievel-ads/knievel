#[tokio::test]
#[ignore = "chaos suite — needs the compose harness + a side connection running a tight pg_notify loop. Activate by flipping #[ignore] once the harness lands."]
async fn notify_queue_overflow() {}
