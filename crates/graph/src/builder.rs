//! Deterministic temporal execution DAG builder from normalized OpenTelemetry traces.

use std::collections::{BTreeMap, BTreeSet};

use systemcircuit_contracts::{
    canonical_json_bytes, checked_duration_ns, sha256_hex, CompletenessStatus, ConfidenceClass,
    ContractError, EdgeType, EvidenceClass, GraphEdge, GraphNode, GraphSnapshot, GraphWarning,
    SCHEMA_VERSION_V1,
};
use systemcircuit_ingest::{NormalizedLink, NormalizedRun, NormalizedSpan, NormalizedTrace};

use crate::exclusive::compute_exclusive_duration_ns;
use crate::validate::{
    detect_clock_skew, detect_multiple_roots, detect_unknown_gaps, infer_clock_quality,
    is_sampled_policy, sort_warnings, validate_acyclic, WARNING_MISSING_PARENT_SPAN,
    WARNING_SAMPLED_TRACE_BIAS,
};

/// Default maximum allowed nodes per execution graph snapshot.
pub const DEFAULT_MAX_NODES: usize = 10_000;

/// Default maximum allowed edges per execution graph snapshot.
pub const DEFAULT_MAX_EDGES: usize = 50_000;

/// Default unexplained wall-clock gap threshold in nanoseconds (1 ms).
pub const DEFAULT_UNKNOWN_GAP_THRESHOLD_NS: u64 = 1_000_000;

/// Default clock-skew tolerance in nanoseconds (`0` flags any inversion).
pub const DEFAULT_CLOCK_SKEW_TOLERANCE_NS: u64 = 0;

/// Policy controlling limits, anomaly thresholds, and snapshot metadata during graph construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphPolicy {
    /// Maximum number of nodes permitted in a single [`GraphSnapshot`].
    pub max_nodes: usize,
    /// Maximum number of directed edges permitted in a single [`GraphSnapshot`].
    pub max_edges: usize,
    /// Threshold in nanoseconds above which an unexplained time gap emits `UNKNOWN_TIME_GAP`.
    pub unknown_gap_threshold_ns: u64,
    /// Allowed clock-skew tolerance in nanoseconds before emitting `CLOCK_SKEW_DETECTED`.
    pub clock_skew_tolerance_ns: u64,
    /// Run identifier attached to the constructed [`GraphSnapshot`].
    pub run_id: String,
    /// Source control revision attached to the constructed [`GraphSnapshot`].
    pub source_revision: String,
    /// Instrumentation or SDK version string attached to the constructed [`GraphSnapshot`].
    pub instrumentation_version: String,
    /// Workload identifier attached to the constructed [`GraphSnapshot`].
    pub workload_id: String,
    /// Sampling policy active during telemetry capture (e.g. `"always_on"`).
    pub sampling_policy: String,
}

impl Default for GraphPolicy {
    fn default() -> Self {
        Self {
            max_nodes: DEFAULT_MAX_NODES,
            max_edges: DEFAULT_MAX_EDGES,
            unknown_gap_threshold_ns: DEFAULT_UNKNOWN_GAP_THRESHOLD_NS,
            clock_skew_tolerance_ns: DEFAULT_CLOCK_SKEW_TOLERANCE_NS,
            run_id: "unknown-run".to_owned(),
            source_revision: "unknown".to_owned(),
            instrumentation_version: "unknown".to_owned(),
            workload_id: "unknown-workload".to_owned(),
            sampling_policy: "always_on".to_owned(),
        }
    }
}

impl GraphPolicy {
    /// Creates a [`GraphPolicy`] populated with run-level metadata from a [`NormalizedRun`].
    pub fn from_run(run: &NormalizedRun) -> Self {
        Self {
            run_id: run.run_id.clone(),
            source_revision: run.source_revision.clone(),
            workload_id: run.workload_id.clone(),
            ..Self::default()
        }
    }
}

/// Constructed execution graph snapshot paired with its acyclicity status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphWithWarnings {
    /// Versioned execution graph snapshot containing nodes, edges, warnings, and hashes.
    pub snapshot: GraphSnapshot,
    /// `true` if the constructed directed graph is acyclic and safe for DAG critical-path DP.
    pub is_dag: bool,
}

impl GraphWithWarnings {
    /// Returns `true` if the snapshot contains any warnings.
    pub fn has_warnings(&self) -> bool {
        !self.snapshot.warnings.is_empty()
    }

    /// Returns `true` if the snapshot contains at least one warning with the given `code`.
    pub fn has_warning_code(&self, code: &str) -> bool {
        self.snapshot.warnings.iter().any(|w| w.code == code)
    }

    /// Returns all warnings emitted on the snapshot.
    pub fn warnings(&self) -> &[GraphWarning] {
        &self.snapshot.warnings
    }

    /// Returns `true` if the snapshot completeness status is [`CompletenessStatus::Complete`].
    pub fn is_complete(&self) -> bool {
        self.snapshot.completeness == CompletenessStatus::Complete
    }
}

/// Builds a deterministic temporal execution graph snapshot from a [`NormalizedTrace`].
///
/// Enforces `max_nodes` and `max_edges` limits, validates checked non-negative durations, computes
/// exact clipped child interval union exclusive times, constructs typed provenance-bearing edges,
/// detects anomalies (missing parents, multiple roots, clock skew, unknown gaps, sampling bias,
/// and directed cycles), and sorts all outputs deterministically.
pub fn build_graph(
    trace: &NormalizedTrace,
    policy: &GraphPolicy,
) -> Result<GraphWithWarnings, ContractError> {
    if trace.spans.len() > policy.max_nodes {
        return Err(ContractError::LimitExceeded(format!(
            "trace '{}' span count ({}) exceeds max_nodes ({})",
            trace.trace_id,
            trace.spans.len(),
            policy.max_nodes
        )));
    }

    let (spans_by_id, sorted_spans) = index_and_sort_spans(trace)?;
    let children_by_parent = group_direct_children(&sorted_spans, &spans_by_id);
    let mut nodes = build_nodes(
        &sorted_spans,
        &children_by_parent,
        policy.clock_skew_tolerance_ns,
    )?;

    // Propagate ingestion warnings (e.g. DUPLICATE_SPAN_ID).
    let mut warnings: Vec<GraphWarning> = trace.warnings.clone();

    // Build typed edges and detect missing parents.
    let (mut edges, missing_parent_detected) =
        build_edges(&sorted_spans, &spans_by_id, policy.max_edges, &mut warnings)?;

    edges.sort_by(|a, b| {
        (&a.source, &a.target, a.edge_type, &a.evidence_ref).cmp(&(
            &b.source,
            &b.target,
            b.edge_type,
            &b.evidence_ref,
        ))
    });

    // Anomaly checks.
    let root_ids = detect_multiple_roots(&sorted_spans, &mut warnings);
    let clock_skew_detected =
        detect_clock_skew(&spans_by_id, policy.clock_skew_tolerance_ns, &mut warnings);
    let clock_quality = infer_clock_quality(&sorted_spans, clock_skew_detected);
    let unknown_gap_detected = detect_unknown_gaps(
        &nodes,
        &edges,
        &spans_by_id,
        &children_by_parent,
        policy.unknown_gap_threshold_ns,
        &mut warnings,
    );

    let sampled = is_sampled_policy(&policy.sampling_policy);
    if sampled {
        let affected_nodes = if root_ids.is_empty() {
            nodes.iter().map(|n| n.id.clone()).collect()
        } else {
            root_ids
        };
        warnings.push(GraphWarning {
            code: WARNING_SAMPLED_TRACE_BIAS.to_owned(),
            message: format!(
                "Trace captured under sampling policy '{}'; population estimates must disclose sampling bias.",
                policy.sampling_policy
            ),
            node_ids: affected_nodes,
        });
    }

    let completeness = resolve_completeness(missing_parent_detected, unknown_gap_detected, sampled);
    let is_dag = validate_acyclic(&nodes, &edges, &mut warnings);

    // Deterministic final sorting.
    nodes.sort_by(|a, b| (a.start_utc_ns, &a.id).cmp(&(b.start_utc_ns, &b.id)));
    sort_warnings(&mut warnings);

    // Deterministic canonical trace hash (invariant to input span/link/warning order).
    let canonical_trace_hash = compute_canonical_trace_hash(trace, &sorted_spans)?;
    let mut artifact_hashes = BTreeMap::new();
    artifact_hashes.insert("normalized_trace_sha256".to_owned(), canonical_trace_hash);

    let snapshot = GraphSnapshot {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        run_id: policy.run_id.clone(),
        trace_id: trace.trace_id.clone(),
        source_revision: policy.source_revision.clone(),
        instrumentation_version: policy.instrumentation_version.clone(),
        workload_id: policy.workload_id.clone(),
        clock_quality,
        completeness,
        sampling_policy: policy.sampling_policy.clone(),
        nodes,
        edges,
        warnings,
        artifact_hashes,
    };

    Ok(GraphWithWarnings { snapshot, is_dag })
}

/// Validates span durations, checks uniqueness of `span_id`, and returns deterministic indexes.
fn index_and_sort_spans(
    trace: &NormalizedTrace,
) -> Result<(BTreeMap<&str, &NormalizedSpan>, Vec<&NormalizedSpan>), ContractError> {
    let mut spans_by_id: BTreeMap<&str, &NormalizedSpan> = BTreeMap::new();
    let mut sorted_spans: Vec<&NormalizedSpan> = Vec::with_capacity(trace.spans.len());

    for span in &trace.spans {
        let computed_duration = checked_duration_ns(span.start_utc_ns, span.end_utc_ns)?;
        if span.duration_ns != computed_duration {
            return Err(ContractError::Validation(format!(
                "span '{}' duration_ns ({}) does not match end_utc_ns - start_utc_ns ({computed_duration})",
                span.span_id, span.duration_ns
            )));
        }
        if spans_by_id.insert(span.span_id.as_str(), span).is_some() {
            return Err(ContractError::Validation(format!(
                "duplicate span_id '{}' in NormalizedTrace '{}'; ingest deduplication required",
                span.span_id, trace.trace_id
            )));
        }
        sorted_spans.push(span);
    }

    sorted_spans.sort_by(|a, b| (a.start_utc_ns, &a.span_id).cmp(&(b.start_utc_ns, &b.span_id)));
    Ok((spans_by_id, sorted_spans))
}

/// Groups direct child spans by their existing `parent_span_id`.
fn group_direct_children<'a>(
    sorted_spans: &[&'a NormalizedSpan],
    spans_by_id: &BTreeMap<&'a str, &'a NormalizedSpan>,
) -> BTreeMap<&'a str, Vec<&'a NormalizedSpan>> {
    let mut children_by_parent: BTreeMap<&'a str, Vec<&'a NormalizedSpan>> = BTreeMap::new();
    for &span in sorted_spans {
        if let Some(parent_id) = span.parent_span_id.as_deref() {
            if spans_by_id.contains_key(parent_id) {
                children_by_parent.entry(parent_id).or_default().push(span);
            }
        }
    }
    children_by_parent
}

/// Maps normalized spans to [`GraphNode`] entries with exact clipped child interval union
/// `exclusive_duration_ns`. Children that outlive their parent beyond `outlive_tolerance_ns`
/// are treated as detached and are not subtracted from exclusive time.
fn build_nodes(
    sorted_spans: &[&NormalizedSpan],
    children_by_parent: &BTreeMap<&str, Vec<&NormalizedSpan>>,
    outlive_tolerance_ns: u64,
) -> Result<Vec<GraphNode>, ContractError> {
    let mut nodes: Vec<GraphNode> = Vec::with_capacity(sorted_spans.len());
    for &span in sorted_spans {
        let child_intervals: Vec<(i64, i64)> = children_by_parent
            .get(span.span_id.as_str())
            .map(|children| {
                children
                    .iter()
                    .map(|c| (c.start_utc_ns, c.end_utc_ns))
                    .collect()
            })
            .unwrap_or_default();

        let exclusive_duration_ns = compute_exclusive_duration_ns(
            span.start_utc_ns,
            span.end_utc_ns,
            span.duration_ns,
            &child_intervals,
            outlive_tolerance_ns,
        )?;

        nodes.push(GraphNode {
            id: span.span_id.clone(),
            canonical_operation_id: span.canonical_operation_id.clone(),
            service: span.service.clone(),
            kind: span.kind.clone(),
            span_id: span.span_id.clone(),
            start_utc_ns: span.start_utc_ns,
            end_utc_ns: span.end_utc_ns,
            duration_ns: span.duration_ns,
            exclusive_duration_ns: Some(exclusive_duration_ns),
            host: span.host.clone(),
            attributes: span.attributes.clone(),
            status: span.status,
            provenance: EvidenceClass::Observed,
        });
    }
    Ok(nodes)
}

/// Resolves snapshot [`CompletenessStatus`] by severity precedence.
fn resolve_completeness(
    missing_parent_detected: bool,
    unknown_gap_detected: bool,
    sampled: bool,
) -> CompletenessStatus {
    if missing_parent_detected {
        CompletenessStatus::PartialMissingSpans
    } else if unknown_gap_detected {
        CompletenessStatus::IncompleteUnknownGap
    } else if sampled {
        CompletenessStatus::Sampled
    } else {
        CompletenessStatus::Complete
    }
}

/// Builds execution graph snapshots for every trace in a [`NormalizedRun`].
pub fn build_run_graphs(
    run: &NormalizedRun,
    policy: &GraphPolicy,
) -> Result<Vec<GraphWithWarnings>, ContractError> {
    let mut results = Vec::with_capacity(run.traces.len());
    for trace in &run.traces {
        results.push(build_graph(trace, policy)?);
    }
    Ok(results)
}

/// Constructs typed `ParentOf` and link-derived edges while enforcing `max_edges`.
fn build_edges(
    sorted_spans: &[&NormalizedSpan],
    spans_by_id: &BTreeMap<&str, &NormalizedSpan>,
    max_edges: usize,
    warnings: &mut Vec<GraphWarning>,
) -> Result<(Vec<GraphEdge>, bool), ContractError> {
    let mut edges: Vec<GraphEdge> = Vec::new();
    let mut seen_edges: BTreeSet<(String, String, EdgeType)> = BTreeSet::new();
    let mut missing_parent_detected = false;

    for &span in sorted_spans {
        if let Some(parent_id) = span.parent_span_id.as_deref() {
            if spans_by_id.contains_key(parent_id) {
                push_edge_checked(
                    &mut edges,
                    &mut seen_edges,
                    max_edges,
                    GraphEdge {
                        source: parent_id.to_owned(),
                        target: span.span_id.clone(),
                        edge_type: EdgeType::ParentOf,
                        evidence_ref: Some(format!("otel:parent:{parent_id}")),
                        confidence: ConfidenceClass::Exact,
                    },
                )?;
            } else {
                missing_parent_detected = true;
                warnings.push(GraphWarning {
                    code: WARNING_MISSING_PARENT_SPAN.to_owned(),
                    message: format!(
                        "Span '{}' references missing parent span '{parent_id}'; graph is incomplete.",
                        span.span_id
                    ),
                    node_ids: vec![span.span_id.clone()],
                });
            }
        }

        // Process links in deterministic order regardless of caller's link ordering.
        let mut sorted_links: Vec<&NormalizedLink> = span.links.iter().collect();
        sorted_links.sort_by(|a, b| {
            (&a.trace_id, &a.span_id, &a.attributes).cmp(&(&b.trace_id, &b.span_id, &b.attributes))
        });

        for link in sorted_links {
            if !spans_by_id.contains_key(link.span_id.as_str()) {
                continue;
            }
            let edge_type = edge_type_from_link(link);
            push_edge_checked(
                &mut edges,
                &mut seen_edges,
                max_edges,
                GraphEdge {
                    source: link.span_id.clone(),
                    target: span.span_id.clone(),
                    edge_type,
                    evidence_ref: Some(format!("otel:link:{}:{}", link.trace_id, link.span_id)),
                    confidence: ConfidenceClass::High,
                },
            )?;
        }
    }

    Ok((edges, missing_parent_detected))
}

/// Inserts a deduplicated edge while enforcing `max_edges`.
fn push_edge_checked(
    edges: &mut Vec<GraphEdge>,
    seen: &mut BTreeSet<(String, String, EdgeType)>,
    max_edges: usize,
    edge: GraphEdge,
) -> Result<(), ContractError> {
    let key = (edge.source.clone(), edge.target.clone(), edge.edge_type);
    if !seen.insert(key) {
        return Ok(());
    }
    if edges.len() >= max_edges {
        return Err(ContractError::LimitExceeded(format!(
            "edge count exceeds max_edges ({max_edges})"
        )));
    }
    edges.push(edge);
    Ok(())
}

/// Maps a [`NormalizedLink`]'s optional `systemcircuit.edge.kind` attribute to an [`EdgeType`].
///
/// Defaults to [`EdgeType::FollowsFrom`] and never assumes blocking [`EdgeType::Awaits`] unless
/// explicitly specified.
fn edge_type_from_link(link: &NormalizedLink) -> EdgeType {
    match link
        .attributes
        .get("systemcircuit.edge.kind")
        .map(String::as_str)
    {
        Some("message") => EdgeType::Message,
        Some("awaits") => EdgeType::Awaits,
        Some("resource_dependency") => EdgeType::ResourceDependency,
        _ => EdgeType::FollowsFrom,
    }
}

/// Computes a deterministic SHA-256 hex digest over the canonicalized [`NormalizedTrace`],
/// independent of input span, link, or warning order.
fn compute_canonical_trace_hash(
    trace: &NormalizedTrace,
    sorted_spans: &[&NormalizedSpan],
) -> Result<String, ContractError> {
    let canonical_spans: Vec<NormalizedSpan> = sorted_spans
        .iter()
        .map(|span| {
            let mut cloned = (*span).clone();
            cloned.links.sort_by(|a, b| {
                (&a.trace_id, &a.span_id, &a.attributes).cmp(&(
                    &b.trace_id,
                    &b.span_id,
                    &b.attributes,
                ))
            });
            cloned
        })
        .collect();

    let mut canonical_warnings = trace.warnings.clone();
    sort_warnings(&mut canonical_warnings);

    let mut canonical_dup_ids = trace.duplicate_span_ids.clone();
    canonical_dup_ids.sort();

    let canonical_trace = NormalizedTrace {
        trace_id: trace.trace_id.clone(),
        spans: canonical_spans,
        warnings: canonical_warnings,
        duplicate_span_ids: canonical_dup_ids,
        dropped_attribute_count: trace.dropped_attribute_count,
    };

    let bytes = canonical_json_bytes(&canonical_trace)?;
    Ok(sha256_hex(&bytes))
}
