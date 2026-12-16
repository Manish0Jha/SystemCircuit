# ADR-0002: Execution Graph Semantics, Edge Taxonomy, and Critical-Path Model

- **Status**: Accepted (M0)
- **Date**: 2026-11-29
- **Owner**: Graph Engineer (B03)

## Context
Distributed traces (OpenTelemetry spans) represent hierarchical parent-child containment trees, not causal execution graphs. Treating span trees directly as critical-path DAGs produces systematic attribution errors:
1. Summing inclusive parent and child span durations double-counts nested time.
2. Parent-child containment does not establish happens-before ordering among concurrent siblings or async fire-and-forget tasks.
3. Span links do not imply blocking wait/join semantics unless explicitly recorded.
4. Service-level dependency graphs may legitimately contain cycles (e.g., mutual RPCs or retries across services), whereas critical-path longest-path dynamic programming requires an acyclic event/activity DAG for a selected request outcome.

## Decision
1. **Event/Activity DAG per Outcome**:
   - SystemCircuit models each trace snapshot (`GraphSnapshot`, schema `1.0.0`) as a directed graph of activity/span nodes (`GraphNode`) and typed, provenance-bearing edges (`GraphEdge`).
   - Critical-path computation operates on an outcome-scoped activity DAG, splitting spans at known dependency boundaries (e.g., setup, parallel branch dispatch, join/finalization) rather than summing nested inclusive span durations.
   - Exclusive time for a node is defined as `duration_ns` minus the length of the union of contained child intervals (clipped to `[start_utc_ns, end_utc_ns]`). Unobserved waiting intervals are represented explicitly or flagged as incomplete.
2. **Typed Edge Taxonomy (`EdgeType`)**:
   - `parent_of`: Hierarchical containment only; does **not** by itself create a blocking happens-before constraint.
   - `follows_from`: Explicit sequential happens-before dependency.
   - `awaits`: Explicit blocking wait/join edge where `target` cannot proceed until `source` completes. Join edges are included in critical-path DP only when wait semantics are known.
   - `message`: Asynchronous producer-to-consumer delivery edge.
   - `resource_dependency`: Contention or external resource dependency.
   - `inferred`: Heuristic edge; must carry explicit provenance (`HYPOTHESIS` or reduced confidence) and never be misrepresented as observed telemetry.
3. **Critical-Path Algorithm and Counterfactuals**:
   - Compute longest weighted path via topological dynamic programming in `O(V + E)` using checked integer nanosecond arithmetic (`i64`/`u64`).
   - Compute forward distances, backward distances, and per-node slack (`slack_ns = 0` on critical paths). Ties are represented or explicitly flagged.
   - Cycles in an outcome DAG are rejected with a typed validation error (`ContractError::Validation`); service-level topology views may be cyclic and do not invoke the DAG solver.
   - Fixed-DAG counterfactual simulations (`EvidenceClass::Simulated`) recompute longest path under duration overrides on the fixed DAG and explicitly annotate assumptions (unchanged dependencies, load, resource limits, and success behavior).
4. **Display-Only Pruning**:
   - Graph pruning collapses low-impact subgraphs into aggregate display nodes while retaining root/outcome, critical paths, mandatory evidence, and anomaly nodes. Pruning never alters computed critical-path or attribution totals.
5. **Epistemic Provenance (`EvidenceClass`)**:
   - Every node, comparison, simulation, and evidence record carries an explicit `EvidenceClass`: `OBSERVED`, `DERIVED`, `HYPOTHESIS`, `SIMULATED`, or `EXPERIMENTAL`. Observational correlation is never labeled causal.

## Consequences
- Eliminates double-counting of nested spans and false critical-path attribution on non-blocking async work.
- Deterministic, integer-only DAG computation guarantees reproducible critical-path and counterfactual oracle results across platforms.
- Requires explicit wait/join edge modeling (or conservative `incomplete_unknown_gap` reporting when join semantics are absent).

## Status update (2026-11-30)

The original decision stands: `parent_of` alone is not a happens-before edge, and explicit `follows_from`, `awaits`, and `resource_dependency` edges remain the recorded blocking dependencies. Two refinements change how the critical path treats plain parent/child traces and contradictory edges.

1. **Timestamp-derived dependencies.** The critical-path analysis (`crates/analysis/src/critical_path.rs`) now derives two kinds of blocking dependency from `parent_of` edges and span timestamps. They are not stored in the `GraphSnapshot`; they exist only inside the analysis.
   - *Containment completion*: a child that starts and ends inside its parent's interval must finish before the parent can finish (child -> parent). A child that outlives its parent is treated as detached (fire-and-forget) and gets no edge.
   - *Sibling sequencing*: under the same parent, a child that starts after a sibling ended is treated as waiting for it (sibling -> child), using the minimal edge set. Because the order is inferred from timing, the result carries the `INFERRED_SIBLING_ORDER` warning and confidence is capped at `high`.
   - Clock tolerance is 0 for `monotonic_local` clocks and 1 ms otherwise.
   - Consequence: a plain OpenTelemetry trace (parent/child only) gets a complete critical path, and the Consequences entry "Requires explicit wait/join edge modeling" no longer applies to waits that timing can show. For `fixtures/synthetic/otlp/plain_parent_child.otlp.json` (100 ms root; `db.query` 10-80 ms; `cache.get` 10-30 ms) the critical path is 100 ms: `db.query` (70 ms) plus the root's exclusive time (30 ms), with 50 ms of slack on `cache.get`. `fixtures/synthetic/nested.json` now yields 100 ms (previously 70 ms). Span links, optionally typed with `systemcircuit.edge.kind`, still add explicit edges and are still needed for waits that timing cannot show.
2. **Implicit outcome.** When a trace has a parent/child hierarchy with exactly one root and no outcome is requested, the analysis is scoped to that root, which is the request's latency. `PathResult.outcome_node_id` is set to the root, and work that outlives the root is excluded.
3. **Contradictory explicit edges.** An explicit blocking edge whose target starts before its source finishes (beyond the clock tolerance) is ignored and reported as `CAUSALITY_CONFLICT`; confidence is capped at `medium`. A critical path can no longer exceed the observed wall time through such an edge (`fixtures/synthetic/otlp/valid_order_trace.otlp.json`: previously 110 ms for a 100 ms request, now 100 ms). Declared cycles are still rejected with `cycle detected in execution graph`.
4. **Counterfactuals stay fixed-DAG.** `sc simulate` and `POST /v1/simulations` build every dependency, explicit and derived, from the observed trace and change only node durations, so an override never adds or removes a dependency.

## Status update (2026-12-02)

5. **Detached children and exclusive time.** Exclusive duration in `crates/graph` no longer subtracts a child that ends after its parent beyond the graph clock-skew tolerance. That matches containment completion (#3 / item 1 above): detached/fire-and-forget work gets no child→parent blocking edge, so its overlap with the parent must remain on the parent's exclusive weight. Otherwise the critical path shrinks below request wall time and the missing interval appears as `unexplained_gap_ns` (`fixtures/synthetic/otlp/detached_outliving_child.otlp.json`: 100 ms path, previously 90 ms). Children that finish within the parent (within tolerance) are still clipped and union-subtracted. Sum of *all* node exclusives can exceed the root wall time when background work outlives the request; the zero-double-counting invariant remains on the critical path (`sum of exclusive weights on the path == critical_path_duration_ns`).
