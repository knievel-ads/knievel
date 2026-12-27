use criterion::{black_box, criterion_group, criterion_main, Criterion};

use knievel::hmac::{sign, verify, SignaturePayload};

const TTL_SECS: u64 = 60 * 60 * 24 * 30;
const NOW_SECS: u64 = 1_700_000_001;

fn payload() -> SignaturePayload {
    SignaturePayload {
        project_id: "pj_AbCdEfGhIj".into(),
        ad_id: 12_345,
        creative_id: 67_890,
        placement_id_hash: [0u8; 16],
        issued_at_secs: 1_700_000_000,
        nonce: [0u8; 8],
    }
}

fn bench_verify(c: &mut Criterion) {
    let secret_now = b"secret-current-32-bytes-of-data!!!".to_vec();
    let secret_prev = b"secret-previous-32-bytes-of-data!!".to_vec();
    let signed = sign(&payload(), &secret_now);

    c.bench_function("hmac::verify hot (current secret)", |b| {
        b.iter(|| {
            black_box(verify(black_box(&signed), &secret_now, None, NOW_SECS, TTL_SECS).is_ok());
        });
    });

    c.bench_function("hmac::verify cold (current + previous fallback)", |b| {
        let signed_prev = sign(&payload(), &secret_prev);
        b.iter(|| {
            black_box(
                verify(
                    black_box(&signed_prev),
                    &secret_now,
                    Some(&secret_prev),
                    NOW_SECS,
                    TTL_SECS,
                )
                .is_ok(),
            );
        });
    });
}

criterion_group!(benches, bench_verify);
criterion_main!(benches);
