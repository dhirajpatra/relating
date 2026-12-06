# R1 — Aura Connection and Migration

Base path: `/api/v1`. Migration moves graph data from a project's local Relate
store to Neo4j/Aura over a built-in Bolt v4 client (TLS with verified
certificates for `+s` URIs). Application-code portability arrives with the
Portability Compiler (R3); R1 migrates data, schema objects, and contracts.

## Connections

- `POST /projects/{id}/connections/aura` — `{name, uri, username?, database?, auth_env_var?}`.
  The URI must be `bolt://`, `bolt+s://`, `neo4j://`, or `neo4j+s://` and must
  not embed credentials. Passwords are never stored: `auth_env_var` (default
  `AURA_PASSWORD`) names the environment variable read at runtime.
- `GET /projects/{id}/connections/aura`, `DELETE .../aura/{conn_id}`.
  The list also includes the `.env` connection when `AURA_URI` plus a
  resolvable `AURA_PASSWORD` are set (stable id derived from the URI; see
  `docs/secrets.md`). It cannot be deleted; unset `AURA_URI` to hide it.
- `POST .../aura/{conn_id}/test` — fresh TCP+TLS+Bolt handshake with auth;
  returns reachability, server agent, and Bolt version. Unreachable targets
  yield `502 AURA_UNREACHABLE`, bad credentials `502 AURA_AUTH_FAILED`.
  Accepts stored ids and the `.env` connection id alike.

## One-shot script

`./migrate-aura.sh` starts the Docker stack (server alone by default;
add `--profile postgres --profile ollama` when those are needed), seeds
the `aura-fill` demo graph when it is missing (24 fictional employees →
42 nodes, 72 relationships), then runs the whole workflow below, verifies,
and writes the audit report to `migration-<id>-report.json`. It aborts
before approval when the dry run reports blockers, prints the plan summary
(counts, warnings, MERGE mode), and requires an interactive yes or `--yes`
— approval is never automatic. Options: `--project ID`, `--connection
CID`, `--fresh` (rebuild the demo graph, with confirmation), `--yes`
(non-interactive), `--no-build`, `--up-only` (start the stack without
migrating), `--down` (stop the stack afterwards). The same flow is
available headlessly as `relating aura migrate --project ID --connection
CID [--yes] [--report out.json]`, which is unit-testable where the shell
is not; the script stays as the thin Docker wrapper.

## Workflow (approval-gated)

1. `POST /projects/{id}/migrations/analyze` — `{connection_id?, aura_tier?}`.
   Stateless: source findings plus target findings (or an honest unreachable
   note). `aura_tier` (preset id, `<N>gb`, `<N>mb`, `custom:<mb>`) enables
   per-tier vector RAM checks; without it, dimensions are still checked and
   RAM fit is reported as needing a tier.
2. `POST /projects/{id}/migrations/plan` — `{connection_id, batch_size?, aura_tier?}`.
   Creates a migration (`planned`) with per-label/type batches, generated
   unique-constraint DDL (on `uid` plus ontology primary keys, applied
   before any `MERGE`), merge-key coverage and property-shape warnings,
   and an embedded dry-run. The tier spec is stored for later re-checks.
3. `POST /projects/{id}/migrations/{mid}/dry-run` — re-checks the target
   read-only plus every deterministic source blocker (vector dimensions,
   property shapes, merge keys, tier capacity). Always reports
   `remote_writes: 0`.
4. `POST .../{mid}/approve` — `{approved: true|false}`. Refuses approval while
   dry-run blockers exist. No remote write happens before this step.
5. `POST .../{mid}/execute` — requires `approved` (or resumes `failed`/`paused`,
   or delta-resyncs `completed`/`verified`). Runs idempotent DDL, then
   versioned `UNWIND`+`MERGE` batches on stable `uid` keys, persisting
   progress plus a high-water mark after every batch. Endpoints are matched,
   never fabricated; nodes without `uid` are counted and skipped;
   relationships carry their own stable `uid` (source id > stable business
   key > legacy content hash) so keyed parallel edges never collapse.
   Created records are stamped with the migration id for rollback; every
   record carries `_version`/`_updated_at` and matched rows only overwrite
   when the incoming version is newer.
6. `POST .../{mid}/verify` — per-label/type counts, per-label content
   hashes, relationship-degree comparison, and property sampling (subset
   semantics); sets `verified` only when everything matches.
7. `POST .../{mid}/rollback` — deletes exactly the records this migration
   created (migration-id tag), then marks the migration `rolled_back`.
   Allowed from `completed`, `verified`, or `failed`. Property updates on
   pre-existing records are not reverted — snapshot the Aura instance
   first when the tier supports it.
8. `GET .../migrations`, `GET .../{mid}`, `GET .../{mid}/report` (manifest).

## Continuous sync (CDC)

- `POST .../{mid}/sync[?propagate_deletes=true]` — delta re-execute of a
  finished migration: re-scans the source with stable `ORDER BY` paging and
  transfers only new/changed records (versioned `MERGE` overwrites only on
  newer `_version`). `progress.sync_mode` is `full` for initial loads and
  `delta` for resyncs; `high_water_mark`/`last_sync` track the last batch.
  Merge-upsert never deletes, so source deletes reach the target only with
  `propagate_deletes=true`, which removes tagged records missing from the
  source (untagged target-native data is never touched).
- `POST .../{mid}/drift` — scheduled drift detector: count + content-hash
  checks without changing migration status (`{drifted, checked_at, report}`).
  Pair with `/shadow/runs` for query-level diffs.
- `GET /projects/{id}/changes?since=<rfc3339>&limit=<n>` — CDC change feed
  over `_updated_at` (missing timestamps count as changed so legacy data
  still syncs). Backs external schedulers.
- Relationship uids prefer source record ids, then stable business keys
  (`uid`, `relationship_uid`, `edge_uid`, `id`, `_uid`, `key`, `uuid`),
  then the legacy content hash. Hash-fallback edges (`#hash:`) are not
  update-stable — a property change re-hashes to a new uid — and execute
  reports how many were written. There is no target-to-source (Aura →
  local) sync in this release.

## Write mode (disclosed, not implied)

Every plan declares `write_mode: "merge_upsert"`, `destructive: false`, and a
`write_semantics` sentence. Execution runs idempotent `MERGE` upserts on
stable `uid` keys: it appends new nodes/relationships and updates matched
properties, and never deletes target data or wipes the instance. Delta pushes
(migrate, add local documents, migrate again) transfer only new/changed
records. No overwrite/full-refresh mode exists in this release, so an approved
migration cannot clobber live Aura data. The UI shows this banner on every
migration before Approve/Execute.

## Tier capacity and property pre-flight (checked before batch writes)

With `aura_tier`, analysis also checks source size against the tier's
published node/relationship caps (`tier_capacity` findings; Free-tier
estimates are 200k nodes / 400k relationships): over-cap sources are
`UNSUPPORTED` and become dry-run **blockers**, near-cap sources need
manual review. Batch sizes above 1000 carry a plan warning (Aura
transaction memory/time limits on wide rows).

Property shapes are sampled from the source graph (200 nodes plus up to
50 relationships per type): nested maps surface as `TRANSFORM` plan
warnings (flatten or JSON-encode), while mixed-type lists are
`UNSUPPORTED` and block approval — Neo4j lists must hold a single type,
so the write would fail on Aura. Merge-key coverage is checked too:
nodes without `uid` are skipped at execute time (warned), and a source
with no `uid` at all blocks.

## Vector index fit (checked before batch writes)

Neo4j vector indexes require 1–4096 dimensions and a single vector per index.
Analysis reports `vector_index_fit` findings per embedding profile:

- Dimensions outside 1–4096 are `UNSUPPORTED` and become dry-run **blockers**,
  so approval is refused instead of failing mid-transfer on Aura.
- With `aura_tier`, estimated float32 vector bytes are checked against a
  conservative 25% of tier RAM: fits are `SUPPORTED`, tight fits need manual
  review, over-budget loads are `UNSUPPORTED` with remediation (larger tier,
  fewer vectors, smaller model).
- Multiple profiles get one `TRANSFORM` note: plan one `CREATE VECTOR INDEX`
  per profile on its own label/property.

Tier RAM figures are documented estimates — confirm against the Aura console
and measure index builds on staging. The Performance Advisor (R6) runs the
same checks headlessly via `vectors` + `aura_tier` (see `advisor.md`).

## Spark connector pre-flight (advisory, never blocking)

The Neo4j Connector for Apache Spark requires one type per DataFrame column
while Neo4j allows mixed types per property, so Spark reads of mixed
properties fail with a `ClassCastException` unless the reader pins an
explicit schema. Analysis samples up to 50 nodes per label (and per
relationship type) and reports `spark_types` findings: conflicts are
`REQUIRES_MANUAL_REVIEW` with a coercion-or-schema remediation, clean scans
are `SUPPORTED`. These findings never become dry-run blockers — mixed types
migrate to Aura untouched and only matter when Spark reads the graph back.

- `GET /projects/{id}/migrations/spark-schema` — the sampled type report
  (`columns` with observed/resolved Spark types, `conflicts`,
  `recommended_strategy`) plus per-label copy-paste artifacts: a Scala
  `StructType` for the connector's `.schema(...)` and a Spark SQL DDL
  string for PySpark's `.schema("...")`. Conflicted columns resolve to
  `STRING`, matching the connector's `schema.strategy=string` fallback.
- `GET /projects/{id}/migrations/{mid}/spark-scripts` — the stored plan's
  DDL rendered as indexed `script.N` write options (1-based, ascending),
  the documented workaround for `schema.optimization.*` being ignored
  with a custom `query` (connector 5.5+), plus a copy-paste write
  fragment and usage note.

## Limits (stated, not silent)

- `neo4j://` URIs follow Bolt routing (ROUTE → writer) like official
  drivers, falling back to the direct connection when the target answers
  no routing table. `bolt://` URIs always connect directly.
- `+ssc` (self-signed) URIs are rejected; use trusted certificates.
- Execution runs inside the request in R1; very large graphs should be
  migrated in planned batches and resumed if interrupted.

## Live verification

Protocol conformance is covered by PackStream unit tests and an end-to-end
suite against an in-test fake Bolt server. A real-server check is available
as an ignored test:

```bash
NEO4J_URI=neo4j+s://<host> NEO4J_USER=neo4j NEO4J_PASSWORD=<pw> \
  cargo test -p relating-migrate -- --ignored
```
