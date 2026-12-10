//! Pure-Rust Overwatch 1.74.0.0.104319 structured data (STUv2) reader.
//!
//! An STUv2 asset has a 36-byte header of three tables (instances, inline array
//! types, field bags) and the sizes and offsets of two buffers: `data`, where
//! each instance is a field bag index followed by its fields, and `dyn`, which
//! holds arrays, strings and hash maps.
//!
//! Ported from OWLib/TankLib (`7afe5f52`, MIT) and `imunproductive/lucy` (`9e86d7b0`, MIT).

#![forbid(unsafe_code)]

#[allow(dead_code)]
// the table/value primitives; `visit_instance` and `charge_value` are exercised only by tests
mod bounded;
mod read;
pub mod types;

use std::fmt;

pub use read::read;
pub use types::{Kind, Types};

/// Cumulative decode allowances for [`read_bounded`].
///
/// These bound total work and allocation, not live heap usage: every
/// traversal, clone and reservation is charged before it happens, and a
/// rejected charge still counts the work already performed.
#[derive(Clone, Copy, Debug)]
pub struct BudgetLimits {
    /// Total decoded payload bytes a decode may allocate.
    pub memory: usize,
    /// Total decoded elements: array entries, object fields, map entries.
    pub elements: usize,
    /// Total cursor operations: reads, table and bag walks, lookups.
    pub operations: usize,
    /// Maximum nesting depth of inline objects and arrays.
    pub depth: usize,
}

/// Decode an STUv2 asset under explicit cumulative budgets. Unlike [`read`],
/// rejects STUv1 (`DUTS`/`STUD`) and validates every table, span and
/// reference before allocating from untrusted counts. Supported, well-formed
/// V2 inputs are intended to match `read`; malformed or unsupported layouts
/// can instead be rejected, including dangling references that `read` maps to
/// null and map references with nonzero high bits.
pub fn read_bounded(bytes: &[u8], limits: BudgetLimits) -> Result<Asset, Error> {
    match bounded::decode_bounded(bytes, limits) {
        Ok(asset) => Ok(asset),
        Err(bounded::BoundError::Malformed) => Err(Error("corrupt STUv2 asset".into())),
        Err(bounded::BoundError::Limit) => Err(Error("STUv2 decode budget exceeded".into())),
        Err(bounded::BoundError::Unsupported) => Err(Error("unsupported STUv2 feature".into())),
    }
}

/// A decoded asset: its instances by index, `None` where the class is unknown.
#[derive(Debug)]
pub struct Asset {
    pub instances: Vec<Option<Object>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    /// The class hash.
    pub class: u32,
    /// Field hash and value: the fields the asset stores, in its order,
    /// then the type table's defaults of the fields it leaves out.
    pub fields: Vec<(u32, Value)>,
    /// How many of `fields` the asset stores (the first ones).
    pub stored: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Int(i64),
    UInt(u64),
    Float(f64),
    String(String),
    /// An asset reference; 0 is none.
    Guid(u64),
    Floats(Vec<f32>),
    Bytes(Vec<u8>),
    /// An index into [`Asset::instances`].
    Instance(usize),
    Object(Object),
    Array(Vec<Value>),
    /// A hash map: each key and the instance it names, if any.
    Map(Vec<(u64, Option<usize>)>),
}

#[derive(Debug)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl Object {
    /// An object whose fields are all stored.
    pub fn new(class: u32, fields: Vec<(u32, Value)>) -> Self {
        let stored = fields.len();
        Self {
            class,
            fields,
            stored,
        }
    }

    /// A field the asset stores, by hash (`None` when left at its default).
    pub fn stored(&self, hash: u32) -> Option<&Value> {
        self.fields[..self.stored]
            .iter()
            .find(|(field, _)| *field == hash)
            .map(|(_, value)| value)
    }

    /// A field by name, through the type table.
    pub fn get(&self, name: &str) -> Option<&Value> {
        let hash = Types::get().field_named(self.class, name)?.hash;
        self.fields
            .iter()
            .find(|(field, _)| *field == hash)
            .map(|(_, value)| value)
    }

    pub fn class_name(&self) -> Option<&'static str> {
        Types::get().class(self.class).map(|class| class.name)
    }

    /// Whether this object's class is `ancestor` or derives from it.
    pub fn is_a(&self, ancestor: u32) -> bool {
        Types::get().is_a(self.class, ancestor)
    }

    /// A GUID field by name, returning `0` when absent or not a GUID.
    pub fn guid(&self, name: &str) -> u64 {
        match self.get(name) {
            Some(Value::Guid(guid)) => *guid,
            _ => 0,
        }
    }

    /// A GUID or unsigned integer field by name, returning `0` when absent.
    pub fn u64_or_guid(&self, name: &str) -> u64 {
        match self.get(name) {
            Some(Value::Guid(v) | Value::UInt(v)) => *v,
            Some(Value::Int(v)) => u64::try_from(*v).unwrap_or(0),
            _ => 0,
        }
    }

    /// A 3-float vector field (`teVec3`, `teVec3A`, `teColorRGB`).
    pub fn vec3(&self, name: &str) -> Option<[f32; 3]> {
        match self.get(name) {
            Some(Value::Floats(values)) if values.len() >= 3 => {
                Some([values[0], values[1], values[2]])
            }
            _ => None,
        }
    }

    /// A 4-float quaternion/vector field (`teQuat`, `teVec4`, `teColorRGBA`).
    pub fn quat(&self, name: &str) -> Option<[f32; 4]> {
        match self.get(name) {
            Some(Value::Floats(values)) if values.len() >= 4 => {
                Some([values[0], values[1], values[2], values[3]])
            }
            _ => None,
        }
    }

    /// An integer field by name as `i64`.
    pub fn i64(&self, name: &str) -> Option<i64> {
        match self.get(name) {
            Some(Value::Int(value)) => Some(*value),
            Some(Value::UInt(value)) => i64::try_from(*value).ok(),
            _ => None,
        }
    }

    /// An integer field by name as `u64`.
    pub fn u64(&self, name: &str) -> Option<u64> {
        match self.get(name) {
            Some(Value::UInt(value)) => Some(*value),
            Some(Value::Int(value)) => u64::try_from(*value).ok(),
            _ => None,
        }
    }

    /// A float field by name as `f32`.
    pub fn f32(&self, name: &str) -> Option<f32> {
        match self.get(name) {
            Some(Value::Float(value)) => Some(*value as f32),
            _ => None,
        }
    }

    /// A string field by name.
    pub fn str(&self, name: &str) -> Option<&str> {
        match self.get(name) {
            Some(Value::String(value)) => Some(value.as_str()),
            _ => None,
        }
    }
}

impl Asset {
    /// The first instance, which DataTool treats as the asset's root.
    pub fn root(&self) -> Option<&Object> {
        self.instances.first()?.as_ref()
    }

    /// The first instance whose class is `class` or derives from it (TankLib's `GetInstance<T>()`).
    pub fn instance(&self, class: u32) -> Option<&Object> {
        self.instances_of(class).next()
    }

    /// Every instance whose class is `class` or derives from it (TankLib's `GetInstances<T>()`).
    pub fn instances_of(&self, class: u32) -> impl Iterator<Item = &Object> {
        let types = Types::get();
        self.instances
            .iter()
            .filter_map(Option::as_ref)
            .filter(move |object| types.is_a(object.class, class))
    }

    /// The instance a value refers to.
    pub fn resolve<'a>(&'a self, value: &'a Value) -> Option<&'a Object> {
        match value {
            Value::Instance(index) => self.instances.get(*index)?.as_ref(),
            Value::Object(object) => Some(object),
            _ => None,
        }
    }
}
