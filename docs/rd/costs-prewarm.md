# DeepSeek Cost Log — Speculative Pre-Warming Track

- **Branch:** `rd/speculative-prewarm`
- **Track soft budget:** <= $0.60 USD (share of $3.00 total across four 1.0 R&D tracks)
- **Model:** `opencode` / `venice/deepseek-v4-1-flash-1214` (only for cheap grunt work such as harnesses and fixtures)
- **Pricing reference:** Venice DeepSeek V4.1 Flash (~$0.27 / 1M input tokens, ~$1.10 / 1M output tokens; T3 `t3_thread_read` did not expose provider billing telemetry, so token counts below are conservative upper-bound estimates from transcript size).

| Date (UTC) | Task / Purpose | Thread / Task ID | Input Tokens | Output Tokens | Est. Cost (USD) | Cumulative (USD) | Notes |
| --- | --- | --- | ---: | ---: | ---: | ---: | --- |
| 2026-12-31 | Track initialized | — | 0 | 0 | $0.0000 | $0.0000 | Baseline |
| 2026-12-31 | Generate Phase 2 fixtures (`questions64.jsonl`, `catalog-tools.json`, `sessions.json`, `prewarm_stub.mjs`) | `rd-prewarm-deepseek-fixtures-1` (`a5cf0d0`) | ~45,000 (est.) | ~12,000 (est.) | ~$0.0254 (est.) | ~$0.0254 (est.) | Completed cleanly (`variant=low`, 83 activity items). Further OpenCode runs stopped because `opencode` emitted per-command bash approval prompts. |
