//! Internal building blocks only; the legacy reader does not use these limits.

use std::mem::size_of;
use std::ops::Range;

use crate::Value;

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

// Keep recursive accounting bounded even if a caller supplies an enormous depth.
const VALUE_MAX_DEPTH: usize = 128;

fn charge_buffer<T>(count: usize, budget: &mut Budget) -> Result<(), BoundError> {
    let bytes = count.checked_mul(size_of::<T>()).ok_or(BoundError::Limit)?;
    if bytes > isize::MAX as usize {
        return Err(BoundError::Limit);
    }
    // Bytes account for copying work as well as allocation; elements account
    // for traversing the container, including zero-sized element types.
    budget.charge(bytes, count, bytes.max(count))
}

/// Charge a clone of an already decoded value before allocating or cloning it.
///
/// Container allocations are charged by their logical length, not capacity;
/// allocator metadata and rounding are outside this cumulative payload budget.
/// Instance indices are copied as scalars and are not followed. This does not
/// validate wire data or make the legacy reader bounded.
pub(crate) fn charge_value(value: &Value, budget: &mut Budget) -> Result<(), BoundError> {
    fn visit(value: &Value, budget: &mut Budget, depth: usize) -> Result<(), BoundError> {
        if depth >= VALUE_MAX_DEPTH {
            return Err(BoundError::Limit);
        }
        budget.nested(|budget| {
            budget.charge(0, 1, 1)?;
            match value {
                Value::Null
                | Value::Int(_)
                | Value::UInt(_)
                | Value::Float(_)
                | Value::Guid(_)
                | Value::Instance(_) => Ok(()),
                Value::String(value) => charge_buffer::<u8>(value.len(), budget),
                Value::Floats(value) => charge_buffer::<f32>(value.len(), budget),
                Value::Bytes(value) => charge_buffer::<u8>(value.len(), budget),
                Value::Map(value) => charge_buffer::<(u64, Option<usize>)>(value.len(), budget),
                Value::Array(values) => {
                    charge_buffer::<Value>(values.len(), budget)?;
                    for value in values {
                        visit(value, budget, depth + 1)?;
                    }
                    Ok(())
                }
                Value::Object(object) => {
                    if object.stored > object.fields.len() {
                        return Err(BoundError::Malformed);
                    }
                    charge_buffer::<(u32, Value)>(object.fields.len(), budget)?;
                    for (_, value) in &object.fields {
                        visit(value, budget, depth + 1)?;
                    }
                    Ok(())
                }
            }
        })
    }
    visit(value, budget, 0)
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

/// A cursor confined to its own slice, independent of the original buffer.
/// Successful reads and subspan creation each consume one operation; bytes are
/// borrowed, so they do not consume allocation allowance.
#[derive(Debug)]
pub(crate) struct Cursor<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    pub(crate) fn read(&mut self, len: usize, budget: &mut Budget) -> Result<&'a [u8], BoundError> {
        let range = span(self.position, len, 1, self.bytes.len())?;
        let bytes = self.bytes.get(range.clone()).ok_or(BoundError::Malformed)?;
        budget.charge(0, 0, 1)?;
        self.position = range.end;
        Ok(bytes)
    }

    /// The parent advances only when the nested operation succeeds. Work
    /// already performed inside a failing operation remains charged.
    pub(crate) fn subspan<T>(
        &mut self,
        len: usize,
        budget: &mut Budget,
        f: impl FnOnce(&mut Cursor<'a>, &mut Budget) -> Result<T, BoundError>,
    ) -> Result<T, BoundError> {
        let range = span(self.position, len, 1, self.bytes.len())?;
        let bytes = self.bytes.get(range.clone()).ok_or(BoundError::Malformed)?;
        let result = budget.nested(|budget| {
            budget.charge(0, 0, 1)?;
            f(&mut Cursor::new(bytes), budget)
        })?;
        self.position = range.end;
        Ok(result)
    }
}

/// Validated V2 table and buffer ranges, not a decoded or fully validated asset.
///
/// This stage checks table structure and sequential instance extents only. It
/// does not inspect instance field values, dynamic references, defaults, or
/// recursive objects, and must not be used as a security precheck for `read`.
/// Ranges may overlap; each traversal, including a repeated nested bag, is
/// charged separately. No heap allocation or cloning occurs here.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct V2Tables<'a> {
    bytes: &'a [u8],
    instances: Range<usize>,
    inline_types: Range<usize>,
    field_bags: Range<usize>,
    dynamic: Range<usize>,
    data: Range<usize>,
}

fn word(bytes: &[u8], at: usize) -> Result<i32, BoundError> {
    let range = span(at, 1, 4, bytes.len())?;
    let raw: [u8; 4] = bytes
        .get(range)
        .ok_or(BoundError::Malformed)?
        .try_into()
        .map_err(|_| BoundError::Malformed)?;
    Ok(i32::from_le_bytes(raw))
}

fn table(bytes: &[u8], at: usize, width: usize) -> Result<(Range<usize>, usize), BoundError> {
    let count = nonnegative(i64::from(word(bytes, at)?))?;
    let offset_at = at.checked_add(4).ok_or(BoundError::Malformed)?;
    let offset = nonnegative(i64::from(word(bytes, offset_at)?))?;
    Ok((span(offset, count, width, bytes.len())?, count))
}

pub(crate) fn parse_v2<'a>(
    bytes: &'a [u8],
    budget: &mut Budget,
) -> Result<V2Tables<'a>, BoundError> {
    // Charge fixed header work even for rejected inputs and on every reuse.
    budget.charge(0, 0, 1)?;
    if bytes.get(..4) == Some(b"DUTS") || bytes.get(..4) == Some(b"STUD") {
        return Err(BoundError::Malformed);
    }
    span(0, 1, 36, bytes.len())?;
    let (instances, instance_count) = table(bytes, 0, 16)?;
    let (inline_types, inline_count) = table(bytes, 8, 8)?;
    let (field_bags, bag_count) = table(bytes, 16, 8)?;
    let dynamic_size = nonnegative(i64::from(word(bytes, 24)?))?;
    let dynamic_offset = word(bytes, 28)?;
    let data_offset = nonnegative(i64::from(word(bytes, 32)?))?;
    let dynamic = if dynamic_size == 0 {
        0..0
    } else {
        span(
            nonnegative(i64::from(dynamic_offset))?,
            dynamic_size,
            1,
            bytes.len(),
        )?
    };
    let data = span(
        data_offset,
        bytes
            .len()
            .checked_sub(data_offset)
            .ok_or(BoundError::Malformed)?,
        1,
        bytes.len(),
    )?;

    // Inline records are opaque here, but reserve their per-entry work before
    // any future traversal can be added to this stage.
    budget.charge(0, inline_count, inline_count)?;
    budget.charge(0, instance_count, instance_count)?;
    let mut data_position = data.start;
    for entry in instances.clone().step_by(16) {
        let size_at = entry.checked_add(12).ok_or(BoundError::Malformed)?;
        let size = nonnegative(i64::from(word(bytes, size_at)?))?;
        data_position = span(data_position, size, 1, data.end)?.end;
    }
    budget.charge(0, bag_count, bag_count)?;
    for entry in field_bags.clone().step_by(8) {
        let (_, count) = table(bytes, entry, 8)?;
        budget.charge(0, count, count)?;
    }
    Ok(V2Tables {
        bytes,
        instances,
        inline_types,
        field_bags,
        dynamic,
        data,
    })
}

impl<'a> V2Tables<'a> {
    /// Visits stored field spans for one known instance. The caller decides
    /// which hashes it knows and applies defaults only after this succeeds.
    /// This does not validate field contents or dynamic references.
    pub(crate) fn visit_instance(
        &self,
        index: usize,
        budget: &mut Budget,
        mut visit: impl FnMut(u32, &mut Cursor<'a>, &mut Budget) -> Result<(), BoundError>,
    ) -> Result<u32, BoundError> {
        let count = self.instances.len() / 16;
        if index >= count {
            return Err(BoundError::Malformed);
        }
        let mut data_start = self.data.start;
        for entry in self.instances.clone().step_by(16).take(index) {
            budget.charge(0, 1, 1)?;
            let size = nonnegative(i64::from(word(self.bytes, entry + 12)?))?;
            data_start = span(data_start, size, 1, self.data.end)?.end;
        }
        budget.charge(0, 1, 1)?;
        let entry = self
            .instances
            .start
            .checked_add(index.checked_mul(16).ok_or(BoundError::Malformed)?)
            .ok_or(BoundError::Malformed)?;
        let class = word(self.bytes, entry)? as u32;
        let size = nonnegative(i64::from(word(self.bytes, entry + 12)?))?;
        let instance = self
            .bytes
            .get(span(data_start, size, 1, self.data.end)?)
            .ok_or(BoundError::Malformed)?;
        let mut cursor = Cursor::new(instance);
        let bag = i32::from_le_bytes(
            cursor
                .read(4, budget)?
                .try_into()
                .map_err(|_| BoundError::Malformed)?,
        );
        if bag == -1 {
            return Ok(class);
        }
        let bag = nonnegative(i64::from(bag))?;
        let bag_offset = bag
            .checked_mul(8)
            .and_then(|offset| self.field_bags.start.checked_add(offset))
            .ok_or(BoundError::Malformed)?;
        span(bag_offset, 1, 8, self.field_bags.end)?;
        budget.charge(0, 1, 1)?;
        let (fields, count) = table(self.bytes, bag_offset, 8)?;
        budget.charge(0, count, count)?;
        for field in fields.step_by(8) {
            let hash = word(self.bytes, field)? as u32;
            let mut size = word(self.bytes, field + 4)?;
            if size == 0 {
                size = i32::from_le_bytes(
                    cursor
                        .read(4, budget)?
                        .try_into()
                        .map_err(|_| BoundError::Malformed)?,
                );
            }
            let size = nonnegative(i64::from(size))?;
            cursor.subspan(size, budget, |field, budget| visit(hash, field, budget))?;
        }
        Ok(class)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Object;

    #[test]
    fn value_clone_cost_exact_and_repeated() {
        let value = Value::Array(vec![
            Value::Object(Object::new(7, vec![(1, Value::String("é💙".into()))])),
            Value::Floats(vec![1.0, 2.0]),
            Value::Bytes(vec![1, 2, 3]),
            Value::Map(vec![(2, Some(3))]),
            Value::Instance(9),
        ]);
        let memory = 5 * size_of::<Value>()
            + size_of::<(u32, Value)>()
            + 6
            + 2 * size_of::<f32>()
            + 3
            + size_of::<(u64, Option<usize>)>();
        let elements = 7 + 5 + 1 + 6 + 2 + 3 + 1;
        let operations = 7 + memory;
        let mut exact = Budget::new(memory, elements, operations, 3);
        assert_eq!(charge_value(&value, &mut exact), Ok(()));
        assert_eq!(charge_value(&value, &mut exact), Err(BoundError::Limit));
        for (m, e, o) in [
            (memory - 1, elements, operations),
            (memory, elements - 1, operations),
            (memory, elements, operations - 1),
        ] {
            assert_eq!(
                charge_value(&value, &mut Budget::new(m, e, o, 3)),
                Err(BoundError::Limit)
            );
        }
        let mut twice = Budget::new(memory * 2, elements * 2, operations * 2, 3);
        assert_eq!(charge_value(&value, &mut twice), Ok(()));
        assert_eq!(charge_value(&value, &mut twice), Ok(()));
        assert_eq!(charge_value(&value, &mut twice), Err(BoundError::Limit));
    }

    #[test]
    fn value_failures_keep_prior_charges_and_bound_depth() {
        let malformed = Value::Object(Object {
            class: 0,
            fields: vec![],
            stored: 1,
        });
        let mut budget = Budget::new(0, 2, 2, 1);
        assert_eq!(
            charge_value(&malformed, &mut budget),
            Err(BoundError::Malformed)
        );
        assert_eq!(
            charge_value(&malformed, &mut budget),
            Err(BoundError::Malformed)
        );
        assert_eq!(
            charge_value(&Value::Null, &mut budget),
            Err(BoundError::Limit)
        );
        let nested = Value::Array(vec![Value::Null]);
        let mut budget = Budget::new(size_of::<Value>(), 3, size_of::<Value>() + 2, 1);
        assert_eq!(charge_value(&nested, &mut budget), Err(BoundError::Limit));
        assert_eq!(charge_value(&nested, &mut budget), Err(BoundError::Limit));
        let mut deep = Value::Null;
        for _ in 0..VALUE_MAX_DEPTH {
            deep = Value::Array(vec![deep]);
        }
        assert_eq!(
            charge_value(
                &deep,
                &mut Budget::new(usize::MAX, usize::MAX, usize::MAX, usize::MAX)
            ),
            Err(BoundError::Limit)
        );
        assert_eq!(
            charge_buffer::<u64>(
                usize::MAX,
                &mut Budget::new(usize::MAX, usize::MAX, usize::MAX, 0)
            ),
            Err(BoundError::Limit)
        );
        assert_eq!(
            charge_buffer::<u8>(
                isize::MAX as usize + 1,
                &mut Budget::new(usize::MAX, usize::MAX, usize::MAX, 0)
            ),
            Err(BoundError::Limit)
        );
    }

    fn put(bytes: &mut [u8], at: usize, value: i32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn allowance() -> Budget {
        Budget::new(1024, 100, 100, 4)
    }

    fn v2_fields() -> Vec<u8> {
        let mut bytes = vec![0; 120];
        put(&mut bytes, 0, 2);
        put(&mut bytes, 4, 36);
        put(&mut bytes, 16, 1);
        put(&mut bytes, 20, 68);
        put(&mut bytes, 32, 92);
        put(&mut bytes, 36, 123);
        put(&mut bytes, 48, 16);
        put(&mut bytes, 52, 456);
        put(&mut bytes, 64, 12);
        put(&mut bytes, 68, 2);
        put(&mut bytes, 72, 76);
        put(&mut bytes, 76, 10);
        put(&mut bytes, 80, 4);
        put(&mut bytes, 84, 20);
        put(&mut bytes, 88, 0);
        put(&mut bytes, 92, 0);
        put(&mut bytes, 96, 42);
        put(&mut bytes, 100, 4);
        put(&mut bytes, 104, 99);
        put(&mut bytes, 108, 0);
        put(&mut bytes, 112, 43);
        put(&mut bytes, 116, 0);
        bytes
    }

    #[test]
    fn visits_known_and_skips_unknown_within_instance() {
        let bytes = v2_fields();
        let mut budget = allowance();
        let tables = parse_v2(&bytes, &mut budget).unwrap();
        let mut seen = Vec::new();
        assert_eq!(
            tables.visit_instance(0, &mut budget, |hash, field, budget| {
                if hash == 10 {
                    seen.push(field.read(4, budget)?);
                    assert_eq!(field.read(1, budget), Err(BoundError::Malformed));
                }
                Ok(())
            }),
            Ok(123)
        );
        assert_eq!(seen, vec![&bytes[96..100]]);
        assert_eq!(
            tables.visit_instance(1, &mut budget, |_, _, _| Ok(())),
            Ok(456)
        );
    }

    #[test]
    fn field_sizes_bags_and_instance_boundaries_are_checked() {
        for (at, value) in [(80, -1), (100, -1), (100, 5), (92, -2), (92, 1), (48, -1)] {
            let mut bytes = v2_fields();
            put(&mut bytes, at, value);
            let mut budget = allowance();
            let result = parse_v2(&bytes, &mut budget)
                .and_then(|tables| tables.visit_instance(0, &mut budget, |_, _, _| Ok(())));
            assert_eq!(result, Err(BoundError::Malformed), "at {at}, value {value}");
        }
        let mut bytes = v2_fields();
        put(&mut bytes, 92, -1);
        let mut budget = allowance();
        let tables = parse_v2(&bytes, &mut budget).unwrap();
        assert_eq!(
            tables.visit_instance(0, &mut budget, |_, _, _| panic!("empty bag")),
            Ok(123)
        );
        assert_eq!(
            tables.visit_instance(2, &mut budget, |_, _, _| Ok(())),
            Err(BoundError::Malformed)
        );
    }

    #[test]
    fn repeated_bag_visits_and_reads_cost_budget() {
        let mut bytes = v2_fields();
        put(&mut bytes, 64, 16);
        bytes.resize(124, 0);
        put(&mut bytes, 116, 4);
        put(&mut bytes, 120, 100);
        let mut budget = allowance();
        let tables = parse_v2(&bytes, &mut budget).unwrap();
        let mut exact = Budget::new(0, 9, 21, 1);
        for index in 0..2 {
            assert!(
                tables
                    .visit_instance(index, &mut exact, |_, field, budget| {
                        field.read(4, budget)?;
                        Ok(())
                    })
                    .is_ok()
            );
        }
        assert_eq!(
            tables.visit_instance(0, &mut exact, |_, _, _| Ok(())),
            Err(BoundError::Limit)
        );
        assert_eq!(
            tables.visit_instance(0, &mut Budget::new(0, 100, 1, 1), |_, _, _| Ok(())),
            Err(BoundError::Limit)
        );
    }

    #[test]
    fn cursor_bounds_nested_fields_and_instances() {
        let bytes = [1, 2, 3, 4];
        let mut cursor = Cursor::new(&bytes);
        let mut budget = Budget::new(0, 0, 10, 2);
        cursor
            .subspan(2, &mut budget, |instance, budget| {
                instance.subspan(1, budget, |field, budget| {
                    assert_eq!(field.read(1, budget), Ok(&bytes[..1]));
                    assert_eq!(field.read(1, budget), Err(BoundError::Malformed));
                    Ok(())
                })?;
                assert_eq!(instance.read(1, budget), Ok(&bytes[1..2]));
                assert_eq!(instance.read(1, budget), Err(BoundError::Malformed));
                Ok(())
            })
            .unwrap();
        assert_eq!(cursor.read(2, &mut budget), Ok(&bytes[2..]));
        assert_eq!(cursor.read(0, &mut budget), Ok(&bytes[4..]));
    }

    #[test]
    fn cursor_failures_are_atomic_and_overflow_checked() {
        let bytes = [1, 2];
        let mut cursor = Cursor::new(&bytes);
        let mut budget = Budget::new(0, 0, 1, 1);
        assert_eq!(
            cursor.read(usize::MAX, &mut budget),
            Err(BoundError::Malformed)
        );
        assert_eq!(
            cursor.subspan(3, &mut budget, |_, _| Ok(())),
            Err(BoundError::Malformed)
        );
        assert_eq!(cursor.read(1, &mut budget), Ok(&bytes[..1]));
        assert_eq!(cursor.read(1, &mut budget), Err(BoundError::Limit));
        assert_eq!(cursor.position, 1);
        let mut budget = Budget::new(0, 0, 1, 1);
        assert_eq!(
            cursor.read(usize::MAX, &mut budget),
            Err(BoundError::Malformed)
        );
        assert_eq!(cursor.read(1, &mut budget), Ok(&bytes[1..]));
    }

    #[test]
    fn cursor_reprocessing_and_depth_are_charged() {
        let bytes = [1, 2];
        let mut cursor = Cursor::new(&bytes);
        let mut budget = Budget::new(0, 0, 4, 1);
        for _ in 0..2 {
            assert_eq!(
                cursor.subspan(1, &mut budget, |child, budget| {
                    assert_eq!(child.read(1, budget), Ok(&bytes[..1]));
                    Err::<(), _>(BoundError::Malformed)
                }),
                Err(BoundError::Malformed)
            );
            assert_eq!(cursor.position, 0);
        }
        assert_eq!(cursor.read(1, &mut budget), Err(BoundError::Limit));
        let mut budget = Budget::new(0, 0, 2, 1);
        assert_eq!(
            cursor.subspan(1, &mut budget, |child, budget| {
                child.subspan(1, budget, |_, _| Ok(()))
            }),
            Err(BoundError::Limit)
        );
        assert_eq!(cursor.position, 0);
        assert_eq!(cursor.read(1, &mut budget), Ok(&bytes[..1]));
    }

    #[test]
    fn v2_empty_headers_and_v1_rejection() {
        let bytes = [0; 36];
        assert_eq!(
            parse_v2(&bytes, &mut allowance()).expect("empty").data,
            0..36
        );
        assert_eq!(
            parse_v2(&bytes[..35], &mut allowance()),
            Err(BoundError::Malformed)
        );
        let mut empty_dynamic = bytes;
        put(&mut empty_dynamic, 28, -1);
        assert_eq!(
            parse_v2(&empty_dynamic, &mut allowance()).unwrap().dynamic,
            0..0
        );
        for magic in [b"DUTS", b"STUD"] {
            let mut v1 = bytes;
            v1[..4].copy_from_slice(magic);
            assert_eq!(parse_v2(&v1, &mut allowance()), Err(BoundError::Malformed));
        }
    }

    #[test]
    fn v2_checks_tables_buffers_and_instance_extents() {
        let mut bytes = [0; 80];
        put(&mut bytes, 0, 1);
        put(&mut bytes, 4, 36);
        put(&mut bytes, 32, 76);
        put(&mut bytes, 48, 4);
        assert!(parse_v2(&bytes, &mut allowance()).is_ok());
        put(&mut bytes, 48, 5);
        assert_eq!(
            parse_v2(&bytes, &mut allowance()),
            Err(BoundError::Malformed)
        );
        put(&mut bytes, 48, -1);
        assert_eq!(
            parse_v2(&bytes, &mut allowance()),
            Err(BoundError::Malformed)
        );
        put(&mut bytes, 48, 0);
        put(&mut bytes, 4, i32::MAX);
        assert_eq!(
            parse_v2(&bytes, &mut allowance()),
            Err(BoundError::Malformed)
        );
        put(&mut bytes, 4, 36);
        put(&mut bytes, 24, 2);
        put(&mut bytes, 28, 79);
        assert_eq!(
            parse_v2(&bytes, &mut allowance()),
            Err(BoundError::Malformed)
        );
        put(&mut bytes, 24, -1);
        assert_eq!(
            parse_v2(&bytes, &mut allowance()),
            Err(BoundError::Malformed)
        );
        put(&mut bytes, 24, 0);
        put(&mut bytes, 32, 81);
        assert_eq!(
            parse_v2(&bytes, &mut allowance()),
            Err(BoundError::Malformed)
        );
    }

    #[test]
    fn v2_nested_overlaps_and_reused_budget() {
        let mut bytes = [0; 68];
        put(&mut bytes, 16, 2);
        put(&mut bytes, 20, 36);
        put(&mut bytes, 36, 1);
        put(&mut bytes, 40, 52);
        put(&mut bytes, 44, 1);
        put(&mut bytes, 48, 52);
        let mut exact = Budget::new(0, 4, 5, 0);
        assert!(parse_v2(&bytes, &mut exact).is_ok());
        assert_eq!(parse_v2(&bytes, &mut exact), Err(BoundError::Limit));
        assert_eq!(
            parse_v2(&bytes, &mut Budget::new(0, 3, 5, 0)),
            Err(BoundError::Limit)
        );
        put(&mut bytes, 40, 65);
        assert_eq!(
            parse_v2(&bytes, &mut allowance()),
            Err(BoundError::Malformed)
        );
        put(&mut bytes, 40, 52);
        put(&mut bytes, 36, -1);
        assert_eq!(
            parse_v2(&bytes, &mut allowance()),
            Err(BoundError::Malformed)
        );
        put(&mut bytes, 36, i32::MAX);
        assert_eq!(
            parse_v2(&bytes, &mut allowance()),
            Err(BoundError::Malformed)
        );
    }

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
