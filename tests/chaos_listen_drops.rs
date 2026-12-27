#[tokio::test]
#[ignore = "chaos suite — needs the compose harness + a side psql with pg_terminate_backend privilege. Activate by flipping #[ignore] once the harness lands."]
async fn listen_connection_drops() {}
