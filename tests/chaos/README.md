# Chaos / degraded-mode skeletons

The repository currently contains **nine deferred skeletons**:

- `chaos_db_writer_unreachable.rs`
- `chaos_listen_drops.rs`
- `chaos_notify_overflow.rs`
- `chaos_aurora_failover.rs`
- `chaos_event_channel_saturation.rs`
- `chaos_jwks_unreachable.rs`
- `chaos_pool_exhaustion.rs`
- `chaos_leader_watchdog_miss.rs`
- `chaos_minio_midflight.rs`

Each file has one `#[tokio::test]`, and every scenario is `#[ignore]` with the
missing injection mechanism in its reason. There is no compose fault-injection
harness under `tests/chaos/` today. Consequently neither per-change CI nor
`.github/workflows/nightly.yml` executes or claims chaos coverage.

`cargo xtask test-shape` enforces only this boundary: `chaos_*` is an accepted,
explicitly deferred target class, every test in that class remains ignored, and
no CI selector silently starts running it. That gate does **not** prove degraded
behavior.

## Activation contract

Activating a scenario requires one focused change that:

1. adds a reproducible harness (for example an isolated compose project);
2. implements the fault injection and recovery assertion;
3. removes `#[ignore]` from that scenario;
4. adds an explicit workflow selector whose failures are not masked; and
5. updates `TESTING.md` with the coverage actually observed.

Likely mechanisms include `iptables`/`tc`, `pg_terminate_backend`, process pause
or kill, and a controllable JWKS/MinIO stand-in. Those are design notes, not
present capabilities.

See `REQUIREMENTS.md` § 10.9 and `TESTING.md` § 9 for the intended behavior.

## Intended scenarios

### `chaos_aurora_failover.rs`

Asserted behavior: loader reconnects to the writer endpoint; advisory lock
released and re-acquired by another pod within 30 s. The leader handle's
watchdog confirms partition / rollup maintenance still ticks.

Injection: `docker compose restart knievel-postgres`. With NOTIFY drop on
failover (CLAUDE.md gotcha note + REQUIREMENTS.md § 11 risks), this is the
closest local approximation of an Aurora failover event.

1. compose up with replicaCount=2
2. identify the current leader via /version's leader block
3. docker compose restart knievel-postgres
4. assert the previous leader's advisory lock is released
5. assert another pod's /version shows it as the leader within 30 s
6. assert partition manager still runs (watchdog stays green)

### `chaos_db_writer_unreachable.rs`

Asserted behavior (per § 10.9):

- The decision endpoint **continues serving** from the in-memory snapshot.
- Management writes return `503 / db_writer_unreachable`.
- Impression and click pings still work (events buffer in the channel).

Injection: `iptables -A OUTPUT -p tcp --dport 5432 -j DROP` against the
compose `knievel-postgres` container, applied from the `chaos-injector`
sidecar with `NET_ADMIN` capability.

1. compose up the stack with the chaos-injector sidecar
2. issue a baseline decision; assert 200
3. injector: iptables drop on 5432 outbound from knievel
4. assert subsequent management writes return 503 db_writer_unreachable
5. assert decisions still 200 (snapshot fallback)
6. assert /e/i/<sig> still 200/204 (channel buffers)
7. injector: iptables flush
8. assert recovery: writes return 2xx again within 30 s

### `chaos_event_channel_saturation.rs`

Asserted behavior: decision endpoint **fails fast** at 503 — events would
otherwise drop silently; pings (`/e/...`) still succeed at signature-verify
level but may be dropped if the channel is fully wedged. Recovery clears the
failure.

Injection: `tc qdisc add dev eth0 root tbf rate 1bit burst 1500 latency 1s`
from the chaos-injector to throttle the flusher's outbound traffic to
Postgres. With the channel capacity at 10000 events, a few seconds of
decision load fills it.

1. compose up
2. injector: tc throttle on knievel→postgres traffic to 1 bit/s
3. drive decisions at high rate from the load harness
4. assert: channel reaches capacity within ~10 s
5. assert: subsequent decisions return 503 event_channel_saturated
6. injector: tc qdisc del root
7. assert: channel drains, decisions return to 200

### `chaos_jwks_unreachable.rs`

Asserted behavior: cached keys serve until TTL expires; after TTL, JWT
validation starts failing for that issuer (other issuers unaffected); cache
refresh attempts continue at backoff. `kid` cache miss → 401 for that
issuer.

Injection: iptables rule on the wiremock container's port to block egress;
the wiremock service hosts the JWKS document when reachable.

1. compose up with wiremock serving JWKS for issuer A
2. valid JWT for issuer A → 200
3. injector: iptables drop on wiremock:8080
4. valid JWT for issuer A still → 200 (cached) until TTL
5. wait for TTL + small jitter
6. assert: kid cache miss → 401 for issuer A
7. assert: opaque tokens (and any second issuer) still work

### `chaos_leader_watchdog_miss.rs`

Asserted behavior: process exits non-zero after a successful-run gap exceeds
`watchdog_hours`; k8s reschedules the pod; advisory lock is released;
another pod elects.

Injection: `docker compose pause <leader>` for `watchdog_hours + 1`.
Postgres clock skew is the underlying observable — the watchdog reads
`last_successful_run_at` from `knievel.config_version` (or the leader
heartbeat table) and compares to now().

1. compose up with replicaCount=2; watchdog_hours=10s via env override
2. identify the leader
3. docker compose pause <leader>
4. wait > watchdog_hours
5. assert: paused leader exits non-zero on resume
6. assert: the other pod /version reports leadership
7. assert: /readyz exposed the watchdog warning during the gap

### `chaos_listen_drops.rs`

Asserted behavior: snapshot loader reconnects with backoff; poll backstop
catches any divergence within 5 s.

Injection: side psql connection runs `pg_terminate_backend(<pid>)` against
the loader's `LISTEN` connection (identified by `application_name`).

1. compose up
2. observe loader's connection in pg_stat_activity (filter by
   application_name = 'knievel-snapshot-loader')
3. side psql: SELECT pg_terminate_backend(pid)
4. management write to mutate snapshot state
5. wait ≤ 5 s, decision sees the new state (poll backstop catches the missed
   NOTIFY)

### `chaos_minio_midflight.rs`

Asserted behavior: client gets 5xx; no partial creative row is committed
(the upload handler must finalize the object in the object store before
recording `image_url` on the creative row).

Injection: kill MinIO container during a multi-part upload.

1. compose up with MinIO + knievel
2. start a multi-part image upload to /v1/projects/{p}/creatives/{id}/image
3. midway through the upload (after the first part lands in MinIO), `docker
   compose kill knievel-minio`
4. assert: client receives 5xx
5. assert: GET /v1/projects/{p}/creatives/{id} shows image_url unchanged (no
   partial row was committed)
6. cleanup: `docker compose start knievel-minio` and confirm a retry
   succeeds end-to-end

### `chaos_notify_overflow.rs`

Asserted behavior: loader handles dropped notifies; poll backstop reconciles
state.

Injection: spam `pg_notify('knievel_config', '<bogus>')` from a side
connection at thousands per second; Postgres caps the NOTIFY queue at 8GB
and after that NOTIFYs return errors.

1. compose up
2. side conn: loop pg_notify('knievel_config', repeat('x', 7500)) until
   queue saturates
3. legit management write
4. assert decision sees the change within 5 s (poll backstop catches it even
   when NOTIFY was dropped)

### `chaos_pool_exhaustion.rs`

Asserted behavior: all endpoints return 503 except `/healthz` and
`/metrics`; status code is `503 / db_pool_exhausted`. Recovery clears once
connections are released.

Injection: open `database.maxConnections` side connections from a separate
test process and hold them open with `pg_sleep(60)` so the knievel pool
can't acquire any.

1. compose up; max_connections in config sets the pool ceiling
2. side: open N=max_connections connections, each runs SELECT pg_sleep(60)
3. assert: /healthz returns 200
4. assert: /metrics returns 200
5. assert: /v1/projects/{p}/decisions returns 503 with error.code =
   db_pool_exhausted
6. release the side connections
7. assert: endpoints return to 200 within a few seconds
