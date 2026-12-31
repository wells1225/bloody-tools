# Changelog

## 0.9.0

Record tool calls with `--record DIR` and set the storage limit with `--record-max-bytes N`. Recording is off by default.

`bloody-tools replay` can inspect history (`list`, `show`, `branches`, `diff`), restore files or try a new branch (`rewind`, `retry`, `checkout`), free space (`delete`, `gc`), and export an offline timeline (`ui`).

Replay checks capabilities at startup and never prompts for approval. It never sends external calls again.
