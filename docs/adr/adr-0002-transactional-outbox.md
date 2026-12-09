# ADR-0002: Transactional outbox over in-process bus

Status: accepted. Date: 2026-12-09.

## Context

Draft v2 proposed a typed in-process broadcast bus as the cross-feature
channel (search indexer, thumbnailer, SSE, webhooks, plugins). The review
shows it loses events on crash (book committed, index not updated) and cannot
give at-least-once delivery without durability.

## Decision

- SQLite transactional outbox is the durable record: domain write + outbox row
  in one transaction; a dispatcher delivers to consumers and marks delivered.
- Consumers (FTS indexer, thumbnailer, SSE fan-out, webhooks) are idempotent;
  crash between commit and delivery means redelivery, never loss.
- The in-process bus survives only as fan-out AFTER outbox commit (e.g. waking
  the SSE gateway), never as the source of truth.
- No external broker (Redis etc.): single-process + SQLite is the target.

## Consequences

- Slightly more tables/code (outbox + dispatcher + consumer acks), but crash
  recovery becomes a normal path instead of a corruption mode.
- FTS gets triggers + outbox reconcile + `reindex`; relational tables stay truth.
- Same pattern later carries webhooks (HMAC-signed, retried via jobs).
