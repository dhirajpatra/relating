## Inspiration

Modern AI applications need more than vector search and flat document retrieval. They need connected knowledge, contextual understanding, relationships, and the ability to reason across complex data.

We were inspired by the potential of [Relate](https://relatedb.ai/) as a lightweight, developer-friendly graph database and the enterprise capabilities of Neo4j Aura. We wanted to bring these worlds together with AI, GraphRAG, and ontology engineering into one unified platform.

Our vision was to make graph-powered AI development accessible to every developer — from local experimentation to enterprise deployment — without requiring developers to rewrite queries or build the entire infrastructure themselves. Most recently, we attacked the last mile of Aura adoption itself: pre-flighting the Spark connector issues that stall enterprise teams, and giving AI agents a safe local memory where they can rehearse before they operate on production.

This is how **Relating** was born: Relate + Intelligence.

## What it does

Relating is an AI-native, developer-first platform for graph development, GraphRAG engineering, ontology management, Graph DevOps, and intelligent agent integration.

Its core capabilities include:

- **Graph Development Workbench:** Create, manage, query, and visualize isolated graph projects using Relate.
- **AI-Powered Knowledge Engineering:** Ingest CSV, JSON, plain text, PDF, and DOCX files — plus SQL databases, REST APIs, and lakehouse file drops — with full source lineage, transforming them into connected knowledge graphs through AI-assisted entity extraction, relationship discovery, and approval-gated ontology generation.
- **Hybrid GraphRAG & Evaluation:** Combine vector search, full-text search, and Cypher graph traversal via Reciprocal Rank Fusion (RRF) to deliver grounded answers with traceable citations and evaluation metrics:
  $$\text{RRF}(d) = \sum_{r \in R} \frac{1}{k + \text{rank}_r(d)}$$
- **Mandatory AI Service:** Integrate configurable local (Ollama) and hosted (OpenAI-compatible) AI providers for reasoning, embeddings, extraction, reranking, and evaluation.
- **Neo4j Aura Migration & Zero-Rewrite Backend Flip:** Run pre-flight compatibility, vector-index, and tier-capacity fit checks, preview dry-run plans, execute idempotent merge-upsert transfers over Bolt, verify counts and constraints, pre-flight Spark connector reads with mixed-type detection and explicit-schema export, and flip applications between Relate and Neo4j Aura without rewriting a single query.
- **Continuous Delta Sync:** Re-sync finished migrations on demand with stable ordered scans, watermark state, newer-version-wins conflict reconciliation, explicit delete propagation, drift detection, and a CDC change feed — no new plan/approve cycle required.
- **Enterprise Identity & Compliance:** Log in via OIDC single sign-on, enforce viewer/editor/admin RBAC with second-actor migration approvals, and export the hash-chained, tamper-evident audit log as JSON or CSV.
- **Graph DevOps & Portability Engine:** Manage schema-as-code revisions and diffs, scan repositories with the Portability Compiler (now with GDS and Databricks pre-flight rules), run CI/CD validation gates via the `relating` CLI and GitHub Actions, replay shadow traffic across backends, generate synthetic fixtures including the NorthWind PLUS living-business template, and get sizing/performance recommendations.
- **MCP Integration:** Expose 12 project-scoped read-only tools plus approval-gated `write_cypher` and `record_memory` write tools over stdio and Streamable HTTP so developer tools and AI agents such as Claude Code, Codex, and Cursor can connect safely — with SSO session tokens scoped per project, editor-grant enforcement on writes, and audit logging on every call.
- **Agent Memory & Rehearse-Then-Act:** Give every agent a per-project `memory.rl` graph — learned concepts, a proven-Cypher library, question history, and rehearsal runs — that never migrates to Aura, so agents understand the business, rehearse decisions locally, and operate on production only through governed, approved paths.
- **Python & TypeScript SDKs:** Integrate applications through zero-dependency clients covering the full API, with the `RELATING_TARGET` backend flip and typed errors in both languages.

Relating is designed to remain a complete graph development and GraphRAG platform even when users never migrate to Neo4j Aura.

## How we built it

We built a modular monolith combining Rust, React, and TypeScript across 18 specialized crates, a 12-tab workbench, and two client SDKs:

- **Rust + Axum + Tokio:** Backend control plane, REST API, policy enforcement, OIDC/RBAC auth gate with audit middleware, shadow replay, portability compiler (now with GDS/Databricks rules), data-connector sync, and Bolt migration engine with Spark pre-flight (`relating-core`, `relating-server`, `relating-migrate`, `relating-portability`, `relating-shadow`, `relating-advisor`, `relating-connectors`, `relating-memory`).
- **Relate & `GraphBackend` Abstraction:** Embedded project-scoped Relate stores (`.rl` / directory stores) behind a unified `GraphBackend` interface (`RelateBackend` and `Neo4jBackend`) that enables seamless Relate $\leftrightarrow$ Aura cutover, now extended with watermarked change scans for delta sync and a per-project `memory.rl` agent-memory store that migration never touches.
- **React + TypeScript + Cytoscape.js:** A 12-tab developer workbench covering Sources, Ontology, Graph Explorer, Cypher Console, AI Service, Retrieval & Q&A, Agents, Aura Migration, Schema & Contracts, Portability, Shadow & Debug, and Test Data & Advisor.
- **AI Provider Abstraction (`relating-ai`):** Required provider adapters for chat, embeddings, structured extraction, reranking, and LLM-as-a-judge evaluation, isolating embedding profiles by model ID, modality, and vector dimension $d$.
- **Rust-Native Ingestion (`relating-ingest`):** In-process parsing and chunking pipelines for PDF, DOCX, CSV, JSON, and unstructured text with row/chunk provenance, plus incremental re-ingest that skips byte-identical sources via `last_ingested_hash`.
- **Living-Business Template (`relating-synth/business`):** Seeded, deterministic NorthWind PLUS simulation — customer orders, inventory purchase orders, multi-level approvals, supplier quotations, deliveries, and shipments — with stable uids and a matching `northwind-plus-ontology.json` fixture, so the template materializes, migrates, and verifies like any profiled fixture.
- **Data Connectors (`relating-connectors`):** Read-only-gated SQL sources (SQLite/Postgres/MySQL over one sqlx driver pool) and REST sources (auth via secret references, offset/page pagination, `Retry-After`-aware backoff, rate limiting), mapped to normalized records with stable uid keys, plus lakehouse file sources that sync CSV/JSON/JSONL drops incrementally by filename watermark.
- **SQLite & PostgreSQL Metadata:** Local SQLite persistence alongside team PostgreSQL schema provisioning and validation, now also storing identity (users, grants, sessions), the append-only audit chain, connector registries, and sync watermarks — paired with runtime secret resolution via environment variables, mounted secret files, or the OS keychain.
- **Dependency-Free SSO (`relating-core/identity`):** OIDC login/callback sessions with hand-rolled HS256 JWT verification (HMAC-SHA256, base64url, constant-time compare) — no new dependencies.
- **MCP & CLI (`relating-mcp`, `relating-cli`):** Standardized stdio/HTTP MCP server with boot-snapshotted tokens and project-scoped sessions (read-only by default; `write_cypher`/`record_memory` register only with `--allow-writes`/`RELATING_MCP_WRITES=1` and enforce editor grants for sessions), and headless CLI for CI/CD gates, contract tests, and debugging.
- **Client SDKs (`sdks/python`, `sdks/typescript`):** Zero-dependency Python client (stdlib `urllib`) and zero-runtime-dependency TypeScript client (universal `fetch`), both live-verified against a real server.
- **Docker:** One-command local startup (`./start.sh`) and reproducible `docker compose` deployment.

## Challenges we ran into

Building an end-to-end path from local embedded graph prototyping to cloud Aura production surfaced several deep engineering challenges:

- **Bridging Relate and Neo4j Aura Without Query Rewrites:** Embedded Relate and Neo4j Aura differ in index DDL, constraint syntax, vector index rules, and tier memory limits. We had to build a versioned capability registry (`SUPPORTED`, `RECREATE`, `TRANSFORM`, `UNSUPPORTED`, `REQUIRES_MANUAL_REVIEW`), a Portability Compiler, and pre-flight Aura vector-index fit checks so developers catch incompatibilities before deployment.
- **Preventing Vector Space Corruption:** Supporting multiple embedding models across prose, tables, and code risked mixing incompatible embeddings. We enforced strict profile isolation so cosine similarity

$$\cos(\mathbf{u}, \mathbf{v}) = \frac{\mathbf{u}^\top \mathbf{v}}{\lVert \mathbf{u} \rVert \lVert \mathbf{v} \rVert}$$

is only ever computed within matching `(provider, model_id, dimensions)` spaces.
- **Safe, Repeatable Cloud Migrations:** Startups rarely perform a single one-time cutover; they iterate locally and sync updates to staging/production. Designing resumable, idempotent merge-upsert batch transfers over Bolt—complete with dry-run gates, explicit disclosure of target mutations, count/sample verification, and audit manifests—required strict state boundaries.
- **Incremental Sync Without a CDC Log:** Relate exposes no change log, so we built the next best thing: stable `ORDER BY` paging immune to concurrent-write page drift, persistent watermarks, `_version`/`_updated_at` compare-and-set writes, and explicit opt-in delete propagation — because merge-upsert alone can neither detect nor propagate deletes.
- **Auth Without New Dependencies:** A read-only package registry forced hand-rolled HS256 JWT verification, constant-time token comparison, and fail-closed secret backends. The fail-closed change then exposed a latent split-test-lock race over process environment, which we fixed by unifying to one shared lock per crate.
- **SQL Drivers That Only Speak Primitives:** The sqlx `Any` pool covers nine primitive column kinds and ships no TLS stack here, so temporal/UUID columns must cast to text in user queries and `sslmode=require` is rejected with a named follow-up — an honest subset beats a silently broken superset.
- **Proxies That Swallow Loopback:** Sandbox and corporate `ALL_PROXY` settings route even `127.0.0.1` through the gateway, breaking REST connectors and SDK tests. Every HTTP client now bypasses proxies for loopback while honoring them remotely.
- **Multi-Format Ingestion with Provenance:** Parsing CSV, JSON, PDF, and DOCX files while maintaining exact source-to-node lineage and transparent, editable ontology proposals required decoupling document parsing from schema-constrained AI extraction.
- **Secure Agent Access & Team Secret Hygiene:** Exposing graph tools to external coding agents over MCP without leaking Aura credentials or allowing unrestricted graph mutations meant enforcing project-scoped read-only defaults, explicit opt-in write tools with editor-grant enforcement, bounded query limits, per-project session scoping, and runtime secret resolution via OS keychains and mounted files rather than committing secrets.
- **Spark's Single-Type Columns vs Neo4j's Mixed Properties:** The Spark connector requires one type per DataFrame column while Neo4j happily stores mixed types, so enterprise reads fail with `ClassCastException`. We built a per-label/per-property sampler that flags conflicts as advisory findings and exports explicit `.schema(...)` snippets — plus `script.N` DDL options and GDS/Databricks rules — all verified against Neo4j's own known-issues docs, without ever blocking the Aura migration they don't affect.
- **Agents That Act Without Breaking Production:** Answering questions is easy; operating a business is not. We split the world in two: Aura as the system of record, and a local `memory.rl` graph as the agent's playground for ontology, proven queries, and rehearsal runs. Governed write tools (`confirm`-gated, editor-grant-enforced, audit-logged) complete the rehearse-then-act loop, so nothing reaches production unapproved.

## Accomplishments that we're proud of

We delivered all core milestones (A–E), releases (R1–R6), and enterprise tracks (E1–E3) — plus an Aura-adoption track (Spark pre-flight, GDS/Databricks rules, agent memory, living-business template) — turning Relating into a working end-to-end GraphRAG, Graph DevOps, and enterprise sync platform:

- **Zero-Rewrite Relate $\leftrightarrow$ Aura Backend Flip:** Developers prototype locally against Relate and switch production traffic to Neo4j Aura through a unified backend abstraction without rewriting application queries.
- **Full Graph DevOps Lifecycle:** Beyond basic CRUD and visualization, Relating ships with schema-as-code diffing, a Cypher Portability Compiler with GDS/Databricks rules, GitHub Actions CI/CD gates, dual-backend shadow testing, a GraphRAG trace debugger, synthetic data generation including the NorthWind PLUS template, and a performance/sizing advisor.
- **Complete Multi-Format Ingestion & Hybrid GraphRAG:** End-to-end ingestion across CSV, JSON, text, PDF, DOCX, SQL, REST, and lakehouse drops with human-in-the-loop ontology approval, multi-profile embeddings, hybrid RRF retrieval, and grounded Q&A with citations.
- **Verified Aura Migration with Pre-Flight Fit Checks:** Automated Aura tier, vector-index, and Spark connector compatibility validation, dry-run simulation, idempotent merge-upsert transfer over Bolt, and post-migration verification reports.
- **Continuous Sync with Conflict Reconciliation (E1):** Delta re-execution with stable scans, watermarks, versioned newer-wins merges, opt-in delete propagation, drift detection, and a change feed — all integration-tested against a fake Bolt server.
- **SSO, RBAC & Tamper-Evident Audit (E2):** OIDC login with session tokens, viewer/editor/admin grants, second-actor migration approvals, 401 lockout, and a hash-chained audit log with verified JSON/CSV export.
- **Connectors & Client SDKs (E3):** SQL, REST, and lakehouse connectors with managed sync, incremental ingest, and zero-dependency Python/TypeScript SDKs — both proven live against a real server (which caught a real nullable-bool 422 the mocks missed).
- **Agent Memory with Rehearse-Then-Act:** A per-project `memory.rl` graph holding learned concepts, proven Cypher, question history, and rehearsal runs — the agent's playground that never migrates — with approval-gated MCP write tools completing the understand → rehearse → operate loop.
- **MCP-First & Team-Ready Architecture:** Out-of-the-box MCP connectivity for Claude Code, Codex, and Cursor (12 read-only tools plus governed `write_cypher`/`record_memory`), backed by PostgreSQL team metadata provisioning and OS keychain / secret-file credential management.

## What we learned

- **Graph Portability Must Be Built In From Day One:** Treating cloud migration as an afterthought leads to painful rewrites. Designing `GraphBackend` abstractions, schema-as-code, and portability checks into the core architecture makes local-to-cloud graduation predictable.
- **GraphRAG Needs Engineering Rigor Beyond Vector Search:** Reliable answers depend on approval-gated ontologies, entity resolution, strict embedding-space isolation, hybrid retrieval, and trace-level evaluation.
- **Developer Adoption Hinges on Day-One Simplicity:** Letting a developer run `./start.sh` with zero cloud accounts, experiment on local PDFs and CSVs, connect their favorite AI coding agent via MCP, and only spin up Neo4j Aura when ready removes the biggest barrier to graph adoption.
- **Transparency Builds Trust in AI & Migrations:** Whether an AI is proposing an ontology or a migration engine is writing batches to Neo4j Aura, explicit dry runs, merge-upsert disclosures, and approval gates are essential for developer confidence.
- **Ship the Honest Subset:** When the environment blocks the ideal (no TLS stack, no RS256, no Vault), a smaller surface with explicit errors naming each follow-up beats a broad one that fails mysteriously.
- **Mock-Tested SDKs Still Need a Live Server:** Eleven passing mocked Python tests missed a nullable-bool 422 that one live run against `target/debug/relating-server` caught instantly — both SDKs now prove themselves end to end.
- **Adoption Lives in the Last Mile:** Enterprise teams stall on unglamorous blockers — a mixed-type property crashing Spark inference, a GDS projection created twice, a Shared-mode Databricks cluster. Pre-flight checks that name the exact limitation and its workaround do more for adoption than another feature.
- **Agents Need a Playground, Not Just a Database:** An agent that can only query cannot operate, and one that writes freely cannot be trusted. A separate memory graph for learning and rehearsal, fenced off from the production system of record, is what makes governed operation possible.

## What's next for Relating

With the core platform, Graph DevOps tooling, Relate-to-Aura migration pipeline, continuous sync, enterprise identity, connectors, SDKs, agent memory, and Spark pre-flight complete, our next steps focus on packaging and closing the deferred follow-ups:

1. **Desktop & Kubernetes Packaging:** Shipping standalone desktop builds via Tauri and Helm charts for multi-tenant Kubernetes deployments.
2. **Secrets & Auth Follow-Ups:** Adding HashiCorp Vault / cloud KMS secret backends, RS256 JWT verification with a server-side authorization-code exchange, and SQL TLS support.
3. **Toward Real-Time Sync:** Evolving on-demand delta sync with a background poll worker and, eventually, a live CDC tail for streaming replication.
4. **Agent Operations UI & Remaining Write Tools:** Surfacing agent memory and Spark pre-flight in the workbench, and shipping the remaining MCP write tools (`ingest_source`, `create_ontology_revision`, `execute_approved_migration`) under the same approval gates.

**Relating — Connect your data. Understand your knowledge. Empower your agents.**
