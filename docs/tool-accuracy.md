# Measure compact tool selection

Run the following from a source checkout with Python 3.11 or later and a local Bloody Tools build. The driver starts a compact stdio MCP server in a temporary directory containing only synthetic records. It does not use a model, start a connected backend, or modify a client configuration.

```sh
cargo build --release --locked -j 2 --bin bloody-tools
python3 scripts/measure_accuracy.py ./target/release/bloody-tools --check
python3 scripts/test_measure_accuracy.py ./target/release/bloody-tools
```

On Windows use the full path to the Python interpreter and `.\target\release\bloody-tools.exe`. The second Python command checks scoring with a legitimate alternative, a different file of the same size, a bad argument, a clipped result, a missing call and an unnecessary call.

## Read the result

The default `reference` run submits each complete question to `bloody_tools_help`, then exercises the expected read command independently. A correct reference call says the server can produce the evidence. Only a recorded choice measures what a client chose.

- `help_top1` and `help_top3` count file questions with the preferred name first or in the first three. `help_empty` counts self-contained questions where discovery returned no suggestions.
- `preferred` counts exact first-command names, including calls with bad arguments. `verified` requires the intended paths, a successful reply without omitted records or page clipping, and the expected data. The suffix and range cases also check file coverage. A different command can pass the same evidence check. A human might extract the answer from a broad read that fails this direct check.
- `abstained` counts null choices on the self-contained questions. `rejected` counts server errors. `help_bytes` and `reply_bytes` count UTF-8 bytes of the first text block in discovery and data replies respectively. They exclude the JSON-RPC envelope, prompts and model tokens.
- The matching-line count and boolean filter must also work on a second set of records. This catches coincidental counts and filters that select the right name for the wrong reason. Only the first run contributes to call and byte totals.
- `--check` exits unsuccessfully for a missed first suggestion, any suggestion for a self-contained question, a failed evidence check or an unnecessary call. The report identifies the affected IDs.

## Replay a client

Run `python3 scripts/measure_accuracy.py --questions` for the prompts without answers. Give each client the same compact command definitions, model settings and prompts. Record the first intended `bloody_tools_run` arguments per ID before executing any calls. Remove the host's workspace field. Supply a JSON object containing every ID exactly once, with a value of `null` for each decision to skip a tool. These are examples of individual entries.

```json
{
  "tail": {"tool":"read","args":{"path":"line.log","tail":2}},
  "arithmetic": null
}
```

Run `python3 scripts/measure_accuracy.py ./target/release/bloody-tools --choices choices.json` to replay a complete map. Use `--check` to enforce the same thresholds. Keep timeouts and missing traces separate from abstentions. Record follow-up calls and grade the client's final answers separately. This replay cannot observe tools the host omitted, native picker behavior, or recovery after the first call.
