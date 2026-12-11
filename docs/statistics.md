# Statistics

Rollups of recorded states for entities with a `state_class`. Code: `crates/alfred/src/core/statistics.rs`, storage `core/storage.rs`. HA equivalents: `statistics` / `statistics_short_term`.

## Tiers

| Tier | Table (redb) | Period | Kept | Used for |
|---|---|---|---|---|
| Long-term | `statistics` | 1 h | forever | day/week/month charts, energy, savings |
| Short-term | `statistics_short_term` | 5 min | `[recorder] short_term_keep_days` (default 10) | ≤ 48 h measurement charts, KPI cards (hour/day compare), `period=5minute` |

- History itself: `[recorder] keep_days` (default 10)
- Key `(entity_id, period start ms)` → JSON row; same row shape in both tiers

## Row math (both tiers, one `rollup()`)

- `measurement` → `mean` (time-weighted; value before the period carried in from its start), `min`, `max`, `last`
- `total` / `total_increasing` → `last`, `change` in the period, running `sum`; `total_increasing` drop = meter reset (new reading counted from 0)
- A reading exactly on the period start supersedes the one before (no phantom reset, no stale min/max)
- No numeric data: no row for measurements; meters with a previous row get `change: 0`

## Compiling

- Background task (`statistics::spawn`): every 5 min + 20 s → 5-minute rows; on each new hour first → hourly rows (`compile_pending`) + short-term purge
- Incremental: per entity from its last row; one history read per hour of periods (sliced in memory); in-memory cursor skips gaps without rows (unavailable sensors) instead of re-reading them each tick
- Catch-up after downtime / restart: missed periods compiled from history (bounded by short-term retention); first start backfills 72 h (like hourly)
- Short-term sums seeded from the hourly row before the first 5-minute period → `sum` matches hourly at hour ends
- Writes batched (≤ 2000 rows/commit, bulk durability: no per-tick fsync)
- Purge: hourly; seeks entity by entity (`retain_in`), no full scan. Storage bounded: ~288 rows/entity/day × retention

## Queries

- `GET /api/statistics?entity_id=a,b&start=ISO&end=ISO&period=5minute|hour|day|week|month` (default `hour`, 7 days) → `{ "<entity_id>": [ { "start", "mean","min","max","state" } | { "start","change","state","sum" } ] }`
- `5minute`: short-term rows + live tail (uncompiled periods ≤ 1 h back + current partial period); older than retention → no rows
- `hour|day|week|month`: hourly rows bucketed in the hub time zone + live partial hour
- `GET /api/statistics/meta` → `[{ entity_id, name, unit, state_class, device_class, has_mean, has_sum }]`
- AI / MCP tool `get_statistics` (`period`: `5minute|hour|day|week|month`, `days`)
- No websocket `recorder/statistics_during_period` (REST only)

## UI

- `StatisticsChart` (`chartGranularity`): `hour` period, range ≤ 48 h, measurement → fetches `5minute`; counters keep hourly bars
- KPI cards (`kpiGranularity`): hour/day compare → `5minute` (previous stretch cut to 5 min), week → `hour`, month → `day`
- Energy page: hourly (bars per hour; live partial hour already current)
