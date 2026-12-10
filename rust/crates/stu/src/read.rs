//! The STUv1 ("DUTS") and STUv2 decoder, ported from OWLib/TankLib (`7afe5f52`, MIT)
//! and `imunproductive/lucy` (`9e86d7b0`, MIT).

use std::collections::HashMap;

use crate::{
    Asset, Error, Object, Value,
    types::{FieldType, Kind, Types},
};

/// Decode an STUv1 (`"DUTS"` / `"STUD"`) or STUv2 asset.
/// For STUv2, fields the asset doesn't store take their defaults.
pub fn read(bytes: &[u8]) -> Result<Asset, Error> {
    if bytes.get(..4) == Some(b"DUTS") || bytes.get(..4) == Some(b"STUD") {
        return read_v1(bytes);
    }
    let header = bytes
        .get(..36)
        .ok_or_else(|| Error("truncated STU header".into()))?;
    let checksum = crc64(header);
    let mut head = Cursor::new(bytes);
    let instances = bag(&mut head, 16)?;
    let _inline_types = bag(&mut head, 8)?;
    let field_bags = bag(&mut head, 8)?
        .iter()
        .map(|entry| {
            let mut cursor = Cursor::new(bytes);
            cursor.position = entry.start;
            bag(&mut cursor, 8)
        })
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|entries| {
            entries
                .iter()
                .map(|entry| (u32_at(bytes, entry.start), i32_at(bytes, entry.start + 4)))
                .collect()
        })
        .collect();
    let dyn_size = head.i32()?;
    let dyn_offset = head.i32()?;
    let data_offset = head.i32()?;
    let dynamic = if dyn_size > 0 {
        let start = usize::try_from(dyn_offset).map_err(|_| corrupt("dynamic data offset"))?;
        bytes
            .get(start..start + dyn_size as usize)
            .ok_or_else(|| corrupt("dynamic data"))?
    } else {
        &[]
    };
    let data = bytes
        .get(usize::try_from(data_offset).map_err(|_| corrupt("data offset"))?..)
        .unwrap_or(&[]);
    let mut reader = Reader {
        types: Types::get(),
        data: Cursor::new(data),
        dynamic: Cursor::new(dynamic),
        field_bags,
        checksum,
        instance_count: instances.len(),
    };
    let mut objects = Vec::with_capacity(instances.len());
    for entry in &instances {
        let hash = u32_at(bytes, entry.start);
        let size = i32_at(bytes, entry.start + 12);
        let start = reader.data.position;
        let object = match reader.types.class(hash) {
            Some(_) => Some(reader.object(hash)?),
            None => None,
        };
        objects.push(object);
        reader.data.position = start + size.max(0) as usize;
    }
    Ok(Asset { instances: objects })
}

struct Reader<'a> {
    types: &'static Types,
    data: Cursor<'a>,
    dynamic: Cursor<'a>,
    /// Each bag: field hash and size (0: the size precedes the value).
    field_bags: Vec<Vec<(u32, i32)>>,
    checksum: u64,
    instance_count: usize,
}

impl Reader<'_> {
    /// An instance of `class` at the data position: its field bag, then the
    /// fields that bag lists.
    fn object(&mut self, class: u32) -> Result<Object, Error> {
        let bag = self.data.i32()?;
        let mut object = Object::new(class, Vec::new());
        if bag == -1 {
            self.defaults(&mut object);
            return Ok(object);
        }
        let fields = self
            .field_bags
            .get(usize::try_from(bag).map_err(|_| corrupt("field bag index"))?)
            .ok_or_else(|| corrupt("field bag index"))?
            .clone();
        for (hash, size) in fields {
            let size = if size == 0 { self.data.i32()? } else { size };
            let start = self.data.position;
            let end = start + size.max(0) as usize;
            if let Some(field) = self.types.field(class, hash) {
                let value = self.field(hash, field.ty, size)?;
                if self.data.position > end {
                    return Err(corrupt("a field read past its stored size"));
                }
                object.fields.push((hash, value));
            }
            self.data.position = end;
        }
        self.defaults(&mut object);
        Ok(object)
    }

    /// The fields the asset doesn't store, at their defaults.
    fn defaults(&self, object: &mut Object) {
        object.stored = object.fields.len();
        for field in self.types.fields(object.class) {
            if !object.fields.iter().any(|(hash, _)| *hash == field.hash) {
                object.fields.push((field.hash, field.default.clone()));
            }
        }
    }

    fn field(&mut self, hash: u32, ty: FieldType, size: i32) -> Result<Value, Error> {
        if !ty.array {
            return self.single(hash, ty.kind);
        }
        if size == 0 || matches!(ty.kind, Kind::Inline(_)) {
            let count = self.data.i32()?;
            let mut items = Vec::with_capacity(count.max(0) as usize);
            for _ in 0..count {
                items.push(self.element(hash, ty.kind)?);
            }
            return Ok(Value::Array(items));
        }
        let offset = self.data.i32()?;
        if offset == -1 {
            return Ok(Value::Array(Vec::new()));
        }
        self.dynamic.seek(offset as usize)?;
        let count = self.dynamic.i32()?;
        if count == 0 {
            return Ok(Value::Array(Vec::new()));
        }
        let _unknown = self.dynamic.u32()?;
        let elements = self.dynamic.i64()?;
        self.dynamic.seek(elements as usize)?;
        let mut items = Vec::with_capacity(count.max(0) as usize);
        for _ in 0..count {
            items.push(self.element(hash, ty.kind)?);
        }
        Ok(Value::Array(items))
    }

    /// A value outside an array, from the data buffer.
    fn single(&mut self, hash: u32, kind: Kind) -> Result<Value, Error> {
        Ok(match kind {
            Kind::String => {
                let offset = self.data.i32()?;
                if offset == -1 {
                    return Ok(Value::Null);
                }
                self.dynamic.seek(offset as usize)?;
                self.string()?
            }
            Kind::Guid => {
                let stored = self.data.u64()?;
                Value::Guid(self.guid(hash, stored))
            }
            Kind::Embed => match self.data.i32()? {
                -1 => Value::Null,
                index if (index as usize) < self.instance_count => Value::Instance(index as usize),
                _ => Value::Null,
            },
            Kind::Inline(class) => Value::Object(self.object(class)?),
            Kind::Map => self.map()?,
            kind => scalar(&mut self.data, kind)?,
        })
    }

    /// An array element: inline instances from the data buffer, everything
    /// else from the dynamic buffer.
    fn element(&mut self, hash: u32, kind: Kind) -> Result<Value, Error> {
        Ok(match kind {
            Kind::Inline(class) => Value::Object(self.object(class)?),
            Kind::String => {
                let offset = self.dynamic.i64()?;
                let _mutability = self.dynamic.i64()?;
                let resume = self.dynamic.position;
                self.dynamic.seek(offset as usize)?;
                let value = self.string()?;
                self.dynamic.position = resume;
                value
            }
            Kind::Guid => {
                let _padding = self.dynamic.u64()?;
                let stored = self.dynamic.u64()?;
                Value::Guid(self.guid(hash, stored))
            }
            Kind::Embed => {
                let index = self.dynamic.i32()?;
                let _padding = self.dynamic.i32()?;
                match index {
                    -1 => Value::Null,
                    index if (index as usize) < self.instance_count => {
                        Value::Instance(index as usize)
                    }
                    _ => return Err(corrupt("embedded instance index")),
                }
            }
            Kind::Map => return Err(corrupt("an array of hash maps")),
            kind => scalar(&mut self.dynamic, kind)?,
        })
    }

    /// `{u32 size, u32 checksum, i64 offset}` at the dynamic position, then
    /// the bytes at that offset.
    fn string(&mut self) -> Result<Value, Error> {
        let size = self.dynamic.i32()?;
        if size == 0 {
            return Ok(Value::String(String::new()));
        }
        let _checksum = self.dynamic.u32()?;
        let offset = self.dynamic.i64()?;
        self.dynamic.seek(offset as usize)?;
        let bytes = self.dynamic.take(size as usize)?;
        Ok(Value::String(String::from_utf8_lossy(bytes).into_owned()))
    }

    /// `{i32 count, u32, i64 table, i64 entries}`; the table's last value is
    /// the number of `{u64 key, u64 instance}` entries.
    fn map(&mut self) -> Result<Value, Error> {
        let offset = self.data.i32()?;
        if offset == -1 {
            return Ok(Value::Map(Vec::new()));
        }
        self.dynamic.seek(offset as usize)?;
        let table_size = self.dynamic.i32()?;
        if table_size == 0 {
            return Ok(Value::Map(Vec::new()));
        }
        let _unknown = self.dynamic.u32()?;
        let table = self.dynamic.i64()?;
        let entries = self.dynamic.i64()?;
        self.dynamic
            .seek(table as usize + 4 * (table_size as usize - 1))?;
        let count = self.dynamic.u32()?;
        self.dynamic.seek(entries as usize)?;
        let mut map = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let key = self.dynamic.u64()?;
            let value = self.dynamic.u64()? as i32;
            let index = usize::try_from(value)
                .ok()
                .filter(|&index| index < self.instance_count);
            map.push((key, index));
        }
        Ok(Value::Map(map))
    }

    /// Asset references are stored xored with the field hash and the header
    /// checksum, with their bytes shuffled.
    fn guid(&self, field: u32, stored: u64) -> u64 {
        decode_guid(field, self.checksum, stored)
    }
}

#[cfg(test)]
pub(crate) fn legacy_object_for_test(
    data: &[u8],
    field_bags: Vec<Vec<(u32, i32)>>,
    class: u32,
) -> Result<Object, Error> {
    Reader {
        types: Types::get(),
        data: Cursor::new(data),
        dynamic: Cursor::new(&[]),
        field_bags,
        checksum: 0,
        instance_count: 0,
    }
    .object(class)
}

#[cfg(test)]
pub(crate) fn legacy_map_for_test(
    data: &[u8],
    dynamic: &[u8],
    count: usize,
) -> Result<Value, Error> {
    Reader {
        types: Types::get(),
        data: Cursor::new(data),
        dynamic: Cursor::new(dynamic),
        field_bags: Vec::new(),
        checksum: 0,
        instance_count: count,
    }
    .map()
}

pub(crate) fn decode_guid(field: u32, checksum: u64, stored: u64) -> u64 {
    if stored == 0 {
        return 0;
    }
    let field = u64::from(field) | (u64::from(field) << 32);
    let mut bytes = (stored ^ field ^ checksum).to_le_bytes();
    for (a, b) in [(0, 3), (7, 1), (2, 6), (4, 5)] {
        bytes.swap(a, b);
    }
    u64::from_le_bytes(bytes)
}

struct V1Reader<'a> {
    types: &'static Types,
    data: Cursor<'a>,
    offset_to_index: HashMap<usize, usize>,
    instance_count: usize,
}

fn read_v1(bytes: &[u8]) -> Result<Asset, Error> {
    if bytes.len() < 8 {
        return Err(Error("truncated STUv1 header".into()));
    }
    let count = u32_at(bytes, 4) as usize;
    let table_end = 8usize
        .checked_add(count.saturating_mul(8))
        .ok_or_else(|| corrupt("STUv1 instance count overflow"))?;
    if table_end > bytes.len() {
        return Err(corrupt("truncated STUv1 instance table"));
    }
    let mut records = Vec::with_capacity(count);
    let mut offset_to_index = HashMap::with_capacity(count);
    for i in 0..count {
        let offset = i32_at(bytes, 8 + i * 8);
        let offset = usize::try_from(offset).map_err(|_| corrupt("negative STUv1 offset"))?;
        if offset < table_end || offset + 8 > bytes.len() {
            return Err(corrupt("STUv1 instance offset out of range"));
        }
        let hash = u32_at(bytes, offset);
        offset_to_index.entry(offset).or_insert(i);
        records.push((offset, hash));
    }
    let mut reader = V1Reader {
        types: Types::get(),
        data: Cursor::new(bytes),
        offset_to_index,
        instance_count: count,
    };
    let mut objects = Vec::with_capacity(count);
    for (offset, hash) in records {
        let object = match reader.types.class(hash) {
            Some(_) => Some(reader.object(hash, offset, 8)?),
            None => None,
        };
        objects.push(object);
    }
    Ok(Asset { instances: objects })
}

impl V1Reader<'_> {
    fn object(
        &mut self,
        class: u32,
        instance_start: usize,
        min_offset: u32,
    ) -> Result<Object, Error> {
        let class_info = self
            .types
            .class(class)
            .ok_or_else(|| corrupt("unknown STUv1 class"))?;
        let mut fields = Vec::new();
        for field in self.types.fields_v1_order(class) {
            if field.offset < min_offset {
                return Err(corrupt("STUv1 field offset overlaps instance prefix"));
            }
            self.data.seek(instance_start + field.offset as usize)?;
            let value = self.field(field.ty)?;
            fields.push((field.hash, value));
        }
        let end = instance_start + class_info.size as usize;
        if end <= self.data.bytes.len() {
            self.data.position = end;
        }
        Ok(Object::new(class, fields))
    }

    fn field(&mut self, ty: FieldType) -> Result<Value, Error> {
        if !ty.array {
            return self.single(ty.kind);
        }
        let offset = self.data.i32()?;
        let _pad = self.data.i32()?;
        if offset <= 0 {
            return Ok(Value::Null);
        }
        self.data.seek(offset as usize)?;
        let count = self.data.i64()?;
        let data_offset = self.data.i64()?;
        if count < 0 || data_offset <= 0 {
            return Ok(Value::Null);
        }
        let count = usize::try_from(count).map_err(|_| corrupt("STUv1 array count"))?;
        self.data.seek(data_offset as usize)?;
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            items.push(self.element(ty.kind)?);
        }
        Ok(Value::Array(items))
    }

    fn single(&mut self, kind: Kind) -> Result<Value, Error> {
        Ok(match kind {
            Kind::String => {
                let info_offset = self.data.i64()?;
                let _pad = self.data.i64()?;
                if info_offset <= 0 {
                    return Ok(Value::Null);
                }
                let resume = self.data.position;
                self.data.seek(info_offset as usize)?;
                let value = self.string()?;
                self.data.position = resume;
                value
            }
            Kind::Guid => {
                let _padding = self.data.u64()?;
                Value::Guid(self.data.u64()?)
            }
            Kind::Embed => {
                let offset = self.data.i32()?;
                let _pad = self.data.i32()?;
                if offset <= 0 {
                    Value::Null
                } else {
                    self.offset_to_index
                        .get(&(offset as usize))
                        .copied()
                        .map_or(Value::Null, Value::Instance)
                }
            }
            Kind::Inline(class) => {
                let _prefix = self.data.i64()?;
                let start = self.data.position;
                Value::Object(self.object(class, start, 0)?)
            }
            Kind::Map => self.map()?,
            kind => scalar(&mut self.data, kind)?,
        })
    }

    fn element(&mut self, kind: Kind) -> Result<Value, Error> {
        Ok(match kind {
            Kind::Inline(class) => {
                let start = self.data.position;
                let class_size = self
                    .types
                    .class(class)
                    .ok_or_else(|| corrupt("unknown STUv1 inline class"))?
                    .size as usize;
                let obj = self.object(class, start, 0)?;
                self.data.position = start + class_size;
                Value::Object(obj)
            }
            Kind::String => {
                let info_offset = self.data.i64()?;
                let _mutability = self.data.i64()?;
                if info_offset <= 0 {
                    return Ok(Value::String(String::new()));
                }
                let resume = self.data.position;
                self.data.seek(info_offset as usize)?;
                let value = self.string()?;
                self.data.position = resume;
                value
            }
            Kind::Guid => {
                let _padding = self.data.u64()?;
                Value::Guid(self.data.u64()?)
            }
            Kind::Embed => {
                let offset = self.data.i32()?;
                let _pad = self.data.i32()?;
                if offset <= 0 {
                    Value::Null
                } else {
                    self.offset_to_index
                        .get(&(offset as usize))
                        .copied()
                        .map_or(Value::Null, Value::Instance)
                }
            }
            Kind::Map => return Err(corrupt("an array of hash maps")),
            kind => scalar(&mut self.data, kind)?,
        })
    }

    fn string(&mut self) -> Result<Value, Error> {
        let size = self.data.i32()?;
        if size == 0 {
            return Ok(Value::String(String::new()));
        }
        let size = usize::try_from(size).map_err(|_| corrupt("negative STUv1 string size"))?;
        let _checksum = self.data.u32()?;
        let offset = self.data.i64()?;
        let offset =
            usize::try_from(offset).map_err(|_| corrupt("negative STUv1 string offset"))?;
        self.data.seek(offset)?;
        let bytes = self.data.take(size)?;
        Ok(Value::String(String::from_utf8_lossy(bytes).into_owned()))
    }

    fn map(&mut self) -> Result<Value, Error> {
        let offset = self.data.i32()?;
        if offset <= 0 {
            return Ok(Value::Map(Vec::new()));
        }
        self.data.seek(offset as usize)?;
        let table_size = self.data.i32()?;
        if table_size == 0 {
            return Ok(Value::Map(Vec::new()));
        }
        let _unknown = self.data.u32()?;
        let table = self.data.i64()?;
        let entries = self.data.i64()?;
        self.data
            .seek(table as usize + 4 * (table_size as usize - 1))?;
        let count = self.data.u32()?;
        self.data.seek(entries as usize)?;
        let mut map = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let key = self.data.u64()?;
            let value = self.data.u64()? as i32;
            let index = usize::try_from(value)
                .ok()
                .filter(|&index| index < self.instance_count);
            map.push((key, index));
        }
        Ok(Value::Map(map))
    }
}

fn scalar(cursor: &mut Cursor<'_>, kind: Kind) -> Result<Value, Error> {
    Ok(match kind {
        Kind::Int { bytes, signed } => {
            let raw = cursor.take(usize::from(bytes))?;
            let mut buffer = [0; 8];
            buffer[..raw.len()].copy_from_slice(raw);
            let unsigned = u64::from_le_bytes(buffer);
            if signed {
                let shift = 64 - 8 * u32::from(bytes);
                Value::Int(((unsigned << shift) as i64) >> shift)
            } else {
                Value::UInt(unsigned)
            }
        }
        Kind::F32 => Value::Float(f64::from(f32::from_le_bytes(take_array(cursor)?))),
        Kind::F64 => Value::Float(f64::from_le_bytes(take_array(cursor)?)),
        Kind::Floats(count) => Value::Floats(
            (0..count)
                .map(|_| take_array(cursor).map(f32::from_le_bytes))
                .collect::<Result<_, _>>()?,
        ),
        Kind::Bytes(count) => Value::Bytes(cursor.take(usize::from(count))?.to_vec()),
        Kind::String | Kind::Guid | Kind::Embed | Kind::Inline(_) | Kind::Map => {
            unreachable!("handled by the reader")
        }
    })
}

fn take_array<const N: usize>(cursor: &mut Cursor<'_>) -> Result<[u8; N], Error> {
    Ok(cursor.take(N)?.try_into().expect("N bytes"))
}

struct Cursor<'a> {
    bytes: &'a [u8],
    position: usize,
}

struct Entry {
    start: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Cursor { bytes, position: 0 }
    }

    fn seek(&mut self, position: usize) -> Result<(), Error> {
        if position > self.bytes.len() {
            return Err(corrupt("an offset past the buffer"));
        }
        self.position = position;
        Ok(())
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let bytes = self
            .bytes
            .get(self.position..self.position + count)
            .ok_or_else(|| corrupt("a read past the buffer"))?;
        self.position += count;
        Ok(bytes)
    }

    fn i32(&mut self) -> Result<i32, Error> {
        Ok(i32::from_le_bytes(take_array(self)?))
    }

    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(take_array(self)?))
    }

    fn i64(&mut self) -> Result<i64, Error> {
        Ok(i64::from_le_bytes(take_array(self)?))
    }

    fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(take_array(self)?))
    }
}

/// A table `{i32 count, i32 offset}` at the cursor: the start of each of its
/// `count` entries of `width` bytes.
fn bag(cursor: &mut Cursor<'_>, width: usize) -> Result<Vec<Entry>, Error> {
    let count = cursor.i32()?;
    let offset = cursor.i32()?;
    let (Ok(count), Ok(offset)) = (usize::try_from(count), usize::try_from(offset)) else {
        return Err(corrupt("table header"));
    };
    if offset + count * width > cursor.bytes.len() {
        return Err(corrupt("table"));
    }
    Ok((0..count)
        .map(|index| Entry {
            start: offset + index * width,
        })
        .collect())
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("checked by bag"))
}

fn i32_at(bytes: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(bytes[at..at + 4].try_into().expect("checked by bag"))
}

fn corrupt(what: &str) -> Error {
    Error(format!("corrupt STU asset: {what}"))
}

/// The CRC-64 TankLib checksums the header with (reflected polynomial
/// `0x95AC9329AC4BC9B5`, initial value and output inverted).
const CRC64: [u64; 256] = {
    let mut table = [0; 256];
    let mut index = 0;
    while index < 256 {
        let mut crc = index as u64;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0x95AC_9329_AC4B_C9B5
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
};

pub(crate) fn crc64(bytes: &[u8]) -> u64 {
    let mut crc = 0u64;
    for &byte in bytes {
        crc = (crc >> 8) ^ CRC64[((crc ^ u64::from(byte)) & 0xFF) as usize];
    }
    !crc
}

#[cfg(test)]
#[path = "read_inline_tests.rs"]
mod inline_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc64_table_matches_tanklib() {
        assert_eq!(CRC64[1], 0x7ad8_70c8_3035_8979);
        assert_eq!(CRC64[128], 0x95ac_9329_ac4b_c9b5);
        assert_eq!(CRC64[255], 0x29b7_d047_efec_8728);
    }

    #[test]
    fn decodes_stuv1_and_rejects_truncated_headers() {
        // Empty STUv1 asset with 0 instances is valid.
        assert_eq!(read(b"DUTS\0\0\0\0").unwrap().instances.len(), 0);
        // Truncated V1 and V2 headers fail.
        assert!(read(b"DUTS\x01\0\0\0").is_err());
        assert!(read(&[0u8; 12]).is_err());

        // Synthetic STUv1 STUTargetTagInstanceData (0x64100592, size 48):
        // offset 8: m_targetTags (teStructuredDataAssetRef[]), offset 24: m_2746D7E4 (teUUID)
        let mut buf = vec![0u8; 128];
        buf[0..4].copy_from_slice(b"DUTS");
        buf[4..8].copy_from_slice(&1u32.to_le_bytes()); // instance_count = 1
        buf[8..12].copy_from_slice(&16i32.to_le_bytes()); // record[0].offset = 16
        // Instance 0 at offset 16 (size 48 -> ends at 64)
        buf[16..20].copy_from_slice(&0x6410_0592u32.to_le_bytes());
        // m_targetTags array info offset at 16 + 8 = 24 -> points to 64
        buf[24..28].copy_from_slice(&64i32.to_le_bytes());
        // m_2746D7E4 UUID at 16 + 24 = 40
        buf[40] = 0xAA;
        buf[55] = 0xBB;
        // Array info at 64: count = 1, data_offset = 80
        buf[64..72].copy_from_slice(&1i64.to_le_bytes());
        buf[72..80].copy_from_slice(&80i64.to_le_bytes());
        // Asset ref at 80: u64 padding + u64 guid
        let tag_guid = 0x0D60_0000_0000_0310u64;
        buf[88..96].copy_from_slice(&tag_guid.to_le_bytes());

        let asset = read(&buf).unwrap();
        let root = asset.root().unwrap();
        assert_eq!(root.class_name(), Some("STUTargetTagInstanceData"));
        assert_eq!(
            root.get("m_targetTags"),
            Some(&Value::Array(vec![Value::Guid(tag_guid)]))
        );
        match root.get("m_2746D7E4") {
            Some(Value::Bytes(uuid)) => {
                assert_eq!(uuid.len(), 16);
                assert_eq!(uuid[0], 0xAA);
                assert_eq!(uuid[15], 0xBB);
            }
            other => panic!("unexpected UUID value: {other:?}"),
        }
    }
}
