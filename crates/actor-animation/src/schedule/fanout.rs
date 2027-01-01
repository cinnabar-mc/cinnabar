use super::{MAX_HELPERS, RIGS_PER_HELPER};

/// Leave two current evaluations per participant so short combat runs can use spare workers.
pub(super) fn current_helpers(evaluating: usize, available: usize) -> usize {
    if evaluating < RIGS_PER_HELPER {
        return 0;
    }
    evaluating
        .div_ceil(2)
        .saturating_sub(1)
        .min(MAX_HELPERS)
        .min(available)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_combat_runs_share_current_work_within_the_pool() {
        assert_eq!(current_helpers(3, 8), 0);
        assert_eq!(current_helpers(4, 8), 1);
        assert_eq!(current_helpers(8, 8), 3);
        assert_eq!(current_helpers(12, 2), 2);
        assert_eq!(current_helpers(32, 32), MAX_HELPERS);
    }
}
