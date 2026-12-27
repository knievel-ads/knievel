#[tokio::test]
#[ignore = "chaos suite — needs the compose harness with a MinIO container the test can `docker kill` mid-upload. Activate by flipping #[ignore] once the harness lands."]
async fn minio_killed_midflight() {}
