//! Internal building blocks only; the legacy reader does not use these limits.

use std::mem::size_of;
use std::ops::Range;

use crate::{
    Asset, BudgetLimits, Object, Value,
    read::{crc64, decode_guid},
    types::{FieldType, Kind, Types},
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BoundError {
    Malformed,
    Limit,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArrayEncoding {
    Inline,
    Dynamic,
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

/// A deep clone of an already decoded value with every container charged
/// and reserved before it is copied. Unlike `charge_value`, a rejected clone
/// never allocates.
pub(crate) fn clone_bounded(value: &Value, budget: &mut Budget) -> Result<Value, BoundError> {
    fn visit(value: &Value, budget: &mut Budget, depth: usize) -> Result<Value, BoundError> {
        if depth >= VALUE_MAX_DEPTH {
            return Err(BoundError::Limit);
        }
        budget.nested(|budget| {
            budget.charge(0, 1, 1)?;
            Ok(match value {
                Value::Null => Value::Null,
                Value::Int(value) => Value::Int(*value),
                Value::UInt(value) => Value::UInt(*value),
                Value::Float(value) => Value::Float(*value),
                Value::Guid(value) => Value::Guid(*value),
                Value::Instance(value) => Value::Instance(*value),
                Value::String(value) => {
                    charge_buffer::<u8>(value.len(), budget)?;
                    let mut out = String::new();
                    out.try_reserve_exact(value.len())
                        .map_err(|_| BoundError::Limit)?;
                    out.push_str(value);
                    Value::String(out)
                }
                Value::Floats(value) => {
                    charge_buffer::<f32>(value.len(), budget)?;
                    let mut out = Vec::new();
                    out.try_reserve_exact(value.len())
                        .map_err(|_| BoundError::Limit)?;
                    out.extend_from_slice(value);
                    Value::Floats(out)
                }
                Value::Bytes(value) => {
                    charge_buffer::<u8>(value.len(), budget)?;
                    let mut out = Vec::new();
                    out.try_reserve_exact(value.len())
                        .map_err(|_| BoundError::Limit)?;
                    out.extend_from_slice(value);
                    Value::Bytes(out)
                }
                Value::Map(value) => {
                    charge_buffer::<(u64, Option<usize>)>(value.len(), budget)?;
                    let mut out = Vec::new();
                    out.try_reserve_exact(value.len())
                        .map_err(|_| BoundError::Limit)?;
                    out.extend_from_slice(value);
                    Value::Map(out)
                }
                Value::Array(value) => {
                    charge_buffer::<Value>(value.len(), budget)?;
                    let mut out = Vec::new();
                    out.try_reserve_exact(value.len())
                        .map_err(|_| BoundError::Limit)?;
                    for value in value {
                        out.push(visit(value, budget, depth + 1)?);
                    }
                    Value::Array(out)
                }
                Value::Object(value) => {
                    if value.stored > value.fields.len() {
                        return Err(BoundError::Malformed);
                    }
                    charge_buffer::<(u32, Value)>(value.fields.len(), budget)?;
                    let mut fields = Vec::new();
                    fields
                        .try_reserve_exact(value.fields.len())
                        .map_err(|_| BoundError::Limit)?;
                    for (hash, value) in &value.fields {
                        fields.push((*hash, visit(value, budget, depth + 1)?));
                    }
                    Value::Object(Object {
                        class: value.class,
                        fields,
                        stored: value.stored,
                    })
                }
            })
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

    pub(crate) fn stored_len(&self) -> usize {
        self.bytes.len()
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
    checksum: u64,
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
        checksum: crc64(&bytes[..36]),
        instances,
        inline_types,
        field_bags,
        dynamic,
        data,
    })
}

impl<'a> V2Tables<'a> {
    /// Reads supported stored values only; arrays of maps and the assembled
    /// top-level reader are not implemented. This is not a complete asset
    /// decoder. For arrays the caller must select the encoding from the
    /// resolved stored field size and kind, as in the legacy reader.
    pub(crate) fn stored_value(
        &self,
        field: &mut Cursor<'a>,
        hash: u32,
        ty: FieldType,
        array_encoding: ArrayEncoding,
        budget: &mut Budget,
    ) -> Result<Value, BoundError> {
        if ty.array && matches!(ty.kind, Kind::Map) {
            return Err(BoundError::Unsupported);
        }
        budget.charge(0, 1, 1)?;
        if !ty.array {
            return self.stored_single(field, hash, ty.kind, false, budget);
        }
        if array_encoding == ArrayEncoding::Inline {
            // Legacy reads the elements of a count-prefixed array of
            // non-inline kinds from the stateful dynamic cursor; that needs
            // the assembled reader. Inline objects are laid out inside the
            // field span itself and decode here.
            if !matches!(ty.kind, Kind::Inline(_)) {
                return Err(BoundError::Unsupported);
            }
            return budget.nested(|budget| self.stored_inline_array(field, hash, ty.kind, budget));
        }
        budget.nested(|budget| self.stored_array(field, hash, ty.kind, budget))
    }

    fn stored_map(&self, field: &mut Cursor<'a>, budget: &mut Budget) -> Result<Value, BoundError> {
        let offset = read_i32(field, budget)?;
        if offset == -1 {
            return Ok(Value::Map(Vec::new()));
        }
        let mut header = self.dynamic_cursor(nonnegative(i64::from(offset))?)?;
        let table_size = nonnegative(i64::from(read_i32(&mut header, budget)?))?;
        if table_size == 0 {
            return Ok(Value::Map(Vec::new()));
        }
        header.read(4, budget)?;
        let table = nonnegative(read_i64(&mut header, budget)?)?;
        let entries = nonnegative(read_i64(&mut header, budget)?)?;
        let mut slots = self.dynamic_cursor(table)?;
        let table_range = span(0, table_size, 4, slots.bytes.len())?;
        slots.position = table_range
            .end
            .checked_sub(4)
            .ok_or(BoundError::Malformed)?;
        let count = usize::try_from(u32::from_le_bytes(read_array(&mut slots, budget)?))
            .map_err(|_| BoundError::Malformed)?;
        let mut data = self.dynamic_cursor(entries)?;
        span(0, count, 16, data.bytes.len())?;
        charge_buffer::<(u64, Option<usize>)>(count, budget)?;
        let mut map = Vec::new();
        map.try_reserve_exact(count)
            .map_err(|_| BoundError::Limit)?;
        for _ in 0..count {
            let key = u64::from_le_bytes(read_array(&mut data, budget)?);
            let raw = u64::from_le_bytes(read_array(&mut data, budget)?);
            if raw >> 32 != 0 {
                return Err(BoundError::Unsupported);
            }
            let index = raw as u32 as i32;
            let value = if index == -1 {
                None
            } else {
                let index = nonnegative(i64::from(index))?;
                if index >= self.instances.len() / 16 {
                    return Err(BoundError::Malformed);
                }
                Some(index)
            };
            map.push((key, value));
        }
        Ok(Value::Map(map))
    }

    /// An instance stored in place: its field bag, then the fields that bag
    /// lists, each inside its own span, then the class defaults. Mirrors the
    /// legacy `object()` within the field bounds; the caller's cursor bounds
    /// the whole object, and each field is bounded by its declared size.
    fn stored_inline_object(
        &self,
        cursor: &mut Cursor<'a>,
        class: u32,
        budget: &mut Budget,
    ) -> Result<Value, BoundError> {
        budget.charge(0, 1, 1)?;
        let bag = read_i32(cursor, budget)?;
        let mut object = Object::new(class, Vec::new());
        if bag != -1 {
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
                let mut declared = word(self.bytes, field + 4)?;
                if declared == 0 {
                    declared = read_i32(cursor, budget)?;
                }
                let size = nonnegative(i64::from(declared))?;
                let definition = Types::get().field(class, hash);
                cursor.subspan(size, budget, |field, budget| {
                    if let Some(definition) = definition {
                        let encoding = if size == 0 || matches!(definition.ty.kind, Kind::Inline(_))
                        {
                            ArrayEncoding::Inline
                        } else {
                            ArrayEncoding::Dynamic
                        };
                        let value =
                            self.stored_value(field, hash, definition.ty, encoding, budget)?;
                        object
                            .fields
                            .try_reserve_exact(1)
                            .map_err(|_| BoundError::Limit)?;
                        object.fields.push((hash, value));
                    }
                    Ok(())
                })?;
            }
        }
        self.inline_defaults(class, &mut object, budget)?;
        Ok(Value::Object(object))
    }

    /// A count-prefixed array of inline objects laid out inside the field
    /// span. Legacy happens to return an empty array for a negative count;
    /// a count prefix cannot be negative, so this rejects it instead.
    fn stored_inline_array(
        &self,
        field: &mut Cursor<'a>,
        hash: u32,
        kind: Kind,
        budget: &mut Budget,
    ) -> Result<Value, BoundError> {
        let count = read_i32(field, budget)?;
        let count = nonnegative(i64::from(count))?;
        charge_buffer::<Value>(count, budget)?;
        let mut values = Vec::new();
        values
            .try_reserve_exact(count)
            .map_err(|_| BoundError::Limit)?;
        for _ in 0..count {
            budget.charge(0, 1, 1)?;
            values.push(self.stored_single(field, hash, kind, true, budget)?);
        }
        Ok(Value::Array(values))
    }

    /// The declared fields the asset leaves out, at their defaults, with the
    /// clone charged and reserved before it is copied. Mirrors the legacy
    /// `defaults()`.
    fn inline_defaults(
        &self,
        class: u32,
        object: &mut Object,
        budget: &mut Budget,
    ) -> Result<(), BoundError> {
        object.stored = object.fields.len();
        for field in Types::get().fields(class) {
            budget.charge(0, 1, 1)?;
            if !object.fields.iter().any(|(hash, _)| *hash == field.hash) {
                let value = clone_bounded(&field.default, budget)?;
                object
                    .fields
                    .try_reserve_exact(1)
                    .map_err(|_| BoundError::Limit)?;
                object.fields.push((field.hash, value));
            }
        }
        Ok(())
    }

    fn stored_array(
        &self,
        field: &mut Cursor<'a>,
        hash: u32,
        kind: Kind,
        budget: &mut Budget,
    ) -> Result<Value, BoundError> {
        let stride = match kind {
            Kind::Int { bytes, .. } if (1..=8).contains(&bytes) => usize::from(bytes),
            Kind::F32 => 4,
            Kind::F64 => 8,
            Kind::Bytes(count) => usize::from(count),
            Kind::Floats(count) => usize::from(count)
                .checked_mul(4)
                .ok_or(BoundError::Malformed)?,
            Kind::Embed => 8,
            Kind::String | Kind::Guid => 16,
            _ => return Err(BoundError::Unsupported),
        };
        let offset = read_i32(field, budget)?;
        if offset == -1 {
            return Ok(Value::Array(Vec::new()));
        }
        let mut header = self.dynamic_cursor(nonnegative(i64::from(offset))?)?;
        let count = nonnegative(i64::from(read_i32(&mut header, budget)?))?;
        if count == 0 {
            return Ok(Value::Array(Vec::new()));
        }
        header.read(4, budget)?;
        let offset = nonnegative(read_i64(&mut header, budget)?)?;
        let mut elements = self.dynamic_cursor(offset)?;
        span(0, count, stride, elements.bytes.len())?;
        charge_buffer::<Value>(count, budget)?;
        let mut values = Vec::new();
        values
            .try_reserve_exact(count)
            .map_err(|_| BoundError::Limit)?;
        for _ in 0..count {
            budget.charge(0, 1, 1)?;
            values.push(self.stored_single(&mut elements, hash, kind, true, budget)?);
        }
        Ok(Value::Array(values))
    }

    fn dynamic_cursor(&self, offset: usize) -> Result<Cursor<'a>, BoundError> {
        let dynamic = self
            .bytes
            .get(self.dynamic.clone())
            .ok_or(BoundError::Malformed)?;
        Ok(Cursor::new(
            dynamic.get(offset..).ok_or(BoundError::Malformed)?,
        ))
    }

    fn stored_single(
        &self,
        cursor: &mut Cursor<'a>,
        hash: u32,
        kind: Kind,
        element: bool,
        budget: &mut Budget,
    ) -> Result<Value, BoundError> {
        Ok(match kind {
            Kind::Guid => {
                if element {
                    cursor.read(8, budget)?;
                }
                let stored = u64::from_le_bytes(read_array(cursor, budget)?);
                Value::Guid(decode_guid(hash, self.checksum, stored))
            }
            Kind::Int { bytes, signed } => {
                if !(1..=8).contains(&bytes) {
                    return Err(BoundError::Unsupported);
                }
                let mut raw = [0; 8];
                raw[..usize::from(bytes)].copy_from_slice(cursor.read(usize::from(bytes), budget)?);
                let value = u64::from_le_bytes(raw);
                if signed {
                    let shift = 64 - u32::from(bytes) * 8;
                    Value::Int(((value << shift) as i64) >> shift)
                } else {
                    Value::UInt(value)
                }
            }
            Kind::F32 => Value::Float(f64::from(f32::from_le_bytes(read_array(cursor, budget)?))),
            Kind::F64 => Value::Float(f64::from_le_bytes(read_array(cursor, budget)?)),
            Kind::Bytes(count) => {
                let bytes = cursor.read(usize::from(count), budget)?;
                charge_buffer::<u8>(bytes.len(), budget)?;
                let mut value = Vec::new();
                value
                    .try_reserve_exact(bytes.len())
                    .map_err(|_| BoundError::Limit)?;
                value.extend_from_slice(bytes);
                Value::Bytes(value)
            }
            Kind::Floats(count) => {
                let count = usize::from(count);
                let bytes =
                    cursor.read(count.checked_mul(4).ok_or(BoundError::Malformed)?, budget)?;
                charge_buffer::<f32>(count, budget)?;
                let mut values = Vec::new();
                values
                    .try_reserve_exact(count)
                    .map_err(|_| BoundError::Limit)?;
                for chunk in bytes.chunks_exact(4) {
                    values.push(f32::from_le_bytes(
                        chunk.try_into().map_err(|_| BoundError::Malformed)?,
                    ));
                }
                Value::Floats(values)
            }
            Kind::Embed => {
                let index = read_i32(cursor, budget)?;
                if element {
                    cursor.read(4, budget)?;
                }
                if index == -1 {
                    Value::Null
                } else {
                    let index = nonnegative(i64::from(index))?;
                    if index >= self.instances.len() / 16 {
                        return Err(BoundError::Malformed);
                    }
                    Value::Instance(index)
                }
            }
            Kind::String => {
                let offset = if element {
                    let offset = read_i64(cursor, budget)?;
                    cursor.read(8, budget)?;
                    offset
                } else {
                    let offset = read_i32(cursor, budget)?;
                    if offset == -1 {
                        return Ok(Value::Null);
                    }
                    i64::from(offset)
                };
                let mut header = self.dynamic_cursor(nonnegative(offset)?)?;
                let size = nonnegative(i64::from(read_i32(&mut header, budget)?))?;
                if size == 0 {
                    return Ok(Value::String(String::new()));
                }
                header.read(4, budget)?;
                let offset = nonnegative(read_i64(&mut header, budget)?)?;
                let mut data = self.dynamic_cursor(offset)?;
                let bytes = data.read(size, budget)?;
                // Lossy UTF-8 can expand each input byte to three output bytes.
                let capacity = size.checked_mul(3).ok_or(BoundError::Limit)?;
                charge_buffer::<u8>(capacity, budget)?;
                let mut value = String::new();
                value
                    .try_reserve_exact(capacity)
                    .map_err(|_| BoundError::Limit)?;
                let mut remaining = bytes;
                while !remaining.is_empty() {
                    match std::str::from_utf8(remaining) {
                        Ok(valid) => {
                            value.push_str(valid);
                            break;
                        }
                        Err(error) => {
                            let valid = error.valid_up_to();
                            value.push_str(
                                std::str::from_utf8(&remaining[..valid])
                                    .map_err(|_| BoundError::Malformed)?,
                            );
                            value.push('\u{fffd}');
                            let invalid = error.error_len().unwrap_or(remaining.len() - valid);
                            remaining = &remaining[valid + invalid..];
                        }
                    }
                }
                Value::String(value)
            }
            Kind::Map => return self.stored_map(cursor, budget),
            Kind::Inline(class) => return self.stored_inline_object(cursor, class, budget),
        })
    }
    /// Visits stored field spans for one known instance. The caller decides
    /// which hashes it knows and applies defaults only after this succeeds.
    /// The resolved stored size is passed along: a resolved size of zero
    /// selects the count-prefixed encoding in the legacy reader.
    /// This does not validate field contents or dynamic references.
    pub(crate) fn visit_instance(
        &self,
        index: usize,
        budget: &mut Budget,
        mut visit: impl FnMut(u32, i32, &mut Cursor<'a>, &mut Budget) -> Result<(), BoundError>,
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
            let mut declared = word(self.bytes, field + 4)?;
            if declared == 0 {
                declared = read_i32(&mut cursor, budget)?;
            }
            let size = nonnegative(i64::from(declared))?;
            cursor.subspan(size, budget, |field, budget| {
                visit(hash, declared, field, budget)
            })?;
        }
        Ok(class)
    }

    /// Decodes every instance the way the legacy reader does: known classes
    /// become objects, unknown classes become `None`, and each instance's
    /// reads stay within its declared size. Internal only; the legacy
    /// `read` remains the production path.
    pub(crate) fn decode_instances(&self, budget: &mut Budget) -> Result<Asset, BoundError> {
        let count = self.instances.len() / 16;
        let mut objects = Vec::new();
        objects
            .try_reserve_exact(count)
            .map_err(|_| BoundError::Limit)?;
        let mut data_start = self.data.start;
        for entry in self.instances.clone().step_by(16) {
            budget.charge(0, 1, 1)?;
            let class = word(self.bytes, entry)? as u32;
            let size = nonnegative(i64::from(word(self.bytes, entry + 12)?))?;
            let range = span(data_start, size, 1, self.data.end)?;
            data_start = range.end;
            let object = if Types::get().class(class).is_some() {
                let instance = self.bytes.get(range).ok_or(BoundError::Malformed)?;
                let mut cursor = Cursor::new(instance);
                let Value::Object(object) =
                    self.stored_inline_object(&mut cursor, class, budget)?
                else {
                    return Err(BoundError::Malformed);
                };
                Some(object)
            } else {
                None
            };
            objects.push(object);
        }
        Ok(Asset { instances: objects })
    }
}

fn read_array<const N: usize>(
    cursor: &mut Cursor<'_>,
    budget: &mut Budget,
) -> Result<[u8; N], BoundError> {
    cursor
        .read(N, budget)?
        .try_into()
        .map_err(|_| BoundError::Malformed)
}

fn read_i32(cursor: &mut Cursor<'_>, budget: &mut Budget) -> Result<i32, BoundError> {
    Ok(i32::from_le_bytes(read_array(cursor, budget)?))
}

fn read_i64(cursor: &mut Cursor<'_>, budget: &mut Budget) -> Result<i64, BoundError> {
    Ok(i64::from_le_bytes(read_array(cursor, budget)?))
}

/// The public bounded entry point: validate the tables, then decode every
/// instance, all under one cumulative budget.
pub(crate) fn decode_bounded(bytes: &[u8], limits: BudgetLimits) -> Result<Asset, BoundError> {
    let mut budget = Budget::new(
        limits.memory,
        limits.elements,
        limits.operations,
        limits.depth,
    );
    let tables = parse_v2(bytes, &mut budget)?;
    tables.decode_instances(&mut budget)
}

#[cfg(test)]
#[path = "bounded_core_tests.rs"]
mod core_tests;

#[cfg(test)]
#[path = "bounded_guid_tests.rs"]
mod guid_tests;

#[cfg(test)]
#[path = "bounded_map_tests.rs"]
mod map_tests;

#[cfg(test)]
#[path = "bounded_inline_tests.rs"]
mod inline_object_tests;

#[cfg(test)]
#[path = "bounded_reader_tests.rs"]
mod reader_tests;
