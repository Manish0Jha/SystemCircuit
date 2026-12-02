//! Exact clipped child interval union computation for node exclusive durations.
//!
//! For any parent span `[parent_start, parent_end]`, direct child intervals `[child_start, child_end]`
//! that finish within the parent (within clock tolerance) are clipped to `[parent_start, parent_end]`,
//! merged to eliminate overlap double-counting, and subtracted from `parent_duration_ns` using
//! checked integer nanosecond arithmetic.
//!
//! Children that end after the parent beyond `outlive_tolerance_ns` are treated as detached
//! (fire-and-forget) and are not subtracted, matching `derived_containment_edges` in the
//! critical-path analysis.

use systemcircuit_contracts::{checked_add_ns, checked_duration_ns, checked_sub_ns, ContractError};

/// Computes the exact exclusive duration in nanoseconds for a parent interval given its direct
/// children's `(start_utc_ns, end_utc_ns)` intervals.
///
/// Guarantees:
/// - Children that end after `parent_end + outlive_tolerance_ns` are skipped entirely (detached).
/// - Every remaining child interval is clipped to `[parent_start, parent_end]` before union merging.
/// - Overlapping parallel children are never double-counted.
/// - Children outside parent bounds (e.g., due to clock skew) never cause underflow or overflow.
/// - Returns `exclusive_duration_ns <= parent_duration_ns`.
pub fn compute_exclusive_duration_ns(
    parent_start: i64,
    parent_end: i64,
    parent_duration_ns: u64,
    child_intervals: &[(i64, i64)],
    outlive_tolerance_ns: u64,
) -> Result<u64, ContractError> {
    if child_intervals.is_empty() || parent_duration_ns == 0 {
        return Ok(parent_duration_ns);
    }

    let tolerance = i128::from(outlive_tolerance_ns);
    let parent_end_i = i128::from(parent_end);

    let mut clipped: Vec<(i64, i64)> = Vec::with_capacity(child_intervals.len());
    for &(child_start, child_end) in child_intervals {
        // Detached / fire-and-forget: a child that outlives its parent beyond clock tolerance is
        // not contained work. Subtracting its overlap would shrink exclusive time that still
        // blocks parent completion, and the child gets no containment edge on the critical path.
        if i128::from(child_end) > parent_end_i + tolerance {
            continue;
        }
        let start = child_start.max(parent_start);
        let end = child_end.min(parent_end);
        if start < end {
            clipped.push((start, end));
        }
    }

    let union_ns = merged_interval_union_ns(&mut clipped)?;
    checked_sub_ns(parent_duration_ns, union_ns)
}

/// Computes the total length in nanoseconds of the union of closed-open intervals `[start, end)`.
///
/// Assumes each interval has `start <= end` and does not overflow `i64` subtraction.
pub fn merged_interval_union_ns(intervals: &mut [(i64, i64)]) -> Result<u64, ContractError> {
    if intervals.is_empty() {
        return Ok(0);
    }

    intervals.sort_unstable();

    let mut union_ns: u64 = 0;
    let mut cur_start = intervals[0].0;
    let mut cur_end = intervals[0].1;

    for &(start, end) in &intervals[1..] {
        if start <= cur_end {
            if end > cur_end {
                cur_end = end;
            }
        } else {
            let segment_ns = checked_duration_ns(cur_start, cur_end)?;
            union_ns = checked_add_ns(union_ns, segment_ns)?;
            cur_start = start;
            cur_end = end;
        }
    }

    let final_segment_ns = checked_duration_ns(cur_start, cur_end)?;
    checked_add_ns(union_ns, final_segment_ns)
}
