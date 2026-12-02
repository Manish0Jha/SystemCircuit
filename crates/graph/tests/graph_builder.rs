//! Unit, integration, and deterministic property tests for `systemcircuit-graph`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use systemcircuit_contracts::{
    canonical_json_bytes, sha256_hex, ClockQuality, CompletenessStatus, ConfidenceClass,
    ContractError, EdgeType, EvidenceClass, NodeStatus, SCHEMA_VERSION_V1,
};
use systemcircuit_graph::{
    build_graph, build_run_graphs, compute_exclusive_duration_ns, graph_engine_ready,
    merged_interval_union_ns, GraphPolicy, WARNING_CLOCK_SKEW_DETECTED, WARNING_CYCLE_DETECTED,
    WARNING_MISSING_PARENT_SPAN, WARNING_MULTIPLE_ROOTS, WARNING_SAMPLED_TRACE_BIAS,
    WARNING_UNKNOWN_TIME_GAP,
};
use systemcircuit_ingest::{
    normalize, NormalizedLink, NormalizedSpan, NormalizedTrace, WARNING_DUPLICATE_SPAN_ID,
};

/// Minimal deterministic xorshift64* PRNG for dependency-free property testing.
struct SeededRng(u64);

impl SeededRng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn gen_range(&mut self, upper_exclusive: u64) -> u64 {
        if upper_exclusive <= 1 {
            return 0;
        }
        self.next_u64() % upper_exclusive
    }

    fn shuffle<T>(&mut self, slice: &mut [T]) {
        if slice.len() <= 1 {
            return;
        }
        for i in (1..slice.len()).rev() {
            let j = usize::try_from(self.gen_range((i + 1) as u64)).expect("index fits usize");
            slice.swap(i, j);
        }
    }
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn make_span(
    trace_id: &str,
    span_id: &str,
    parent_span_id: Option<&str>,
    start_utc_ns: i64,
    end_utc_ns: i64,
) -> NormalizedSpan {
    let duration_ns = u64::try_from(end_utc_ns - start_utc_ns).expect("non-negative duration");
    NormalizedSpan {
        trace_id: trace_id.to_owned(),
        span_id: span_id.to_owned(),
        parent_span_id: parent_span_id.map(str::to_owned),
        name: format!("op.{span_id}"),
        canonical_operation_id: Some(format!("svc.{span_id}")),
        service: "order-service".to_owned(),
        kind: "internal".to_owned(),
        instrumentation_scope: Some("test-scope@1.0.0".to_owned()),
        start_utc_ns,
        end_utc_ns,
        duration_ns,
        host: Some("host-01".to_owned()),
        status: NodeStatus::Ok,
        attributes: BTreeMap::new(),
        links: Vec::new(),
        duplicate_count: 0,
    }
}

fn make_trace(trace_id: &str, spans: Vec<NormalizedSpan>) -> NormalizedTrace {
    NormalizedTrace {
        trace_id: trace_id.to_owned(),
        spans,
        warnings: Vec::new(),
        duplicate_span_ids: Vec::new(),
        dropped_attribute_count: 0,
    }
}

#[test]
fn engine_ready_smoke_check() {
    assert!(graph_engine_ready());
}

#[test]
fn end_to_end_ingest_to_graph_valid_order_trace() {
    let fixture_path = workspace_root()
        .join("fixtures")
        .join("synthetic")
        .join("otlp")
        .join("valid_order_trace.otlp.json");
    let raw = std::fs::read(&fixture_path).expect("read valid_order_trace.otlp.json");

    let run = normalize(&raw).expect("ingest valid_order_trace");
    assert_eq!(run.traces.len(), 1);

    let policy = GraphPolicy::from_run(&run);
    let graphs = build_run_graphs(&run, &policy).expect("build_run_graphs");
    assert_eq!(graphs.len(), 1);

    let result = &graphs[0];
    assert!(result.is_dag);
    assert!(result.is_complete());
    assert!(!result.has_warnings());
    assert_eq!(result.snapshot.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(result.snapshot.clock_quality, ClockQuality::MonotonicLocal);
    assert_eq!(result.snapshot.completeness, CompletenessStatus::Complete);
    assert_eq!(result.snapshot.nodes.len(), 3);
    assert!(result
        .snapshot
        .artifact_hashes
        .contains_key("normalized_trace_sha256"));

    // Root: 100ms, children [10ms, 80ms] and [10ms, 50ms] -> union 70ms -> exclusive 30ms.
    let root = result
        .snapshot
        .nodes
        .iter()
        .find(|n| n.id == "00f067aa0ba902b7")
        .expect("root node");
    assert_eq!(root.duration_ns, 100_000_000);
    assert_eq!(root.exclusive_duration_ns, Some(30_000_000));
    assert_eq!(root.provenance, EvidenceClass::Observed);

    // 2 ParentOf edges + 1 FollowsFrom link edge from 1111... -> 2222...
    assert_eq!(result.snapshot.edges.len(), 3);
    assert_eq!(
        result
            .snapshot
            .edges
            .iter()
            .filter(|e| e.edge_type == EdgeType::ParentOf && e.confidence == ConfidenceClass::Exact)
            .count(),
        2
    );
    assert!(result.snapshot.edges.iter().any(|e| {
        e.source == "1111111111111111"
            && e.target == "2222222222222222"
            && e.edge_type == EdgeType::FollowsFrom
            && e.confidence == ConfidenceClass::High
    }));
}

#[test]
fn end_to_end_ingest_to_graph_duplicate_spans_propagates_warning() {
    let fixture_path = workspace_root()
        .join("fixtures")
        .join("synthetic")
        .join("otlp")
        .join("duplicate_spans.otlp.json");
    let raw = std::fs::read(&fixture_path).expect("read duplicate_spans.otlp.json");

    let run = normalize(&raw).expect("ingest duplicate_spans");
    let policy = GraphPolicy::from_run(&run);
    let result = build_graph(&run.traces[0], &policy).expect("build_graph");

    assert!(result.is_dag);
    assert_eq!(result.snapshot.nodes.len(), 2);
    assert!(result.has_warning_code(WARNING_DUPLICATE_SPAN_ID));
    assert!(!result.has_warning_code(WARNING_UNKNOWN_TIME_GAP));

    let root = result
        .snapshot
        .nodes
        .iter()
        .find(|n| n.id == "0000000000000001")
        .expect("root");
    assert_eq!(root.duration_ns, 50_000_000);
    assert_eq!(root.exclusive_duration_ns, Some(30_000_000));
}

#[test]
fn exclusive_time_skips_detached_outliving_child() {
    // Parent 0–100ms; contained auth/db; audit 90–300ms outlives parent (#5).
    let parent = make_span("trace-detach", "root", None, 0, 100_000_000);
    let auth = make_span("trace-detach", "auth", Some("root"), 10_000_000, 30_000_000);
    let db = make_span("trace-detach", "db", Some("root"), 40_000_000, 70_000_000);
    let audit = make_span(
        "trace-detach",
        "audit",
        Some("root"),
        90_000_000,
        300_000_000,
    );
    let trace = make_trace("trace-detach", vec![parent, auth, db, audit]);
    let result = build_graph(&trace, &GraphPolicy::default()).expect("build_graph");
    assert!(result.has_warning_code(WARNING_CLOCK_SKEW_DETECTED));
    let root = result
        .snapshot
        .nodes
        .iter()
        .find(|n| n.id == "root")
        .expect("root");
    assert_eq!(root.exclusive_duration_ns, Some(50_000_000));
}

#[test]
fn exclusive_time_nested_overlapping_and_skewed_children() {
    // Nested + overlapping parallel children:
    // Parent [0, 100]: children [10, 40], [30, 60], [70, 90] -> union = [10,60] (50) + [70,90] (20) = 70 -> exclusive = 30.
    let ex = compute_exclusive_duration_ns(0, 100, 100, &[(10, 40), (30, 60), (70, 90)], 0)
        .expect("compute exclusive");
    assert_eq!(ex, 30);

    // Children that finish within the parent (or start early but still end inside) are clipped;
    // children that outlive the parent beyond tolerance are detached and not subtracted:
    // Parent [100, 200] (dur 100), children:
    // [-50, 120] -> ends inside -> clipped [100, 120] (20)
    // [180, 300] -> outlives parent -> skipped
    // [0, 50]    -> disjoint before parent -> empty
    // [250, 400] -> disjoint after parent -> empty
    // Union = 20 -> exclusive = 80, no underflow!
    let ex_skew = compute_exclusive_duration_ns(
        100,
        200,
        100,
        &[(-50, 120), (180, 300), (0, 50), (250, 400)],
        0,
    )
    .expect("compute skewed exclusive");
    assert_eq!(ex_skew, 80);

    // Child that completely encloses the parent outlives it -> detached, exclusive stays full.
    let ex_full =
        compute_exclusive_duration_ns(100, 200, 100, &[(0, 500)], 0).expect("detached enclose");
    assert_eq!(ex_full, 100);

    // Within tolerance, an outliving child is still treated as contained and subtracted.
    let ex_tolerant =
        compute_exclusive_duration_ns(100, 200, 100, &[(180, 200 + 500)], 500).expect("tolerant");
    assert_eq!(ex_tolerant, 80);
}

#[test]
fn detects_missing_parent_span() {
    let orphan = make_span("trace-1", "child-1", Some("missing-parent"), 1_000, 5_000);
    let trace = make_trace("trace-1", vec![orphan]);

    let result = build_graph(&trace, &GraphPolicy::default()).expect("build_graph");
    assert!(result.is_dag);
    assert_eq!(
        result.snapshot.completeness,
        CompletenessStatus::PartialMissingSpans
    );
    assert!(result.has_warning_code(WARNING_MISSING_PARENT_SPAN));
    assert_eq!(result.snapshot.edges.len(), 0);
}

#[test]
fn detects_multiple_roots() {
    let r1 = make_span("trace-2", "root-a", None, 0, 10_000);
    let r2 = make_span("trace-2", "root-b", None, 2_000, 12_000);
    let trace = make_trace("trace-2", vec![r1, r2]);

    let result = build_graph(&trace, &GraphPolicy::default()).expect("build_graph");
    assert!(result.is_dag);
    assert!(result.has_warning_code(WARNING_MULTIPLE_ROOTS));
    let warning = result
        .warnings()
        .iter()
        .find(|w| w.code == WARNING_MULTIPLE_ROOTS)
        .expect("multiple roots warning");
    assert_eq!(warning.node_ids, vec!["root-a", "root-b"]);
}

#[test]
fn detects_clock_skew_and_preserves_raw_timestamps() {
    let parent = make_span("trace-3", "parent", None, 10_000, 60_000);
    let mut child = make_span("trace-3", "child", Some("parent"), 5_000, 35_000);
    child.host = Some("host-02".to_owned());
    child.service = "pricing-service".to_owned();

    let trace = make_trace("trace-3", vec![parent, child]);

    let result = build_graph(&trace, &GraphPolicy::default()).expect("build_graph");
    assert!(result.is_dag);
    assert!(result.has_warning_code(WARNING_CLOCK_SKEW_DETECTED));
    assert_eq!(
        result.snapshot.clock_quality,
        ClockQuality::UnsynchronizedSkewSuspected
    );

    // Raw timestamps must be preserved without mutation.
    let child_node = result
        .snapshot
        .nodes
        .iter()
        .find(|n| n.id == "child")
        .expect("child node");
    assert_eq!(child_node.start_utc_ns, 5_000);
    assert_eq!(child_node.end_utc_ns, 35_000);

    // Parent exclusive time clips [5_000, 35_000] to [10_000, 35_000] = 25_000 -> 50_000 - 25_000 = 25_000.
    let parent_node = result
        .snapshot
        .nodes
        .iter()
        .find(|n| n.id == "parent")
        .expect("parent node");
    assert_eq!(parent_node.exclusive_duration_ns, Some(25_000));

    // When tolerance covers the 5_000ns skew, no clock-skew warning should fire.
    let tolerant_policy = GraphPolicy {
        clock_skew_tolerance_ns: 5_000,
        ..GraphPolicy::default()
    };
    let tolerant = build_graph(&trace, &tolerant_policy).expect("build_graph with tolerance");
    assert!(!tolerant.has_warning_code(WARNING_CLOCK_SKEW_DETECTED));
    assert_eq!(
        tolerant.snapshot.clock_quality,
        ClockQuality::SynchronizedUtc
    );
}

#[test]
fn detects_cycles_and_sets_is_dag_false() {
    let mut span_a = make_span("trace-cycle", "node-a", None, 0, 20_000);
    let mut span_b = make_span("trace-cycle", "node-b", None, 20_000, 45_000);

    span_a.links.push(NormalizedLink {
        trace_id: "trace-cycle".to_owned(),
        span_id: "node-b".to_owned(),
        attributes: BTreeMap::new(),
    });
    span_b.links.push(NormalizedLink {
        trace_id: "trace-cycle".to_owned(),
        span_id: "node-a".to_owned(),
        attributes: BTreeMap::new(),
    });

    let trace = make_trace("trace-cycle", vec![span_a, span_b]);
    let result = build_graph(&trace, &GraphPolicy::default()).expect("build_graph");

    assert!(!result.is_dag);
    assert!(result.has_warning_code(WARNING_CYCLE_DETECTED));
    let cycle_warning = result
        .warnings()
        .iter()
        .find(|w| w.code == WARNING_CYCLE_DETECTED)
        .expect("cycle warning");
    assert_eq!(cycle_warning.node_ids, vec!["node-a", "node-b"]);
}

#[test]
fn detects_sampled_trace_bias() {
    let root = make_span("trace-sampled", "root", None, 0, 20_000);
    let trace = make_trace("trace-sampled", vec![root]);

    let sampled_policy = GraphPolicy {
        sampling_policy: "parentbased_traceidratio_0.1".to_owned(),
        ..GraphPolicy::default()
    };
    let result = build_graph(&trace, &sampled_policy).expect("build_graph sampled");
    assert!(result.is_dag);
    assert_eq!(result.snapshot.completeness, CompletenessStatus::Sampled);
    assert!(result.has_warning_code(WARNING_SAMPLED_TRACE_BIAS));

    // Verify unsampled policies do not emit SAMPLED_TRACE_BIAS.
    for full_policy in ["always_on", "unsampled", "1.0"] {
        let policy = GraphPolicy {
            sampling_policy: full_policy.to_owned(),
            ..GraphPolicy::default()
        };
        let res = build_graph(&trace, &policy).expect("build_graph unsampled");
        assert_eq!(res.snapshot.completeness, CompletenessStatus::Complete);
        assert!(!res.has_warning_code(WARNING_SAMPLED_TRACE_BIAS));
    }
}

#[test]
fn detects_unknown_time_gap_without_false_positives() {
    // Two spans linked by follows_from with a 50ms uncovered gap between them.
    let first = make_span("trace-gap", "step-1", None, 0, 10_000_000);
    let mut second = make_span("trace-gap", "step-2", None, 60_000_000, 80_000_000);
    second.links.push(NormalizedLink {
        trace_id: "trace-gap".to_owned(),
        span_id: "step-1".to_owned(),
        attributes: BTreeMap::from([("systemcircuit.edge.kind".to_owned(), "awaits".to_owned())]),
    });

    let trace = make_trace("trace-gap", vec![first, second]);
    let result = build_graph(&trace, &GraphPolicy::default()).expect("build_graph gap");

    assert!(result.is_dag);
    assert!(result.has_warning_code(WARNING_UNKNOWN_TIME_GAP));
    assert_eq!(
        result.snapshot.completeness,
        CompletenessStatus::IncompleteUnknownGap
    );
    assert!(result.snapshot.edges.iter().any(|e| {
        e.source == "step-1" && e.target == "step-2" && e.edge_type == EdgeType::Awaits
    }));
}

#[test]
fn enforces_max_nodes_and_max_edges_limits() {
    let s1 = make_span("trace-lim", "s1", None, 0, 100);
    let s2 = make_span("trace-lim", "s2", Some("s1"), 10, 50);
    let s3 = make_span("trace-lim", "s3", Some("s1"), 50, 90);
    let trace = make_trace("trace-lim", vec![s1, s2, s3]);

    let node_limited = GraphPolicy {
        max_nodes: 2,
        ..GraphPolicy::default()
    };
    let err = build_graph(&trace, &node_limited).expect_err("must reject > max_nodes");
    assert!(matches!(err, ContractError::LimitExceeded(_)));

    let edge_limited = GraphPolicy {
        max_edges: 1,
        ..GraphPolicy::default()
    };
    let err = build_graph(&trace, &edge_limited).expect_err("must reject > max_edges");
    assert!(matches!(err, ContractError::LimitExceeded(_)));
}

fn generate_random_dag(rng: &mut SeededRng, trace_id: &str) -> (Vec<NormalizedSpan>, i64) {
    let node_count = usize::try_from(rng.gen_range(12) + 3).expect("fits usize");
    let base_start = 1_700_000_000_000_000_000_i64;
    let root_dur = i64::try_from(rng.gen_range(50_000_000) + 10_000_000).expect("fits i64");
    let root_end = base_start + root_dur;

    let mut spans: Vec<NormalizedSpan> = Vec::with_capacity(node_count);
    spans.push(make_span(trace_id, "span-00", None, base_start, root_end));

    for i in 1..node_count {
        let parent_idx = usize::try_from(rng.gen_range(i as u64)).expect("fits usize");
        let parent = &spans[parent_idx];
        let parent_span_dur = parent.end_utc_ns - parent.start_utc_ns;

        let (start, end) = if parent_span_dur <= 1 {
            (parent.start_utc_ns, parent.end_utc_ns)
        } else {
            let offset =
                i64::try_from(rng.gen_range(u64::try_from(parent_span_dur).expect("non-negative")))
                    .expect("fits i64");
            let remaining = parent_span_dur - offset;
            let len =
                i64::try_from(rng.gen_range(u64::try_from(remaining).expect("non-negative") + 1))
                    .expect("fits i64");
            (
                parent.start_utc_ns + offset,
                parent.start_utc_ns + offset + len,
            )
        };

        let mut span = make_span(
            trace_id,
            &format!("span-{i:02}"),
            Some(&parent.span_id.clone()),
            start,
            end,
        );

        // Optionally add a forward link from an earlier span (preserves acyclicity).
        if i >= 2 && rng.gen_range(3) == 0 {
            let target_earlier = usize::try_from(rng.gen_range(i as u64)).expect("fits usize");
            if target_earlier != parent_idx {
                span.links.push(NormalizedLink {
                    trace_id: trace_id.to_owned(),
                    span_id: spans[target_earlier].span_id.clone(),
                    attributes: BTreeMap::new(),
                });
            }
        }

        spans.push(span);
    }

    (spans, root_dur)
}

#[test]
fn property_input_order_invariance_no_double_counting_and_deterministic_export() {
    let policy = GraphPolicy::default();

    for seed in 1_u64..=64 {
        let mut rng = SeededRng::new(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let trace_id = format!("trace-prop-{seed:04}");
        let (spans, root_dur) = generate_random_dag(&mut rng, &trace_id);

        let ordered_trace = make_trace(&trace_id, spans.clone());
        let baseline = build_graph(&ordered_trace, &policy).expect("baseline build_graph");
        let baseline_bytes = canonical_json_bytes(&baseline.snapshot).expect("canonical json");
        let baseline_sha = sha256_hex(&baseline_bytes);

        // Property 3: Deterministic export on repeated calls.
        let repeat = build_graph(&ordered_trace, &policy).expect("repeat build_graph");
        let repeat_bytes = canonical_json_bytes(&repeat.snapshot).expect("repeat canonical json");
        assert_eq!(
            baseline_sha,
            sha256_hex(&repeat_bytes),
            "seed {seed}: repeated build_graph must produce identical SHA-256"
        );

        // Property 1: Input-order invariance across shuffled span permutations.
        let mut shuffled_spans = spans;
        rng.shuffle(&mut shuffled_spans);
        let shuffled_trace = make_trace(&trace_id, shuffled_spans);
        let shuffled = build_graph(&shuffled_trace, &policy).expect("shuffled build_graph");
        let shuffled_bytes =
            canonical_json_bytes(&shuffled.snapshot).expect("shuffled canonical json");
        assert_eq!(
            baseline_bytes, shuffled_bytes,
            "seed {seed}: shuffled input spans must produce byte-for-byte identical GraphSnapshot JSON"
        );

        // Property 2: No double counting on general parallel DAGs:
        // - For every node, exclusive_duration_ns <= duration_ns
        // - Along any root-to-leaf ancestor chain, sum(exclusive_duration_ns) <= root duration
        assert!(
            baseline.is_dag,
            "seed {seed}: generated DAG must be acyclic"
        );
        let node_by_id: BTreeMap<&str, &systemcircuit_contracts::GraphNode> = baseline
            .snapshot
            .nodes
            .iter()
            .map(|n| (n.id.as_str(), n))
            .collect();
        let parent_of: BTreeMap<&str, &str> = baseline
            .snapshot
            .edges
            .iter()
            .filter(|e| e.edge_type == EdgeType::ParentOf)
            .map(|e| (e.target.as_str(), e.source.as_str()))
            .collect();

        for node in &baseline.snapshot.nodes {
            let ex = node
                .exclusive_duration_ns
                .expect("exclusive_duration_ns must be populated");
            assert!(
                ex <= node.duration_ns,
                "seed {seed}: exclusive ({ex}) > duration ({}) on node {}",
                node.duration_ns,
                node.id
            );

            let mut chain_sum: u64 = ex;
            let mut cursor = node.id.as_str();
            while let Some(&pid) = parent_of.get(cursor) {
                let pnode = node_by_id[pid];
                chain_sum = chain_sum
                    .checked_add(pnode.exclusive_duration_ns.expect("parent exclusive"))
                    .expect("chain sum fits u64");
                cursor = pid;
            }
            let root_dur_u64 = u64::try_from(root_dur).expect("non-negative root_dur");
            assert!(
                chain_sum <= root_dur_u64,
                "seed {seed}: root-to-node exclusive chain sum ({chain_sum}) > root_dur ({root_dur_u64})"
            );
        }
    }
}

#[test]
fn property_non_overlapping_nested_trees_never_exceed_root_union() {
    let policy = GraphPolicy::default();

    for seed in 1_u64..=64 {
        let mut rng = SeededRng::new(seed.wrapping_mul(0xBF58_476D_1CE4_E5B9));
        let trace_id = format!("trace-seq-tree-{seed:04}");
        let base_start = 1_700_000_000_000_000_000_i64;
        let root_dur = i64::try_from(rng.gen_range(50_000_000) + 10_000_000).expect("fits i64");
        let root_end = base_start + root_dur;

        let mut spans: Vec<NormalizedSpan> = Vec::new();
        let mut next_id: usize = 0;

        let mut queue: Vec<(String, i64, i64, usize)> = Vec::new();
        spans.push(make_span(&trace_id, "seq-000", None, base_start, root_end));
        queue.push(("seq-000".to_owned(), base_start, root_end, 0));
        next_id += 1;

        while let Some((parent_id, p_start, p_end, depth)) = queue.pop() {
            if depth >= 3 || p_end - p_start < 1_000 || spans.len() >= 25 {
                continue;
            }
            let child_count = usize::try_from(rng.gen_range(3) + 1).expect("fits usize");
            let mut cursor = p_start;
            for _ in 0..child_count {
                let remaining = p_end - cursor;
                if remaining < 500 {
                    break;
                }
                let gap = i64::try_from(
                    rng.gen_range(u64::try_from(remaining / 4 + 1).expect("non-negative")),
                )
                .expect("fits i64");
                let c_start = cursor + gap;
                let avail = p_end - c_start;
                if avail <= 10 {
                    break;
                }
                let c_len = i64::try_from(
                    rng.gen_range(u64::try_from(avail / 2 + 1).expect("non-negative")) + 1,
                )
                .expect("fits i64")
                .min(avail);
                let c_end = c_start + c_len;
                let cid = format!("seq-{next_id:03}");
                next_id += 1;
                spans.push(make_span(&trace_id, &cid, Some(&parent_id), c_start, c_end));
                queue.push((cid, c_start, c_end, depth + 1));
                cursor = c_end;
            }
        }

        let trace = make_trace(&trace_id, spans);
        let result = build_graph(&trace, &policy).expect("build_graph sequential nested tree");
        assert!(result.is_dag);

        let total_exclusive: u64 = result
            .snapshot
            .nodes
            .iter()
            .map(|n| n.exclusive_duration_ns.expect("exclusive_duration_ns"))
            .sum();

        let mut root_intervals = vec![(base_start, root_end)];
        let root_union_ns = merged_interval_union_ns(&mut root_intervals).expect("root union");
        assert_eq!(
            total_exclusive, root_union_ns,
            "seed {seed}: non-overlapping nested tree sum(exclusive) must equal root union"
        );
    }
}

#[test]
fn property_extreme_nanosecond_timestamps_never_overflow() {
    let policy = GraphPolicy::default();

    // Near i64::MAX with both normal child and skewed child.
    let near_max_parent = make_span("trace-max", "p-max", None, i64::MAX - 1_000, i64::MAX);
    let near_max_child = make_span(
        "trace-max",
        "c-max",
        Some("p-max"),
        i64::MAX - 800,
        i64::MAX - 200,
    );
    let trace_max = make_trace("trace-max", vec![near_max_parent, near_max_child]);
    let res_max = build_graph(&trace_max, &policy).expect("near i64::MAX must not overflow");
    assert!(res_max.is_dag);
    let p_max = res_max
        .snapshot
        .nodes
        .iter()
        .find(|n| n.id == "p-max")
        .expect("p-max");
    assert_eq!(p_max.duration_ns, 1_000);
    assert_eq!(p_max.exclusive_duration_ns, Some(400));

    // Near i64::MIN with clock skew (child ends after parent).
    let near_min_parent = make_span("trace-min", "p-min", None, i64::MIN, i64::MIN + 1_000);
    let near_min_child = make_span(
        "trace-min",
        "c-min",
        Some("p-min"),
        i64::MIN + 500,
        i64::MIN + 1_500,
    );
    let trace_min = make_trace("trace-min", vec![near_min_parent, near_min_child]);
    let res_min = build_graph(&trace_min, &policy).expect("near i64::MIN must not overflow");
    assert!(res_min.is_dag);
    assert!(res_min.has_warning_code(WARNING_CLOCK_SKEW_DETECTED));
    let p_min = res_min
        .snapshot
        .nodes
        .iter()
        .find(|n| n.id == "p-min")
        .expect("p-min");
    // Child outlives parent: detached, so exclusive equals full parent duration.
    assert_eq!(p_min.exclusive_duration_ns, Some(1_000));

    // Crossing zero from negative to positive timestamps.
    let cross_parent = make_span("trace-zero", "p-zero", None, -500, 500);
    let cross_child = make_span("trace-zero", "c-zero", Some("p-zero"), -200, 300);
    let trace_zero = make_trace("trace-zero", vec![cross_parent, cross_child]);
    let res_zero = build_graph(&trace_zero, &policy).expect("zero-crossing must not overflow");
    assert!(res_zero.is_dag);
    let p_zero = res_zero
        .snapshot
        .nodes
        .iter()
        .find(|n| n.id == "p-zero")
        .expect("p-zero");
    assert_eq!(p_zero.duration_ns, 1_000);
    assert_eq!(p_zero.exclusive_duration_ns, Some(500));
}
