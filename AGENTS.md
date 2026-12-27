# project management

- `spec.md` contains the core program specification.
- `tasks/` is a lightweight task tracker, use `tasks/index.md` as the hub and create _new_ tasks as separate markdown files there. Keep task descriptions extremely concise; prefer having to rediscover things to dumping all the context.
- `decisions/` contains a decision log, each entry is `yyyy-mm-dd-$summary.md`. each shouldn't be more than two paragraph long, but prefer to be concise. Tag each with a line that says "Decision-maker: human | agent (unreviewed) | agent (reviewed)" (choose one).
- Keep stale knowledge out of the way of search:
  - When a task is done, move its file to `tasks/done/` and its index line to the end of `tasks/done/index.md`.
  - When a decision replaces an earlier one, move the old entry to `decisions/superseded/` and end it with "Superseded by `<new entry>`". If it only changes part of one, fix that part in place and point to the new entry.
  - Link a decision from the code it governs, in a module or item doc comment.
- always ask permission before editing `/README.md` or `/spec.md`.
- never ask to commit.
