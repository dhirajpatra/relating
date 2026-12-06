# R1 — MCP Server

Relating exposes an MCP server (protocol `2024-11-05`) with 12 read-only
tools plus 2 approval-gated write tools. Every connection is bound to one
project; tools outside that scope are rejected.

## Transports

- **stdio** (local agents): `relating-mcp --stdio --project <PROJECT_ID>`
  (respects `RELATING_DATA_DIR` / `RELATING_DATABASE_URL`). Newline-delimited
  JSON-RPC on stdout; logs go to stderr. Add `--allow-writes` to register
  the write tools.
- **Streamable HTTP** (self-hosted): `POST /mcp` with a JSON-RPC body, served
  by `relating-server`. Requires `Authorization: Bearer <RELATING_MCP_TOKEN>`
  and an `x-relating-project: <UUID>` header. The transport stays disabled
  (403) until `RELATING_MCP_TOKEN` is set. `GET /mcp/health` is public and
  reports server/mode/tool count only. `RELATING_MCP_WRITES=1` registers the
  write tools.

## Tools

Read-only (always registered): `list_projects`, `get_project_summary`,
`get_graph_schema`, `search_sources`, `search_graph`, `read_cypher`
(engine-enforced read-only store open, default limit 100; optional
`connection_id` proxies the identical statement to Aura in the same result
shape — see `backend_flip.md`), `retrieve_context`, `explain_retrieval`,
`get_ingestion_status`, `get_evaluation_report`,
`analyze_aura_compatibility`, `preview_migration`.

Write tools (registered only when explicitly enabled; the server answers
them as unknown methods otherwise):

- `write_cypher` — `{query, params?, confirm}`. Runs a Cypher write
  against the LOCAL project store only; remote/Aura writes are not
  available over MCP. Requires `confirm: true` (the explicit approval).
- `record_memory` — `{collection, input}`. Records agent memory
  (`concept`, `query`, `episode`, `run` creates; `query_verify {uid}`
  and `run_status {uid, status}` updates) in the project's `memory.rl`
  store, never the domain graph. See `memory.md`.

Governance: registration keeps write tools out of `tools/list`, and a
call-time gate fails closed so a misbuilt registry still cannot write.
HTTP session callers need an effective editor grant for write-tool calls
(static tokens are global admins); viewers read but get 403 on writes.
Every write tool call is appended to the hash-chained audit log as
`mcp.write_cypher` / `mcp.record_memory` (actor `mcp-agent`).

Tool failures return MCP `isError` content, never stack traces or secrets.
Calls time out after 30s. `ingest_source`, `create_ontology_revision`, and
`execute_approved_migration` remain unimplemented; the server answers them
as unknown methods.

## Client setup

See the “Connect an agent” screen (project tab 7) for copyable Claude Code,
Codex, Cursor, and generic configurations. Integrations are documented as
configuration patterns; per-client behavior should be verified against the
client version in use.
