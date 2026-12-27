#![expect(
    clippy::expect_used,
    reason = "a benchmark that cannot build its fixture has nothing to measure"
)]

use std::sync::OnceLock;

use std::hint::black_box;

use iai_callgrind::{library_benchmark, library_benchmark_group, main};

use knievel::auth::Principal;
use knievel::decisions::{decide_pure, DecisionsRequest};
use knievel::snapshot::ProjectSnapshot;

#[expect(dead_code, reason = "each benchmark uses part of the shared fixture")]
mod common;
use common::{
    bench_principal, synthesize_force_request, synthesize_request, synthesize_snapshot,
    SnapshotShape, NOW_MS, PROJECT_ID, SNAPSHOT_VERSION,
};

// Built outside the measured call, because callgrind counts every instruction in it.

fn snap_100() -> &'static ProjectSnapshot {
    static S: OnceLock<ProjectSnapshot> = OnceLock::new();
    S.get_or_init(|| synthesize_snapshot(SnapshotShape::new(100, 1, 1.0)))
}
fn snap_1k_sel10() -> &'static ProjectSnapshot {
    static S: OnceLock<ProjectSnapshot> = OnceLock::new();
    S.get_or_init(|| synthesize_snapshot(SnapshotShape::new(1_000, 1, 0.10)))
}
fn snap_1k_sel100() -> &'static ProjectSnapshot {
    static S: OnceLock<ProjectSnapshot> = OnceLock::new();
    S.get_or_init(|| synthesize_snapshot(SnapshotShape::new(1_000, 1, 1.0)))
}

fn req_1() -> &'static DecisionsRequest {
    static R: OnceLock<DecisionsRequest> = OnceLock::new();
    R.get_or_init(|| synthesize_request(1))
}
fn req_4() -> &'static DecisionsRequest {
    static R: OnceLock<DecisionsRequest> = OnceLock::new();
    R.get_or_init(|| synthesize_request(4))
}
fn req_force() -> &'static DecisionsRequest {
    static R: OnceLock<DecisionsRequest> = OnceLock::new();
    R.get_or_init(|| synthesize_force_request(100))
}

fn principal() -> &'static Principal {
    static P: OnceLock<Principal> = OnceLock::new();
    P.get_or_init(bench_principal)
}

#[library_benchmark]
fn iai_decide_n100_p1_sel100() {
    let outcome = decide_pure(
        black_box(snap_100()),
        SNAPSHOT_VERSION,
        principal(),
        PROJECT_ID,
        black_box(req_1()),
        NOW_MS,
        false,
    )
    .expect("decide_pure rejected fixture input");
    black_box(outcome);
}

#[library_benchmark]
fn iai_decide_n1k_p1_sel10() {
    let outcome = decide_pure(
        black_box(snap_1k_sel10()),
        SNAPSHOT_VERSION,
        principal(),
        PROJECT_ID,
        black_box(req_1()),
        NOW_MS,
        false,
    )
    .expect("decide_pure rejected fixture input");
    black_box(outcome);
}

#[library_benchmark]
fn iai_decide_n1k_p1_sel100() {
    let outcome = decide_pure(
        black_box(snap_1k_sel100()),
        SNAPSHOT_VERSION,
        principal(),
        PROJECT_ID,
        black_box(req_1()),
        NOW_MS,
        false,
    )
    .expect("decide_pure rejected fixture input");
    black_box(outcome);
}

#[library_benchmark]
fn iai_decide_n1k_p4_sel100() {
    let outcome = decide_pure(
        black_box(snap_1k_sel100()),
        SNAPSHOT_VERSION,
        principal(),
        PROJECT_ID,
        black_box(req_4()),
        NOW_MS,
        false,
    )
    .expect("decide_pure rejected fixture input");
    black_box(outcome);
}

#[library_benchmark]
fn iai_decide_force_override() {
    let outcome = decide_pure(
        black_box(snap_1k_sel100()),
        SNAPSHOT_VERSION,
        principal(),
        PROJECT_ID,
        black_box(req_force()),
        NOW_MS,
        true,
    )
    .expect("decide_pure rejected fixture input");
    black_box(outcome);
}

library_benchmark_group!(
    name = decide;
    benchmarks =
        iai_decide_n100_p1_sel100,
        iai_decide_n1k_p1_sel10,
        iai_decide_n1k_p1_sel100,
        iai_decide_n1k_p4_sel100,
        iai_decide_force_override,
);

main!(library_benchmark_groups = decide);
