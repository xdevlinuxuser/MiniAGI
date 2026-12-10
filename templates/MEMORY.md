# MEMORY

Long-term memory. This file is a human-readable rendering of `memory.jsonl`.

- Add entries with the `remember` tool, `miniagi memory add "..."`, or let
  MiniAGI write them automatically after sessions and dreams.
- Entries are tagged, timestamped, and scored by relevance when recalled.
- Memories have a layer: `episodic` (what happened), `semantic` (facts),
  `procedural` (how to do something), `reflective` (lessons), and `working`
  (short-lived context). Retrieval prefers the layer that fits the request.
- Near-duplicate memories are merged instead of duplicated; `miniagi dream`
  consolidates the store.
- Never store secret values here. Store where they live, not what they are.
