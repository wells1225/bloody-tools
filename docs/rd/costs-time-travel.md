# Cost Log: `rd/time-travel-calls`

- **Track:** Time-travel for tool calls (`rd/time-travel-calls`)
- **Soft Cap:** `$0.60` for this track (part of `$3.00` shared soft cap across all four Bloody Tools 1.0 R&D tracks for Venice DeepSeek `opencode` / `venice/deepseek-v4-1-flash-1214`).
- **Policy:** Log every Venice DeepSeek (`opencode/venice/deepseek-v4-1-flash-1214`) child run with reported tokens and estimated USD cost. Stop launching DeepSeek children if approaching `$0.60`.

| Date (UTC) | Task / Child | Provider / Model | Input Tokens | Output Tokens | Estimated Cost (USD) | Notes |
| --- | --- | --- | ---: | ---: | ---: | --- |
| 2026-12-31 | Entire track (Phases 1–3) | *(no Venice DeepSeek calls used)* | 0 | 0 | $0.0000 | Lead ran on Gemini Neon; design cross-check, Phase 2–3 implementation, and independent Phase 3 audit ran on Codex Astra (`codex/gpt-6.3-astra`). |

**Final Venice DeepSeek Total:** `$0.0000` / `$0.60` track soft cap.
