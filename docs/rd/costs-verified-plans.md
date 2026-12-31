# DeepSeek Cost Ledger — Verified Tool Plans (`rd/verified-tool-plans`)

**Soft track budget:** `$1.00` (share of `$3.00` total across four 1.0 R&D tracks)
**Model:** `opencode` / `venice/deepseek-v4-1-flash-1214` (variant `low`, agent `build`)
**Rate reference:**
- OpenCode local ledger (`opencode.db` `$.cost`) bills Venice standard `deepseek-v4-1-flash-1214` at `$0.15 / 1M input`, `$0.60 / 1M output+reasoning`, `$0.0075 / 1M cache read` (2x the Unrestricted tier rates `$0.075 / $0.30 / $0.00375`).
- Both OpenCode's reported cost (conservative upper bound used against the `$1.00` cap) and the Unrestricted-tier estimate are logged below.

| Timestamp (UTC) | Task / Run | OpenCode Session ID | Turns | Tool Calls | Input Tokens | Cache Read | Output | Reasoning | Reported Cost (USD) | Unrestricted Est. (USD) | Cumulative Reported (USD) | Notes |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| 2026-12-31 | Wave 1 · Block 1 Plain | `ses_d32890ab2ffe1nSqqiyltqd2cy` | 8 | 12 | 46,296 | 326,656 | 1,994 | 1,186 | $0.011302 | $0.005651 | $0.011302 | 8/8 accuracy; 28.66 s active |
| 2026-12-31 | Wave 1 · Block 1 Plan | `ses_d328902a1ffeGsxwzdtEGAHCLE` | 4 | 3 | 40,842 | 140,672 | 1,324 | 307 | $0.008160 | $0.004080 | $0.019462 | 8/8 accuracy; 13.87 s active; 1 verifier retry (`$toString`) |
| 2026-12-31 | Wave 1 · Block 7 Plain | `ses_d3288f994ffeEwpKCGvmoFuTdK` | 4 | 10 | 37,968 | 142,208 | 1,665 | 495 | $0.008058 | $0.004029 | $0.027520 | 8/8 accuracy; 22.49 s active |
| 2026-12-31 | Wave 1 · Block 7 Plan | `ses_d3288f141ffeH4GdPp4rUfqnlm` | 5 | 4 | 4,605 | 226,944 | 1,920 | 638 | $0.003928 | $0.001964 | $0.031448 | 8/8 accuracy; 35.95 s active; 2 retries (`p.h` vs `h`, `jsonl` `/`) |
| 2026-12-31 | Wave 2 · Block 2 Plain | `ses_d31b634d9ffezsBJB4mvgXZu8O` | 4 | 10 | 2,925 | 179,840 | 1,643 | 999 | $0.003373 | $0.001686 | $0.034821 | 8/8 accuracy; 11.41 s active |
| 2026-12-31 | Wave 2 · Block 2 Plan | `ses_d31b62d68ffewiUePfYdaVpwSE` | 2 | 1 | 39,404 | 51,712 | 689 | 2,043 | $0.007938 | $0.003969 | $0.042759 | 8/8 accuracy; 2.65 s active; 1-shot verified plan |
| 2026-12-31 | Wave 2 · Block 8 Plain | `ses_d31b625c4ffeLPzZYBkpBkGZn3` | 3 | 7 | 2,236 | 132,480 | 1,186 | 231 | $0.002179 | $0.001090 | $0.044938 | 7/8 accuracy (8.2 wrong order); 6.45 s active |
| 2026-12-31 | Wave 2 · Block 8 Plan | `ses_d31b61e16ffet3xc4E3yRHG5o0` | 2 | 1 | 38,774 | 51,200 | 743 | 731 | $0.007084 | $0.003542 | $0.052022 | 8/8 accuracy; 2.27 s active; 1-shot verified plan |

**Totals (8 sessions, 64 live question evaluations):**
- Input tokens: `213,050` · Cache read tokens: `1,251,712` · Output tokens: `11,164` · Reasoning tokens: `6,630`
- **Reported OpenCode spend:** **`$0.052022`** / `$1.00` track soft cap (**5.2%** used)
- **Unrestricted-tier estimate:** **`$0.026011`**
- No budget limit approached; no additional DeepSeek runs dispatched.
