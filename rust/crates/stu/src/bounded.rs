//! Internal building blocks only; the legacy reader does not use these limits.

use std::ops::Range;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BoundError {
    Malformed,
    Limit,
}

/// Cumulative work and allocation allowances, not a measure of live heap usage.
#[derive(Debug)]
pub(crate) struct Budget {
    memory: usize,
    elements: usize,
    operations: usize,
    depth: usize,
    max_depth: usize,
}

impl Budget {
    pub(crate) fn new(memory: usize, elements: usize, operations: usize, depth: usize) -> Self {
        Self {
            memory,
            elements,
            operations,
            depth: 0,
            max_depth: depth,
        }
    }

    /// Charges atomically; a rejected charge does not change any allowance.
    pub(crate) fn charge(
        &mut self,
        memory: usize,
        elements: usize,
        operations: usize,
    ) -> Result<(), BoundError> {
        let memory = self.memory.checked_sub(memory).ok_or(BoundError::Limit)?;
        let elements = self
            .elements
            .checked_sub(elements)
            .ok_or(BoundError::Limit)?;
        let operations = self
            .operations
            .checked_sub(operations)
            .ok_or(BoundError::Limit)?;
        self.memory = memory;
        self.elements = elements;
        self.operations = operations;
        Ok(())
    }

    /// Runs a nested operation and restores depth even if it returns an error.
    pub(crate) fn nested<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, BoundError>,
    ) -> Result<T, BoundError> {
        if self.depth >= self.max_depth {
            return Err(BoundError::Limit);
        }
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
    }
}

pub(crate) fn nonnegative(value: i64) -> Result<usize, BoundError> {
    usize::try_from(value).map_err(|_| BoundError::Malformed)
}

/// Validates a table or byte span against its containing buffer.
pub(crate) fn span(
    start: usize,
    count: usize,
    width: usize,
    buffer_len: usize,
) -> Result<Range<usize>, BoundError> {
    let len = count.checked_mul(width).ok_or(BoundError::Malformed)?;
    let end = start.checked_add(len).ok_or(BoundError::Malformed)?;
    if end > buffer_len {
        return Err(BoundError::Malformed);
    }
    Ok(start..end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_limits_and_one_over_are_atomic() {
        let mut budget = Budget::new(10, 3, 2, 1);
        assert_eq!(budget.charge(11, 0, 0), Err(BoundError::Limit));
        assert_eq!(budget.charge(0, 4, 0), Err(BoundError::Limit));
        assert_eq!(budget.charge(0, 0, 3), Err(BoundError::Limit));
        assert_eq!(budget.charge(10, 3, 2), Ok(()));
        assert_eq!(budget.charge(1, 0, 0), Err(BoundError::Limit));
        assert_eq!(budget.charge(0, 1, 0), Err(BoundError::Limit));
        assert_eq!(budget.charge(0, 0, 1), Err(BoundError::Limit));
        assert_eq!(budget.charge(0, 0, 0), Ok(()));
    }

    #[test]
    fn repeated_region_is_charged_each_time() {
        let mut budget = Budget::new(8, 2, 2, 0);
        let region = span(1, 4, 1, 5).expect("valid span");
        for _ in 0..2 {
            assert_eq!(budget.charge(region.len(), 1, 1), Ok(()));
        }
        assert_eq!(budget.charge(region.len(), 1, 1), Err(BoundError::Limit));
    }

    #[test]
    fn failed_charge_never_recovers_spent_budget() {
        let mut budget = Budget::new(3, 2, 1, 0);
        assert_eq!(budget.charge(2, 1, 1), Ok(()));
        assert_eq!(budget.charge(2, 0, 0), Err(BoundError::Limit));
        assert_eq!(budget.charge(1, 1, 0), Ok(()));
        assert_eq!(budget.charge(1, 0, 0), Err(BoundError::Limit));
    }

    #[test]
    fn depth_is_bounded_and_restored_on_error() {
        let mut budget = Budget::new(0, 0, 0, 2);
        assert_eq!(
            budget.nested(|b| b.nested(|b| b.nested(|_| Ok(())))),
            Err(BoundError::Limit)
        );
        assert_eq!(budget.nested(|b| b.nested(|_| Ok(()))), Ok(()));
        assert_eq!(
            budget.nested::<()>(|_| Err(BoundError::Malformed)),
            Err(BoundError::Malformed)
        );
        assert_eq!(budget.nested(|_| Ok(())), Ok(()));
        assert_eq!(
            Budget::new(0, 0, 0, 0).nested(|_| Ok(())),
            Err(BoundError::Limit)
        );
    }

    #[test]
    fn checked_conversions_and_spans() {
        assert_eq!(nonnegative(-1), Err(BoundError::Malformed));
        assert_eq!(nonnegative(0), Ok(0));
        assert_eq!(
            nonnegative(i64::MAX),
            usize::try_from(i64::MAX).map_err(|_| BoundError::Malformed)
        );
        assert_eq!(span(2, 2, 3, 8), Ok(2..8));
        assert_eq!(span(8, 0, 1, 8), Ok(8..8));
        assert_eq!(span(9, 0, 1, 8), Err(BoundError::Malformed));
        assert_eq!(span(2, 2, 3, 7), Err(BoundError::Malformed));
        assert_eq!(
            span(0, usize::MAX, 2, usize::MAX),
            Err(BoundError::Malformed)
        );
        assert_eq!(
            span(usize::MAX, 1, 1, usize::MAX),
            Err(BoundError::Malformed)
        );
    }
}
