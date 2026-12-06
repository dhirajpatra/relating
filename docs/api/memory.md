# Agent Memory — Learn, Rehearse, Operate

Base path: `/api/v1`. Agent memory is the Relate-side graph where an AI
agent learns the business ontology, keeps a proven-Cypher library, and
records rehearsal runs and governed operations. The business itself lives
in Aura (the system of record); memory lives in `memory.rl` next to
`graph.rl` and is never migrated — migration scans `graph.rl` only.
Project deletion removes the whole project directory, memory included.

## Schema

- `MemoryConcept` — learned business ontology entries (`name`,
  `description`, `source_ontology_id?`).
- `MemoryQuery` — proven Cypher statements (`name`, `cypher`,
  `dialect: relate|aura`, `verified`, `use_count`), each `ADDRESSES`
  the concepts it answers.
- `MemoryEpisode` — question/decision/operation history (`kind`,
  `summary`, `detail?`, `outcome?`), each optionally `ANSWERED_BY` the
  query that produced it.
- `MemoryRun` — rehearsal and governed-operation records (`kind:
  rehearsal|operation`, `status: planned|passed|failed|approved|executed`,
  `summary`, `plan_json?`), each optionally `ABOUT` the episode it
  rehearses or executes.

All writes are `MERGE` on stable `uid` keys with bound parameters, and
every write reads its node back. Links require existing endpoints:
unknown concept/query/episode uids 404 without writing anything.

## Endpoints

- `POST /projects/{id}/memory/concepts` — `{name, description?,
  source_ontology_id?}`. `GET .../memory/concepts?limit=`.
- `POST /projects/{id}/memory/queries` — `{name, cypher,
  dialect?: relate|aura, concepts?: [uid]}`.
  `GET .../memory/queries?concept=&verified_only=&limit=` — with
  `concept`, only verified queries addressing it, most-used first.
- `POST .../memory/queries/{uid}/verify` — marks the query verified
  (it ran successfully) and bumps `use_count`.
- `POST /projects/{id}/memory/episodes` — `{kind:
  question|decision|operation, summary, detail?, outcome?,
  answered_by?: query_uid}`. `GET .../memory/episodes?kind=&limit=`.
- `POST /projects/{id}/memory/runs` — `{kind: rehearsal|operation,
  summary, plan_json?, about_episode?: episode_uid}`. New runs always
  start `planned`. `GET .../memory/runs?status=&limit=`,
  `GET .../memory/runs/{uid}`,
  `POST .../memory/runs/{uid}/status` — `{status}` moves a run through
  `planned → passed|failed` (rehearsal) or `planned → approved →
  executed` (governed operation).

Reads need a viewer grant, writes an editor grant (standard RBAC).
Agents use the same surface over MCP `record_memory` when write tools
are enabled (see `mcp.md`).

## Rehearse-then-act loop

1. Understand: record concepts from the approved ontology; attach
   proven queries per concept and verify them on the local store.
2. Rehearse: record a `rehearsal` run `ABOUT` the decision episode,
   simulate against Relate (or `POST .../shadow/runs` for dual-backend
   comparison), then mark the run `passed` or `failed`.
3. Operate: record an `operation` run, move it to `approved` only after
   a passing rehearsal, execute through the approval-gated path
   (migration flow for Aura writes), then mark it `executed` with the
   outcome on the episode.

Memory is advisory: it records what the agent learned and did, but every
remote write still passes through the product's own approval gates.

## Limits (stated, not silent)

- Listings cap at 100 rows (default 25); Cypher text caps at 20k chars.
- Memory is per-project and file-local: no cross-project sharing, no
  vector search over episodes (use retrieval over sources for that).
