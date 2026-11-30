## What does this change?

<!-- What and why, in a few sentences. Link the issue it fixes, e.g. "Fixes #123". -->

## How was it tested?

<!-- Commands you ran and what you checked. Add or update tests for behavior changes. -->

## Checklist

- [ ] Every commit is signed off (`git commit -s`) under the [Developer Certificate of Origin](https://developercertificate.org/).
- [ ] `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` pass (Rust changes).
- [ ] Tests pass for the parts I touched, and new behavior has tests.
- [ ] No `unsafe` code, AI/LLM runtime dependencies, or non-permissive licenses added.
- [ ] Docs updated (`website/`, `docs/`, or SDK READMEs) if user-facing behavior changed.
- [ ] Contract or schema changes are reflected in `schemas/` and, if semantic, in `docs/adr/`.
