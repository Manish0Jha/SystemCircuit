//! Comprehensive M2 tests for critical path, slack, tie detection, outcome attribution,
//! degraded-trace lower bounds, cycle rejection, and real C#/Rust OTLP gold traces (Ticket B09).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use systemcircuit_analysis::{attribute_trace, critical_path, ALGORITHM_VERSION};
use systemcircuit_contracts::{
    ClockQuality, CompletenessStatus, ConfidenceClass, ContractError, EdgeType, EvidenceClass,
    GraphEdge, GraphNode, GraphSnapshot, NodeStatus, SCHEMA_VERSION_V1,
};
use systemcircuit_graph::{build_run_graphs, GraphPolicy};
use systemcircuit_ingest::normalize;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn load_synthetic_snapshot(name: &str) -> GraphSnapshot {
    let path = workspace_root()
        .join("fixtures")
        .join("synthetic")
        .join(name);
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed reading {}: {err}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|err| panic!("failed deserializing {name}: {err}"))
}

fn assert_attribution_invariants(snapshot: &GraphSnapshot, outcome_node_id: Option<&str>) {
    let path = critical_path(snapshot, outcome_node_id)
        .unwrap_or_else(|err| panic!("critical_path failed for {}: {err}", snapshot.trace_id));
    let report = attribute_trace(snapshot, &path)
        .unwrap_or_else(|err| panic!("attribute_trace failed for {}: {err}", snapshot.trace_id));

    assert_eq!(report.trace_id, snapshot.trace_id);
    assert_eq!(
        report.critical_path_duration_ns,
        path.critical_path_duration_ns
    );
    assert_eq!(report.evidence.evidence_class, EvidenceClass::Derived);
    assert_eq!(report.evidence.algorithm_version, ALGORITHM_VERSION);
    assert_eq!(report.evidence.source_hash.validate(), Ok(()));

    let sum_total_excl: u64 = report.operations.iter().map(|o| o.total_exclusive_ns).sum();
    let sum_cp_excl: u64 = report
        .operations
        .iter()
        .map(|o| o.critical_path_exclusive_ns)
        .sum();
    let sum_noncrit_excl: u64 = report
        .operations
        .iter()
        .map(|o| o.noncritical_exclusive_ns)
        .sum();
    let sum_nodes: usize = report.operations.iter().map(|o| o.node_count).sum();

    assert_eq!(sum_nodes, snapshot.nodes.len());
    assert_eq!(sum_total_excl, report.total_exclusive_ns);
    assert_eq!(
        sum_cp_excl + sum_noncrit_excl,
        sum_total_excl,
        "zero double counting invariant violated for trace {}",
        snapshot.trace_id
    );
    assert_eq!(
        sum_cp_excl, path.critical_path_duration_ns,
        "critical path exclusive attribution must match critical path duration for trace {}",
        snapshot.trace_id
    );

    for op in &report.operations {
        assert_eq!(
            op.critical_path_exclusive_ns + op.noncritical_exclusive_ns,
            op.total_exclusive_ns
        );
        assert!(
            op.critical_share_bps <= 10_000,
            "critical_share_bps {} exceeded 10_000 for op {}",
            op.critical_share_bps,
            op.operation_id
        );
    }
}

#[test]
fn worked_example_exact_critical_path_slack_and_evidence() {
    let snapshot = load_synthetic_snapshot("worked_example.json");
    let res = critical_path(&snapshot, None).expect("worked_example critical path");

    assert_eq!(res.critical_path_duration_ns, 100_000_000);
    assert_eq!(res.observed_wall_duration_ns, 100_000_000);
    assert_eq!(res.unexplained_gap_ns, 0);
    assert!(!res.is_lower_bound_only);
    assert!(!res.has_critical_path_ties);
    assert_eq!(
        res.critical_path_node_ids,
        vec![
            "root_setup".to_owned(),
            "branch_a".to_owned(),
            "root_join_final".to_owned()
        ]
    );

    assert_eq!(res.node_timings["root_setup"].slack_ns, 0);
    assert!(res.node_timings["root_setup"].is_critical);
    assert!(!res.node_timings["root_setup"].is_tie_critical);

    assert_eq!(res.node_timings["branch_a"].slack_ns, 0);
    assert!(res.node_timings["branch_a"].is_critical);

    assert_eq!(res.node_timings["branch_b"].slack_ns, 30_000_000);
    assert!(!res.node_timings["branch_b"].is_critical);

    assert_eq!(res.node_timings["root_join_final"].slack_ns, 0);
    assert!(res.node_timings["root_join_final"].is_critical);

    assert_eq!(res.evidence.evidence_class, EvidenceClass::Derived);
    assert_eq!(res.evidence.algorithm_version, ALGORITHM_VERSION);
    assert_eq!(res.evidence.confidence, ConfidenceClass::Exact);
    assert_eq!(res.evidence.source_hash.validate(), Ok(()));
    assert_eq!(res.evidence.coverage_bps, Some(10_000));

    // Attribution check: total exclusive = 10 + 70 + 40 + 20 = 140ms (100ms critical, 40ms noncritical).
    let attr = attribute_trace(&snapshot, &res).expect("worked_example attribution");
    assert_eq!(attr.total_exclusive_ns, 140_000_000);
    assert_eq!(attr.critical_path_duration_ns, 100_000_000);
    assert_attribution_invariants(&snapshot, None);

    // Determinism across reversed input order.
    let mut reversed = snapshot.clone();
    reversed.nodes.reverse();
    reversed.edges.reverse();
    let res_rev = critical_path(&reversed, None).expect("reversed worked_example");
    assert_eq!(
        res.critical_path_duration_ns,
        res_rev.critical_path_duration_ns
    );
    assert_eq!(res.critical_path_node_ids, res_rev.critical_path_node_ids);
    assert_eq!(res.node_timings, res_rev.node_timings);
}

#[test]
fn topology_fixtures_sequential_nested_fanout_async_retries() {
    // 1. Sequential: 15ms + 25ms + 10ms = 50ms, all critical, zero slack.
    let seq = load_synthetic_snapshot("sequential.json");
    let seq_res = critical_path(&seq, None).expect("sequential");
    assert_eq!(seq_res.critical_path_duration_ns, 50_000_000);
    assert!(!seq_res.is_lower_bound_only);
    assert!(!seq_res.has_critical_path_ties);
    for timing in seq_res.node_timings.values() {
        assert_eq!(timing.slack_ns, 0);
        assert!(timing.is_critical);
    }
    assert_attribution_invariants(&seq, None);

    // 2. Nested: a contained child must finish before its parent can finish, so the critical
    // path is child exclusive (70ms) + parent exclusive (30ms) = the parent's 100ms wall time.
    // Exclusive weights mean it is never 170ms (inclusive parent + inclusive child).
    let nested = load_synthetic_snapshot("nested.json");
    let nested_res = critical_path(&nested, None).expect("nested");
    assert_eq!(nested_res.critical_path_duration_ns, 100_000_000);
    assert_eq!(nested_res.observed_wall_duration_ns, 100_000_000);
    assert_eq!(nested_res.unexplained_gap_ns, 0);
    assert_eq!(
        nested_res.critical_path_node_ids,
        vec!["child_op".to_owned(), "parent_op".to_owned()]
    );
    assert_eq!(nested_res.outcome_node_id.as_deref(), Some("parent_op"));
    assert!(!nested_res.is_lower_bound_only);
    let nested_attr = attribute_trace(&nested, &nested_res).expect("nested attribution");
    assert_eq!(nested_attr.total_exclusive_ns, 100_000_000);
    assert_attribution_invariants(&nested, None);

    // 3. Fanout-join: dispatch (5ms) + worker_2 (55ms) + aggregate (10ms) = 70ms.
    let fanout = load_synthetic_snapshot("fanout_join.json");
    let fanout_res = critical_path(&fanout, None).expect("fanout_join");
    assert_eq!(fanout_res.critical_path_duration_ns, 70_000_000);
    assert_eq!(
        fanout_res.critical_path_node_ids,
        vec![
            "dispatch".to_owned(),
            "worker_2".to_owned(),
            "aggregate".to_owned()
        ]
    );
    assert_eq!(fanout_res.node_timings["worker_1"].slack_ns, 25_000_000);
    assert_eq!(fanout_res.node_timings["worker_3"].slack_ns, 35_000_000);
    assert!(!fanout_res.has_critical_path_ties);
    assert_attribution_invariants(&fanout, None);

    // 4. Async nonblocking: outcome `response_send` = 30ms + 10ms = 40ms; 80ms `audit_worker` excluded.
    let async_snap = load_synthetic_snapshot("async_nonblocking.json");
    let async_res =
        critical_path(&async_snap, Some("response_send")).expect("async outcome critical path");
    assert_eq!(async_res.critical_path_duration_ns, 40_000_000);
    assert_eq!(async_res.observed_wall_duration_ns, 40_000_000);
    assert_eq!(async_res.unexplained_gap_ns, 0);
    assert_eq!(
        async_res.critical_path_node_ids,
        vec!["request_handler".to_owned(), "response_send".to_owned()]
    );
    assert!(!async_res.node_timings.contains_key("audit_worker"));
    assert_attribution_invariants(&async_snap, Some("response_send"));

    // 5. Retries: attempt_1 (25ms) + backoff_wait (15ms) + attempt_2 (20ms) = 60ms.
    let retries = load_synthetic_snapshot("retries.json");
    let retries_res = critical_path(&retries, None).expect("retries");
    assert_eq!(retries_res.critical_path_duration_ns, 60_000_000);
    assert_eq!(
        retries_res.critical_path_node_ids,
        vec![
            "attempt_1".to_owned(),
            "backoff_wait".to_owned(),
            "attempt_2".to_owned()
        ]
    );
    assert_attribution_invariants(&retries, None);
}

#[test]
fn degraded_fixtures_flag_lower_bound_only_and_preserve_warnings() {
    let cases = [
        ("unknown_gap.json", "UNKNOWN_TIME_GAP"),
        ("clock_skew.json", "CLOCK_SKEW_DETECTED"),
        ("missing_parent.json", "MISSING_PARENT_SPAN"),
        ("sampled_trace.json", "SAMPLED_TRACE_BIAS"),
    ];

    for (fixture, expected_warning_code) in cases {
        let snapshot = load_synthetic_snapshot(fixture);
        let res = critical_path(&snapshot, None)
            .unwrap_or_else(|err| panic!("{fixture} critical_path failed: {err}"));

        assert!(
            res.is_lower_bound_only,
            "{fixture} MUST be marked is_lower_bound_only = true"
        );
        assert_eq!(res.evidence.confidence, ConfidenceClass::Low);
        assert!(
            res.warnings.iter().any(|w| w.code == expected_warning_code),
            "{fixture} must preserve warning {expected_warning_code}"
        );
        assert_attribution_invariants(&snapshot, None);
    }

    // Verify unknown_gap specifically reports an unexplained wall-clock gap.
    let gap = load_synthetic_snapshot("unknown_gap.json");
    let gap_res = critical_path(&gap, None).expect("unknown_gap");
    assert_eq!(gap_res.observed_wall_duration_ns, 80_000_000);
    assert!(gap_res.unexplained_gap_ns >= 50_000_000);
}

#[test]
fn cycle_fixture_is_rejected_with_validation_error() {
    let cycle = load_synthetic_snapshot("cycle_rejected.json");
    let err = critical_path(&cycle, None).expect_err("cyclic graph MUST be rejected");
    assert!(
        matches!(err, ContractError::Validation(ref msg) if msg == "cycle detected in execution graph"),
        "expected cycle validation error, got {err:?}"
    );
}

#[test]
fn tie_detection_flags_equal_length_parallel_branches_without_double_counting() {
    let mk_node = |id: &str, op: &str, start_ms: i64, dur_ms: u64| GraphNode {
        id: id.to_owned(),
        canonical_operation_id: Some(op.to_owned()),
        service: "order-api".to_owned(),
        kind: "internal".to_owned(),
        span_id: format!("span-{id}"),
        start_utc_ns: 1_700_000_000_000_000_000 + start_ms * 1_000_000,
        end_utc_ns: 1_700_000_000_000_000_000
            + (start_ms + i64::try_from(dur_ms).unwrap()) * 1_000_000,
        duration_ns: dur_ms * 1_000_000,
        exclusive_duration_ns: Some(dur_ms * 1_000_000),
        host: Some("bench-01".to_owned()),
        attributes: BTreeMap::new(),
        status: NodeStatus::Ok,
        provenance: EvidenceClass::Observed,
    };

    let mk_edge = |source: &str, target: &str, edge_type: EdgeType| GraphEdge {
        source: source.to_owned(),
        target: target.to_owned(),
        edge_type,
        evidence_ref: None,
        confidence: ConfidenceClass::Exact,
    };

    let snapshot = GraphSnapshot {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        run_id: "run-tie-test".to_owned(),
        trace_id: "00000000000000000000000000000099".to_owned(),
        source_revision: "test-rev".to_owned(),
        instrumentation_version: "test/1.0.0".to_owned(),
        workload_id: "workload-tie".to_owned(),
        clock_quality: ClockQuality::MonotonicLocal,
        completeness: CompletenessStatus::Complete,
        sampling_policy: "always_on".to_owned(),
        nodes: vec![
            mk_node("start", "order.start", 0, 10),
            mk_node("branch_a", "order.branch_a", 10, 50),
            mk_node("branch_b", "order.branch_b", 10, 50),
            mk_node("join", "order.join", 60, 15),
        ],
        edges: vec![
            mk_edge("start", "branch_a", EdgeType::FollowsFrom),
            mk_edge("start", "branch_b", EdgeType::FollowsFrom),
            mk_edge("branch_a", "join", EdgeType::Awaits),
            mk_edge("branch_b", "join", EdgeType::Awaits),
        ],
        warnings: vec![],
        artifact_hashes: BTreeMap::new(),
    };

    let res = critical_path(&snapshot, None).expect("tie critical path");
    assert_eq!(res.critical_path_duration_ns, 75_000_000);
    assert!(res.has_critical_path_ties);
    assert_eq!(
        res.critical_path_node_ids,
        vec!["start".to_owned(), "branch_a".to_owned(), "join".to_owned()]
    );

    for id in ["start", "branch_a", "branch_b", "join"] {
        assert_eq!(res.node_timings[id].slack_ns, 0);
        assert!(res.node_timings[id].is_critical);
        assert!(
            res.node_timings[id].is_tie_critical,
            "node {id} should be marked is_tie_critical"
        );
    }

    // Attribution must NOT double count the tied parallel branches:
    // total_exclusive = 10 + 50 + 50 + 15 = 125ms, critical = 75ms, noncritical = 50ms.
    let attr = attribute_trace(&snapshot, &res).expect("tie attribution");
    assert_eq!(attr.total_exclusive_ns, 125_000_000);
    assert_eq!(attr.critical_path_duration_ns, 75_000_000);
    assert_attribution_invariants(&snapshot, None);
}

#[test]
fn detached_outliving_child_keeps_parent_exclusive_on_critical_path() {
    // Regression for #5: audit starts inside root but ends after it (fire-and-forget).
    // Root exclusive must keep the 90–100 ms self-time; critical path = 100 ms, not 90 ms.
    let path = workspace_root()
        .join("fixtures")
        .join("synthetic")
        .join("otlp")
        .join("detached_outliving_child.otlp.json");
    let bytes = fs::read(&path).expect("read detached_outliving_child.otlp.json");
    let run = normalize(&bytes).expect("normalize detached_outliving_child");
    let policy = GraphPolicy::from_run(&run);
    let graphs = build_run_graphs(&run, &policy).expect("build graphs");
    assert_eq!(graphs.len(), 1);
    let snapshot = &graphs[0].snapshot;

    let root = snapshot
        .nodes
        .iter()
        .find(|n| n.id == "aaaaaaaaaaaaaaaa")
        .expect("root node");
    assert_eq!(root.duration_ns, 100_000_000);
    assert_eq!(
        root.exclusive_duration_ns,
        Some(50_000_000),
        "root exclusive = 100ms - auth(20) - db(30); audit overlap must not be subtracted"
    );
    assert!(
        snapshot
            .warnings
            .iter()
            .any(|w| w.code == "CLOCK_SKEW_DETECTED"),
        "outliving child still flags clock skew"
    );

    let path_res = critical_path(snapshot, None).expect("critical path");
    assert_eq!(path_res.critical_path_duration_ns, 100_000_000);
    assert_eq!(path_res.observed_wall_duration_ns, 100_000_000);
    assert_eq!(path_res.unexplained_gap_ns, 0);
    assert_eq!(
        path_res.outcome_node_id.as_deref(),
        Some("aaaaaaaaaaaaaaaa")
    );
    assert!(
        !path_res.node_timings.contains_key("dddddddddddddddd"),
        "detached audit must stay off the outcome-scoped path"
    );
    assert_attribution_invariants(snapshot, None);
}

#[test]
fn real_csharp_and_rust_gold_otlp_traces_satisfy_attribution_invariants() {
    let traces_dir = workspace_root()
        .join("fixtures")
        .join("migration")
        .join("traces");

    for filename in ["csharp-order-gold.otlp.json", "rust-order-gold.otlp.json"] {
        let path = traces_dir.join(filename);
        let bytes = fs::read(&path)
            .unwrap_or_else(|err| panic!("failed reading {}: {err}", path.display()));
        let run =
            normalize(&bytes).unwrap_or_else(|err| panic!("failed normalizing {filename}: {err}"));
        let policy = GraphPolicy::from_run(&run);
        let graphs = build_run_graphs(&run, &policy)
            .unwrap_or_else(|err| panic!("failed building graphs for {filename}: {err}"));

        assert!(
            !graphs.is_empty(),
            "{filename} must produce at least one GraphSnapshot"
        );
        for graph in &graphs {
            assert!(graph.is_dag, "{filename} trace graph must be acyclic");
            assert_attribution_invariants(&graph.snapshot, None);
        }
    }
}
