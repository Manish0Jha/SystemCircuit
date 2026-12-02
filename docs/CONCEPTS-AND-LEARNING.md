# SystemCircuit Concepts & Deep-Dive Learning Guide

This guide teaches the core performance engineering, graph theory, and statistical principles behind SystemCircuit. Every concept below is directly implemented in deterministic Rust (`#![forbid(unsafe_code)]`, zero AI/LLM dependencies).

---

## Lesson 1: Why Waterfalls & Summing Span p95s Mislead Engineers

Traditional APM tools show you a **nested span waterfall** and a table of **per-span p95 latencies**. Both views routinely send engineering teams down multi-week dead ends.

### Trap 1: Nested Inclusive Time Double-Counts Work
In an OpenTelemetry span tree, a parent span (`order.create`, `100 ms`) wraps its children (`order.inventory` `70 ms` and `order.payment` `40 ms`). If you sum inclusive span durations across a trace, you get `100 + 70 + 40 = 210 ms` for a `100 ms` request!

### Trap 2: Parallelism Hides Off-Critical-Path Work
In a waterfall, a `40 ms` red bar (`order.payment`) looks alarming. An engineer spends a sprint cutting it to `10 ms` — and end-to-end latency drops by **0 ms**, because `order.inventory` (`70 ms`) was running in parallel and blocking the join.

### Trap 3: Summing Span p95s Is Mathematically Invalid
Quantiles are **not linear**:

$$\text{p95}(X + Y) \neq \text{p95}(X) + \text{p95}(Y)$$

When two spans run in parallel, $\max(X, Y)$ behaves nothing like $\text{p95}(X) + \text{p95}(Y)$; even when sequential, tail spikes rarely coincide on the same request.

```mermaid
flowchart LR
    subgraph Misleading["Traditional Waterfall / Span Table"]
        W1["Parent: 100ms (inclusive)"]
        W2["Child A: 70ms (parallel)"]
        W3["Child B: 40ms (parallel)"]
        W4["Naive Sum = 210ms (Double-Counted!)"]
        W1 --> W4
        W2 --> W4
        W3 --> W4
    end

    subgraph Causal["SystemCircuit Causal Activity DAG"]
        C1["root_setup (10ms)"]
        C2["branch_a (70ms, slack 0ms)"]
        C3["branch_b (40ms, slack 30ms)"]
        C4["root_join_final (20ms)"]
        C1 -->|"follows_from"| C2
        C1 -->|"follows_from"| C3
        C2 -->|"awaits"| C4
        C3 -->|"awaits"| C4
    end
```

**Takeaway**: Never sum inclusive spans and never sum per-span p95s to predict end-to-end latency. Model the **outcome-scoped causal activity DAG** instead.

---

## Lesson 2: Temporal Activity DAGs & Clipped-Interval Exclusive Time

SystemCircuit converts OpenTelemetry parent-child trees into a **directed acyclic graph (DAG)** of activity nodes (`GraphSnapshot` v1) connected by **typed, provenance-bearing edges**:

| Edge Type | Blocking in Critical Path? | Meaning |
| :--- | :---: | :--- |
| `parent_of` | Via derived dependencies | Hierarchical containment; does **not** by itself prove blocking happens-before, but the analysis derives containment-completion and sibling-sequencing dependencies from it (see below) |
| `follows_from` | Yes | Explicit sequential happens-before dependency |
| `awaits` | Yes | Explicit blocking join/wait where `target` cannot start until `source` finishes |
| `message` | Context-dependent | Asynchronous producer-to-consumer delivery |
| `resource_dependency` | Context-dependent | Contention or external lock/pool dependency |
| `inferred` | Flagged `HYPOTHESIS` | Heuristic link; explicitly downgraded and never presented as observed fact |

### Dependencies derived from parent/child spans

Plain OpenTelemetry traces carry no explicit blocking edges, so the critical-path analysis derives two kinds of dependency from `parent_of` edges and timestamps (clock tolerance 0 for `monotonic_local`, 1 ms otherwise):

- **Containment completion**: a child that starts and ends inside its parent's interval must finish before the parent can finish (child → parent). A child that outlives its parent is detached (fire-and-forget) and gets no edge.
- **Sibling sequencing**: under the same parent, a child that starts after a sibling ended is treated as waiting for it (sibling → child), using the minimal edge set. Because this order is inferred from timing, the result carries `INFERRED_SIBLING_ORDER` and confidence is capped at `high`.

A plain parent/child trace therefore gets a complete critical path. For `fixtures/synthetic/otlp/plain_parent_child.otlp.json` (a 100 ms root with `db.query` at 10–80 ms and `cache.get` at 10–30 ms), the critical path is 100 ms: `db.query` (70 ms) plus the root's own exclusive time (30 ms); `cache.get` has 50 ms of slack. When a trace has exactly one root and no outcome is requested, the analysis is scoped to that root (`outcome_node_id` is the root), so work that outlives the request is excluded.

Span links, optionally typed with `systemcircuit.edge.kind`, still add explicit edges. An explicit blocking edge whose target starts before its source finishes (beyond the tolerance) contradicts its timestamps: it is ignored, reported as `CAUSALITY_CONFLICT`, and confidence is capped at `medium`. A critical path therefore never exceeds the observed wall time this way. Declared cycles are still rejected (`cycle detected in execution graph`).

### Clipped-Interval Exclusive Time (Zero Double-Counting)
For any node $u$ with interval $[s_u, e_u]$ and **contained** child spans $\{c_1, \dots, c_k\}$ (children that finish by $e_u$ within clock tolerance), SystemCircuit computes **exclusive duration** by clipping every such child interval to $[s_u, e_u]$, taking the **union** of those clipped intervals, and subtracting the union length from `duration_ns`:

$$\text{exclusive}(u) = (e_u - s_u) - \left|\bigcup_{i=1}^{k} \big([s_{c_i}, e_{c_i}] \cap [s_u, e_u]\big)\right|$$

A child that outlives $u$ beyond clock tolerance is treated as detached (fire-and-forget) and is **not** subtracted — the parent still owns that overlapping self-time on the critical path. All arithmetic uses checked integer nanoseconds (`i64`/`u64`) — zero floating-point drift.

### Worked 100 ms Example (`fixtures/synthetic/worked_example.json`)

```mermaid
flowchart LR
    S["root_setup<br/>order.setup<br/>10ms (t=0..10ms)"]
    A["branch_a<br/>order.inventory<br/>70ms (t=10..80ms)"]
    B["branch_b<br/>order.payment<br/>40ms (t=10..50ms)"]
    J["root_join_final<br/>order.finalize<br/>20ms (t=80..100ms)"]

    S -->|"follows_from"| A
    S -->|"follows_from"| B
    A -->|"awaits"| J
    B -->|"awaits"| J

    style S fill:#fee2e2,stroke:#dc2626,stroke-width:2px
    style A fill:#fee2e2,stroke:#dc2626,stroke-width:2px
    style J fill:#fee2e2,stroke:#dc2626,stroke-width:2px
    style B fill:#e0f2fe,stroke:#0284c7,stroke-width:1px
```

- **Total elapsed time**: `10 + max(70, 40) + 20 = 100 ms`.
- **Sum of exclusive times on the critical path**: `10 + 70 + 20 = 100 ms` (100% attributed, 0% double-counted).
- If a trace has missing parents, clock-skew inversions (`CLOCK_SKEW_DETECTED`), or unexplained wall-clock gaps (`UNKNOWN_TIME_GAP`), SystemCircuit emits explicit warnings instead of silently inventing causality.

---

## Lesson 3: Critical Path, Slack & Bottleneck Shifts

Using $O(V + E)$ topological dynamic programming, SystemCircuit computes for every node $v$:
- **Earliest Finish (`EF`)** on the forward pass
- **Latest Finish (`LF`)** on the backward pass
- **Slack**: $\text{slack}(v) = \text{LF}(v) - \text{EF}(v)$

Nodes with $\text{slack}(v) = 0$ lie on the **critical path**. Nodes with $\text{slack}(v) > 0$ can get slower by up to $\text{slack}(v)$ without affecting total latency — and speeding them up yields **0 ms** end-to-end gain.

### Visualizing Two Counterfactuals on the 100 ms DAG

```mermaid
flowchart TD
    Base["Baseline DAG: 100ms<br/>Critical Path: setup(10) -> branch_a(70) -> join(20)<br/>branch_b(40) has 30ms slack"]

    SimB["Scenario 1: Optimize branch_b (40ms -> 10ms)<br/>Total = 10 + max(70, 10) + 20 = 100ms<br/>Delta = 0ms | path_switched = false"]

    SimA["Scenario 2: Optimize branch_a (70ms -> 30ms)<br/>Total = 10 + max(30, 40) + 20 = 70ms<br/>Delta = -30ms | path_switched = true!<br/>New Critical Path: setup(10) -> branch_b(40) -> join(20)"]

    Base --> SimB
    Base --> SimA

    style SimB fill:#fef3c7,stroke:#d97706,stroke-width:2px
    style SimA fill:#dcfce7,stroke:#16a34a,stroke-width:2px
```

Notice the **ceiling effect** in Scenario 2: cutting `40 ms` off `branch_a` (`70 ms → 30 ms`) only saves `30 ms` end-to-end (`100 ms → 70 ms`) because `branch_b` (`40 ms`) immediately takes over as the new critical path (`path_switched: true`). `sc simulate` surfaces this exact bottleneck shift before you write a single line of optimization code.

---

## Lesson 4: Evidence Taxonomy (`OBSERVED` → `EXPERIMENTAL`)

A core principle of SystemCircuit is **epistemic honesty**: every artifact, node, diff, and recommendation carries an explicit `EvidenceClass` (`provenance`) that is never upgraded without proof.

```mermaid
flowchart LR
    OBS["OBSERVED<br/>Raw sanitized OTLP / vendor spans"]
    DER["DERIVED<br/>Deterministic DAG, critical path,<br/>slack, exclusive attribution"]
    HYP["HYPOTHESIS<br/>Inferred edges, observational<br/>correlations, unverified ideas"]
    SIM["SIMULATED<br/>Fixed-DAG counterfactual<br/>what-if prediction"]
    EXP["EXPERIMENTAL<br/>Parity-gated, randomized<br/>interleaved A/B proof"]

    OBS --> DER
    DER --> HYP
    DER --> SIM
    HYP --> EXP
    SIM --> EXP

    style OBS fill:#e0f2fe,stroke:#0284c7
    style DER fill:#e0e7ff,stroke:#4f46e5
    style HYP fill:#fef3c7,stroke:#d97706
    style SIM fill:#f3e8ff,stroke:#9333ea
    style EXP fill:#dcfce7,stroke:#16a34a,stroke-width:2px
```

### Why `SIMULATED` Is NOT Causal Proof
A fixed-DAG simulation (`sc simulate`) explicitly assumes:
1. Graph topology and retry behavior do not change.
2. Arrival rate, queueing, and downstream lock/CPU contention remain constant.
3. Behavioral outputs and error rates remain identical.

In real distributed systems, speeding up `branch_a` might shift pressure onto a shared database pool and slow down `branch_b`. Therefore, `SIMULATED` results are **prioritization tools** to choose which hypothesis to test next — never proof of production speedup. Only `EXPERIMENTAL` evidence earns a promotion recommendation.

---

## Lesson 5: Cross-Language Alignment & Outcome Stratification

When migrating a service (for example, C# ASP.NET Core → Rust Axum), internal class names, middleware layers, and span counts will differ. Comparing raw span trees fails immediately.

SystemCircuit solves this with **canonical business operation IDs** (`systemcircuit.operation.id`) and versioned `OperationMapping` files (`fixtures/migration/operation-mapping.v1.json`):

```mermaid
flowchart LR
    subgraph CSharp["Baseline: C# ASP.NET Core"]
        CS1["Order.Validate"]
        CS2["Payment.Authorize"]
        CS3["Legacy.AuditHook (unmatched)"]
    end

    subgraph Canon["Canonical Operation IDs"]
        OP1["order.validate (1:1)"]
        OP2["order.payment (1:N)"]
        OPU["Unmatched Baseline (preserved!)"]
    end

    subgraph Rust["Candidate: Rust Axum"]
        RS1["order.validate"]
        RS2A["payment.authorize"]
        RS2B["payment.limit_check"]
    end

    CS1 --> OP1 --> RS1
    CS2 --> OP2 --> RS2A
    OP2 --> RS2B
    CS3 --> OPU
```

### Key Safeguards
1. **1:1, 1:N, and N:1 Alignment**: Idiomatic Rust can decompose `Payment.Authorize` into `payment.authorize` + `payment.limit_check` under `order.payment` without distorting the diff.
2. **Unmatched Spans Are Never Dropped**: Any baseline or candidate span without a match is reported explicitly with coverage percentages.
3. **Outcome Stratification Prevents "Faster Failures"**: If a buggy Rust candidate returns HTTP `500` in `2 ms` instead of HTTP `200` in `45 ms`, naive p95 aggregation would celebrate a "95% speedup!" SystemCircuit stratifies matched successes separately from all outcomes and raises an explicit warning whenever the candidate error rate increases.

---

## Lesson 6: Parity-Gated Randomized Interleaved A/B Experiments

To upgrade a `SIMULATED` or `HYPOTHESIS` optimization into `EXPERIMENTAL` proof, `systemcircuit-experiments` enforces a strict **Stage A–E** closed loop with deny-by-default safety (`EnvironmentPolicy` allows only `local`, `ci`, `staging-isolated` by default):

```mermaid
sequenceDiagram
    participant Eng as Engineer / CI
    participant Policy as EnvironmentPolicy Gate
    participant Parity as Stage B: Behavioral Parity Gate
    participant Runner as Stage C: Interleaved A/B Runner
    participant Stats as Stage D: Bootstrap & Holdout Gate

    Eng->>Policy: Stage A: Submit ExperimentManifest (expiry, rollback, env)
    alt Production / Expired / Missing Rollback
        Policy-->>Eng: DENIED (nonzero exit)
    else Authorized
        Policy->>Parity: Run contract & response parity checks
        alt Any Behavioral / Status / Schema Diff
            Parity-->>Eng: RollbackParityFailed (aborts before benchmark)
        else 100% Parity Passed
            Parity->>Runner: Execute randomized interleaved repeats (min 5/arm: A,B,B,A...)
            Runner->>Stats: Independent run summaries (not correlated single requests)
            Stats-->>Eng: Stage E: Deterministic 2,000-resample Bootstrap CI + Holdout Verdict
        end
    end
```

### Why These 3 Statistical Rules Matter
1. **Randomized Interleaving (`A, B, B, A, ...`)**: Cancels out time-of-day drift, noisy neighbors, and CPU thermal throttling that corrupt sequential `all-A-then-all-B` benchmarks.
2. **Bootstrap CIs Over Independent Runs**: Resampling individual requests within a single burst violates independence and produces falsely narrow confidence intervals. SystemCircuit bootstraps (`2,000` deterministic resamples) across **independent runs** (`min_repeats = 5`).
3. **Honest Negative Decisions**: If the confidence interval crosses zero or fails the practical improvement threshold (or holdout validation), SystemCircuit records `RejectNoPracticalImprovement` instead of cherry-picking a lucky run.
