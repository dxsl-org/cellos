// SPDX-License-Identifier: Apache-2.0
//! Schema-driven dynamic transcoder between [`C2cDynamicValue`] and `postcard` bytes.
//!
//! Shared by `cellbox c2c` (`Value <-> C2cDynamicValue <-> postcard`) and
//! `cellos-guest-bridge` (`Varlink JSON <-> C2cDynamicValue <-> postcard`) so both
//! bridges enforce identical integer bounds, field ordering, and enum tags.

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec::Vec;

use super::{
    ContractRejectReason, FieldDescriptor, InterfaceDescriptor, ScalarType, TypeDecl, TypeRef,
    C2C_MAX_PAYLOAD_LEN,
};

/// Maximum array length accepted during dynamic schema transcoding.
pub const MAX_DYNAMIC_ARRAY_LEN: usize = 1024;
/// Maximum structural nesting depth accepted during dynamic schema transcoding.
pub const MAX_DYNAMIC_DEPTH: usize = 16;

/// Transport-neutral dynamic AST value matched against an [`InterfaceDescriptor`].
#[derive(Clone, Debug, PartialEq)]
pub enum C2cDynamicValue {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    String(String),
    Array(Vec<C2cDynamicValue>),
    Object(Vec<(String, C2cDynamicValue)>),
}

/// Errors encountered while transcoding dynamic values against a C2C schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TranscodeError {
    MissingField(&'static str),
    DuplicateField(String),
    UnknownField(String),
    UnknownType(&'static str),
    UnknownEnumVariant(String),
    UnknownErrorVariant,
    TypeMismatch(&'static str),
    IntegerOutOfRange(&'static str),
    NonFiniteFloat,
    DepthExceeded,
    OversizedCollection,
    TruncatedWire,
    TrailingWireBytes,
    InvalidWireEncoding,
}

/// Decoded dynamic outcome of a `C2cWireReply` frame.
#[derive(Clone, Debug, PartialEq)]
pub enum DynamicWireReply {
    Ok(Vec<(String, C2cDynamicValue)>),
    AppError {
        name: &'static str,
        fields: Vec<(String, C2cDynamicValue)>,
    },
    ContractRejected(ContractRejectReason),
}

fn push_varint_u64(mut val: u64, out: &mut Vec<u8>) {
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}

fn read_varint_u64(cursor: &mut &[u8], max_bytes: usize) -> Result<u64, TranscodeError> {
    let mut result = 0u64;
    let mut shift = 0u32;
    for i in 0..max_bytes {
        let Some((&byte, rest)) = cursor.split_first() else {
            return Err(TranscodeError::TruncatedWire);
        };
        *cursor = rest;
        let low = (byte & 0x7F) as u64;
        if shift == 63 && low > 1 {
            return Err(TranscodeError::InvalidWireEncoding);
        }
        result |= low << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
        if i + 1 == max_bytes {
            return Err(TranscodeError::InvalidWireEncoding);
        }
    }
    Err(TranscodeError::InvalidWireEncoding)
}

const fn zigzag_encode_i64(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

const fn zigzag_decode_i64(u: u64) -> i64 {
    ((u >> 1) as i64) ^ (-((u & 1) as i64))
}

fn as_u64_checked(
    val: &C2cDynamicValue,
    max: u64,
    label: &'static str,
) -> Result<u64, TranscodeError> {
    let raw = match *val {
        C2cDynamicValue::UInt(u) => u,
        C2cDynamicValue::Int(i) if i >= 0 => i as u64,
        C2cDynamicValue::Int(_) => return Err(TranscodeError::IntegerOutOfRange(label)),
        _ => return Err(TranscodeError::TypeMismatch(label)),
    };
    if raw > max {
        return Err(TranscodeError::IntegerOutOfRange(label));
    }
    Ok(raw)
}

fn as_i64_checked(
    val: &C2cDynamicValue,
    min: i64,
    max: i64,
    label: &'static str,
) -> Result<i64, TranscodeError> {
    let raw = match *val {
        C2cDynamicValue::Int(i) => i,
        C2cDynamicValue::UInt(u) => {
            i64::try_from(u).map_err(|_| TranscodeError::IntegerOutOfRange(label))?
        }
        _ => return Err(TranscodeError::TypeMismatch(label)),
    };
    if raw < min || raw > max {
        return Err(TranscodeError::IntegerOutOfRange(label));
    }
    Ok(raw)
}

/// Encode a field list (`MethodDescriptor::inputs` or `outputs`) from named dynamic fields into `postcard` bytes.
pub fn encode_fields_postcard(
    iface: &InterfaceDescriptor,
    schema_fields: &[FieldDescriptor],
    provided: &[(String, C2cDynamicValue)],
    out: &mut Vec<u8>,
) -> Result<(), TranscodeError> {
    encode_fields_inner(iface, schema_fields, provided, out, 0)
}

fn encode_fields_inner(
    iface: &InterfaceDescriptor,
    schema_fields: &[FieldDescriptor],
    provided: &[(String, C2cDynamicValue)],
    out: &mut Vec<u8>,
    depth: usize,
) -> Result<(), TranscodeError> {
    if depth > MAX_DYNAMIC_DEPTH {
        return Err(TranscodeError::DepthExceeded);
    }
    // Reject unknown extra fields and duplicate keys so typos or duplicate JSON keys fail closed.
    for (idx, (k, _)) in provided.iter().enumerate() {
        if !schema_fields.iter().any(|f| f.name == k.as_str()) {
            return Err(TranscodeError::UnknownField(k.clone()));
        }
        if provided[..idx].iter().any(|(prev, _)| prev == k) {
            return Err(TranscodeError::DuplicateField(k.clone()));
        }
    }
    for field in schema_fields {
        let found = provided
            .iter()
            .find(|(k, _)| k.as_str() == field.name)
            .map(|(_, v)| v);
        match (&field.ty, found) {
            (TypeRef::Optional(_), None) => out.push(0x00),
            (_, None) => return Err(TranscodeError::MissingField(field.name)),
            (ty, Some(val)) => encode_value_inner(iface, ty, val, out, depth + 1)?,
        }
    }
    if out.len() > C2C_MAX_PAYLOAD_LEN {
        return Err(TranscodeError::OversizedCollection);
    }
    Ok(())
}

fn encode_value_inner(
    iface: &InterfaceDescriptor,
    ty: &TypeRef,
    val: &C2cDynamicValue,
    out: &mut Vec<u8>,
    depth: usize,
) -> Result<(), TranscodeError> {
    if depth > MAX_DYNAMIC_DEPTH {
        return Err(TranscodeError::DepthExceeded);
    }
    match ty {
        TypeRef::Scalar(scalar) => match scalar {
            ScalarType::Bool => match val {
                C2cDynamicValue::Bool(b) => out.push(u8::from(*b)),
                _ => return Err(TranscodeError::TypeMismatch("bool")),
            },
            ScalarType::U8 => out.push(as_u64_checked(val, u8::MAX as u64, "u8")? as u8),
            ScalarType::U16 => push_varint_u64(as_u64_checked(val, u16::MAX as u64, "u16")?, out),
            ScalarType::U32 => push_varint_u64(as_u64_checked(val, u32::MAX as u64, "u32")?, out),
            ScalarType::U64 => push_varint_u64(as_u64_checked(val, u64::MAX, "u64")?, out),
            ScalarType::I8 => {
                let v = as_i64_checked(val, i8::MIN as i64, i8::MAX as i64, "i8")? as i8;
                out.push(v as u8);
            }
            ScalarType::I16 => {
                let v = as_i64_checked(val, i16::MIN as i64, i16::MAX as i64, "i16")? as i16;
                let zz = ((v << 1) ^ (v >> 15)) as u16;
                push_varint_u64(zz as u64, out);
            }
            ScalarType::I32 => {
                let v = as_i64_checked(val, i32::MIN as i64, i32::MAX as i64, "i32")? as i32;
                let zz = ((v << 1) ^ (v >> 31)) as u32;
                push_varint_u64(zz as u64, out);
            }
            ScalarType::I64 => {
                let v = as_i64_checked(val, i64::MIN, i64::MAX, "i64")?;
                push_varint_u64(zigzag_encode_i64(v), out);
            }
            ScalarType::F64 => match val {
                C2cDynamicValue::Float(f) if f.is_finite() => {
                    out.extend_from_slice(&f.to_le_bytes());
                }
                C2cDynamicValue::Float(_) => return Err(TranscodeError::NonFiniteFloat),
                C2cDynamicValue::Int(i) => out.extend_from_slice(&(*i as f64).to_le_bytes()),
                C2cDynamicValue::UInt(u) => out.extend_from_slice(&(*u as f64).to_le_bytes()),
                _ => return Err(TranscodeError::TypeMismatch("f64")),
            },
            ScalarType::String => match val {
                C2cDynamicValue::String(s) => {
                    if s.len() > C2C_MAX_PAYLOAD_LEN {
                        return Err(TranscodeError::OversizedCollection);
                    }
                    push_varint_u64(s.len() as u64, out);
                    out.extend_from_slice(s.as_bytes());
                }
                _ => return Err(TranscodeError::TypeMismatch("String")),
            },
        },
        TypeRef::Optional(inner) => match val {
            C2cDynamicValue::Null => out.push(0x00),
            other => {
                out.push(0x01);
                encode_value_inner(iface, inner, other, out, depth + 1)?;
            }
        },
        TypeRef::Array(inner) => match val {
            C2cDynamicValue::Array(items) => {
                if items.len() > MAX_DYNAMIC_ARRAY_LEN {
                    return Err(TranscodeError::OversizedCollection);
                }
                push_varint_u64(items.len() as u64, out);
                for item in items {
                    encode_value_inner(iface, inner, item, out, depth + 1)?;
                }
            }
            _ => return Err(TranscodeError::TypeMismatch("Array")),
        },
        TypeRef::Named(type_name) => {
            let decl = iface
                .find_type(type_name)
                .ok_or(TranscodeError::UnknownType(type_name))?;
            match decl {
                TypeDecl::Struct { fields, .. } => match val {
                    C2cDynamicValue::Object(obj) => {
                        encode_fields_inner(iface, fields, obj, out, depth + 1)?;
                    }
                    _ => return Err(TranscodeError::TypeMismatch(type_name)),
                },
                TypeDecl::Enum { variants, .. } => match val {
                    C2cDynamicValue::String(vname) => {
                        let idx = variants
                            .iter()
                            .position(|v| *v == vname.as_str())
                            .ok_or_else(|| TranscodeError::UnknownEnumVariant(vname.clone()))?;
                        push_varint_u64(idx as u64, out);
                    }
                    _ => return Err(TranscodeError::TypeMismatch(type_name)),
                },
            }
        }
    }
    Ok(())
}

/// Decode `postcard` bytes matching `schema_fields` into named dynamic fields, requiring exact consumption.
pub fn decode_fields_postcard(
    iface: &InterfaceDescriptor,
    schema_fields: &[FieldDescriptor],
    bytes: &[u8],
) -> Result<Vec<(String, C2cDynamicValue)>, TranscodeError> {
    let mut cursor = bytes;
    let out = decode_fields_cursor(iface, schema_fields, &mut cursor, 0)?;
    if !cursor.is_empty() {
        return Err(TranscodeError::TrailingWireBytes);
    }
    Ok(out)
}

/// Advance `cursor` across one struct's `schema_fields`.
pub fn decode_fields_cursor(
    iface: &InterfaceDescriptor,
    schema_fields: &[FieldDescriptor],
    cursor: &mut &[u8],
    depth: usize,
) -> Result<Vec<(String, C2cDynamicValue)>, TranscodeError> {
    if depth > MAX_DYNAMIC_DEPTH {
        return Err(TranscodeError::DepthExceeded);
    }
    let mut fields = Vec::with_capacity(schema_fields.len());
    for field in schema_fields {
        let v = decode_value_cursor(iface, &field.ty, cursor, depth + 1)?;
        fields.push((String::from(field.name), v));
    }
    Ok(fields)
}

fn decode_value_cursor(
    iface: &InterfaceDescriptor,
    ty: &TypeRef,
    cursor: &mut &[u8],
    depth: usize,
) -> Result<C2cDynamicValue, TranscodeError> {
    if depth > MAX_DYNAMIC_DEPTH {
        return Err(TranscodeError::DepthExceeded);
    }
    match ty {
        TypeRef::Scalar(scalar) => match scalar {
            ScalarType::Bool => {
                let (&b, rest) = cursor.split_first().ok_or(TranscodeError::TruncatedWire)?;
                *cursor = rest;
                match b {
                    0 => Ok(C2cDynamicValue::Bool(false)),
                    1 => Ok(C2cDynamicValue::Bool(true)),
                    _ => Err(TranscodeError::InvalidWireEncoding),
                }
            }
            ScalarType::U8 => {
                let (&b, rest) = cursor.split_first().ok_or(TranscodeError::TruncatedWire)?;
                *cursor = rest;
                Ok(C2cDynamicValue::UInt(b as u64))
            }
            ScalarType::U16 => {
                let v = read_varint_u64(cursor, 3)?;
                if v > u16::MAX as u64 {
                    return Err(TranscodeError::InvalidWireEncoding);
                }
                Ok(C2cDynamicValue::UInt(v))
            }
            ScalarType::U32 => {
                let v = read_varint_u64(cursor, 5)?;
                if v > u32::MAX as u64 {
                    return Err(TranscodeError::InvalidWireEncoding);
                }
                Ok(C2cDynamicValue::UInt(v))
            }
            ScalarType::U64 => Ok(C2cDynamicValue::UInt(read_varint_u64(cursor, 10)?)),
            ScalarType::I8 => {
                let (&b, rest) = cursor.split_first().ok_or(TranscodeError::TruncatedWire)?;
                *cursor = rest;
                Ok(C2cDynamicValue::Int((b as i8) as i64))
            }
            ScalarType::I16 => {
                let raw = read_varint_u64(cursor, 3)?;
                if raw > u16::MAX as u64 {
                    return Err(TranscodeError::InvalidWireEncoding);
                }
                Ok(C2cDynamicValue::Int(zigzag_decode_i64(raw)))
            }
            ScalarType::I32 => {
                let raw = read_varint_u64(cursor, 5)?;
                if raw > u32::MAX as u64 {
                    return Err(TranscodeError::InvalidWireEncoding);
                }
                Ok(C2cDynamicValue::Int(zigzag_decode_i64(raw)))
            }
            ScalarType::I64 => {
                let raw = read_varint_u64(cursor, 10)?;
                Ok(C2cDynamicValue::Int(zigzag_decode_i64(raw)))
            }
            ScalarType::F64 => {
                if cursor.len() < 8 {
                    return Err(TranscodeError::TruncatedWire);
                }
                let mut bytes = [0u8; 8];
                bytes.copy_from_slice(&cursor[..8]);
                *cursor = &cursor[8..];
                let f = f64::from_le_bytes(bytes);
                if !f.is_finite() {
                    return Err(TranscodeError::NonFiniteFloat);
                }
                Ok(C2cDynamicValue::Float(f))
            }
            ScalarType::String => {
                let len = read_varint_u64(cursor, 5)? as usize;
                if len > C2C_MAX_PAYLOAD_LEN || cursor.len() < len {
                    return Err(TranscodeError::TruncatedWire);
                }
                let s = core::str::from_utf8(&cursor[..len])
                    .map_err(|_| TranscodeError::InvalidWireEncoding)?;
                *cursor = &cursor[len..];
                Ok(C2cDynamicValue::String(String::from(s)))
            }
        },
        TypeRef::Optional(inner) => {
            let (&tag, rest) = cursor.split_first().ok_or(TranscodeError::TruncatedWire)?;
            *cursor = rest;
            match tag {
                0 => Ok(C2cDynamicValue::Null),
                1 => decode_value_cursor(iface, inner, cursor, depth + 1),
                _ => Err(TranscodeError::InvalidWireEncoding),
            }
        }
        TypeRef::Array(inner) => {
            let count = read_varint_u64(cursor, 5)? as usize;
            if count > MAX_DYNAMIC_ARRAY_LEN {
                return Err(TranscodeError::OversizedCollection);
            }
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(decode_value_cursor(iface, inner, cursor, depth + 1)?);
            }
            Ok(C2cDynamicValue::Array(items))
        }
        TypeRef::Named(type_name) => {
            let decl = iface
                .find_type(type_name)
                .ok_or(TranscodeError::UnknownType(type_name))?;
            match decl {
                TypeDecl::Struct { fields, .. } => {
                    let obj = decode_fields_cursor(iface, fields, cursor, depth + 1)?;
                    Ok(C2cDynamicValue::Object(obj))
                }
                TypeDecl::Enum { variants, .. } => {
                    let idx = read_varint_u64(cursor, 5)? as usize;
                    let vname = variants
                        .get(idx)
                        .copied()
                        .ok_or(TranscodeError::InvalidWireEncoding)?;
                    Ok(C2cDynamicValue::String(String::from(vname)))
                }
            }
        }
    }
}

fn decode_reject_reason(code: u64) -> Result<ContractRejectReason, TranscodeError> {
    match code {
        0 => Ok(ContractRejectReason::MalformedHeader),
        1 => Ok(ContractRejectReason::SchemaMismatch),
        2 => Ok(ContractRejectReason::UnknownExport),
        3 => Ok(ContractRejectReason::GuestProxyDenied),
        4 => Ok(ContractRejectReason::InvalidArgs),
        5 => Ok(ContractRejectReason::Busy),
        6 => Ok(ContractRejectReason::UnsupportedMode),
        _ => Err(TranscodeError::InvalidWireEncoding),
    }
}

/// Decode a unary `C2cWireReply<MethodOut, InterfaceError>` dynamically from `bytes`.
pub fn decode_unary_wire_reply(
    iface: &InterfaceDescriptor,
    output_fields: &[FieldDescriptor],
    bytes: &[u8],
) -> Result<DynamicWireReply, TranscodeError> {
    let mut cursor = bytes;
    let arm = read_varint_u64(&mut cursor, 2)?;
    let reply = match arm {
        0 => {
            let fields = decode_fields_cursor(iface, output_fields, &mut cursor, 0)?;
            DynamicWireReply::Ok(fields)
        }
        1 => {
            let err_idx = read_varint_u64(&mut cursor, 3)? as usize;
            let err_desc = iface
                .errors
                .get(err_idx)
                .ok_or(TranscodeError::UnknownErrorVariant)?;
            let fields = decode_fields_cursor(iface, err_desc.fields, &mut cursor, 0)?;
            DynamicWireReply::AppError {
                name: err_desc.name,
                fields,
            }
        }
        2 => {
            let code = read_varint_u64(&mut cursor, 2)?;
            DynamicWireReply::ContractRejected(decode_reject_reason(code)?)
        }
        _ => return Err(TranscodeError::InvalidWireEncoding),
    };
    if !cursor.is_empty() {
        return Err(TranscodeError::TrailingWireBytes);
    }
    Ok(reply)
}

/// Decode a `C2cWireReply<StreamChunk<MethodOut, InterfaceError>, InterfaceError>` dynamically.
pub fn decode_stream_wire_reply(
    iface: &InterfaceDescriptor,
    item_fields: &[FieldDescriptor],
    bytes: &[u8],
) -> Result<DynamicStreamReply, TranscodeError> {
    let mut cursor = bytes;
    let arm = read_varint_u64(&mut cursor, 2)?;
    let out = match arm {
        0 => {
            let stream_id = read_varint_u64(&mut cursor, 10)?;
            let seq_u = read_varint_u64(&mut cursor, 5)?;
            if seq_u > u32::MAX as u64 {
                return Err(TranscodeError::InvalidWireEncoding);
            }
            let item_count = read_varint_u64(&mut cursor, 5)? as usize;
            if item_count > MAX_DYNAMIC_ARRAY_LEN {
                return Err(TranscodeError::OversizedCollection);
            }
            let mut items = Vec::with_capacity(item_count);
            for _ in 0..item_count {
                items.push(decode_fields_cursor(iface, item_fields, &mut cursor, 0)?);
            }
            let tail_arm = read_varint_u64(&mut cursor, 2)?;
            let tail = match tail_arm {
                0 => DynamicStreamTail::Continues,
                1 => DynamicStreamTail::Done,
                2 => {
                    let err_idx = read_varint_u64(&mut cursor, 3)? as usize;
                    let err_desc = iface
                        .errors
                        .get(err_idx)
                        .ok_or(TranscodeError::UnknownErrorVariant)?;
                    let fields = decode_fields_cursor(iface, err_desc.fields, &mut cursor, 0)?;
                    DynamicStreamTail::AppErr {
                        name: err_desc.name,
                        fields,
                    }
                }
                3 => {
                    let serr_code = read_varint_u64(&mut cursor, 2)?;
                    let serr_u8 =
                        u8::try_from(serr_code).map_err(|_| TranscodeError::InvalidWireEncoding)?;
                    if serr_u8 > 4 {
                        return Err(TranscodeError::InvalidWireEncoding);
                    }
                    DynamicStreamTail::StreamErr(serr_u8)
                }
                _ => return Err(TranscodeError::InvalidWireEncoding),
            };
            DynamicStreamReply::Chunk {
                stream_id,
                seq: seq_u as u32,
                items,
                tail,
            }
        }
        1 => {
            let err_idx = read_varint_u64(&mut cursor, 3)? as usize;
            let err_desc = iface
                .errors
                .get(err_idx)
                .ok_or(TranscodeError::UnknownErrorVariant)?;
            let fields = decode_fields_cursor(iface, err_desc.fields, &mut cursor, 0)?;
            DynamicStreamReply::Chunk {
                stream_id: 0,
                seq: 0,
                items: Vec::new(),
                tail: DynamicStreamTail::AppErr {
                    name: err_desc.name,
                    fields,
                },
            }
        }
        2 => {
            let code = read_varint_u64(&mut cursor, 2)?;
            DynamicStreamReply::ContractRejected(decode_reject_reason(code)?)
        }
        _ => return Err(TranscodeError::InvalidWireEncoding),
    };
    if !cursor.is_empty() {
        return Err(TranscodeError::TrailingWireBytes);
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq)]
pub enum DynamicStreamTail {
    Continues,
    Done,
    AppErr {
        name: &'static str,
        fields: Vec<(String, C2cDynamicValue)>,
    },
    StreamErr(u8),
}

#[derive(Clone, Debug, PartialEq)]
pub enum DynamicStreamReply {
    Chunk {
        stream_id: u64,
        seq: u32,
        items: Vec<Vec<(String, C2cDynamicValue)>>,
        tail: DynamicStreamTail,
    },
    ContractRejected(ContractRejectReason),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::c2c_diag::{self, DiagError, EchoMeta, EchoOut, StreamSeqIn};
    use crate::c2c_schema::C2cWireReply;

    #[test]
    fn dynamic_transcoder_matches_serde_postcard_byte_for_byte() {
        let method = c2c_diag::DESCRIPTOR
            .find_method_by_name("StreamSeq")
            .unwrap();
        let dyn_args = alloc::vec![
            (String::from("count"), C2cDynamicValue::UInt(5)),
            (
                String::from("prefix"),
                C2cDynamicValue::String(String::from("item")),
            ),
            (String::from("fail_at"), C2cDynamicValue::UInt(3)),
        ];
        let mut dyn_bytes = Vec::new();
        encode_fields_postcard(
            &c2c_diag::DESCRIPTOR,
            method.inputs,
            &dyn_args,
            &mut dyn_bytes,
        )
        .expect("dynamic encode");

        let typed: StreamSeqIn = postcard::from_bytes(&dyn_bytes).expect("serde decode");
        assert_eq!(
            typed,
            StreamSeqIn {
                count: 5,
                prefix: String::from("item"),
                fail_at: Some(3),
            }
        );

        // Reply Ok + AppError roundtrip
        let echo_method = c2c_diag::DESCRIPTOR.find_method_by_name("Echo").unwrap();
        let ok_rep: C2cWireReply<EchoOut, DiagError> = C2cWireReply::Ok(EchoOut {
            echoed: String::from("hihi"),
            meta: EchoMeta {
                repeats: 2,
                byte_len: 4,
            },
        });
        let mut buf = [0u8; 128];
        let raw_ok = postcard::to_slice(&ok_rep, &mut buf).unwrap();
        let decoded_ok =
            decode_unary_wire_reply(&c2c_diag::DESCRIPTOR, echo_method.outputs, raw_ok).unwrap();
        assert!(matches!(decoded_ok, DynamicWireReply::Ok(_)));

        let err_rep: C2cWireReply<EchoOut, DiagError> =
            C2cWireReply::AppError(DiagError::LimitExceeded {
                requested: 100,
                max_allowed: 64,
            });
        let raw_err = postcard::to_slice(&err_rep, &mut buf).unwrap();
        let decoded_err =
            decode_unary_wire_reply(&c2c_diag::DESCRIPTOR, echo_method.outputs, raw_err).unwrap();
        assert_eq!(
            decoded_err,
            DynamicWireReply::AppError {
                name: "LimitExceeded",
                fields: alloc::vec![
                    (String::from("requested"), C2cDynamicValue::UInt(100)),
                    (String::from("max_allowed"), C2cDynamicValue::UInt(64)),
                ],
            }
        );

        // Low: duplicate field keys must fail closed rather than silently taking the first value.
        let dup_args = alloc::vec![
            (String::from("count"), C2cDynamicValue::UInt(1)),
            (String::from("count"), C2cDynamicValue::UInt(9)),
            (
                String::from("prefix"),
                C2cDynamicValue::String(String::from("p")),
            ),
        ];
        let mut scratch = Vec::new();
        assert_eq!(
            encode_fields_postcard(
                &c2c_diag::DESCRIPTOR,
                method.inputs,
                &dup_args,
                &mut scratch
            ),
            Err(TranscodeError::DuplicateField(String::from("count")))
        );

        // Low: out-of-range StreamErr discriminant (e.g. 256 -> would have truncated to 0 as u8)
        // must fail closed with InvalidWireEncoding.
        // Ok(arm=0), stream_id=1, seq=0, items=0, tail_arm=3 (StreamErr), serr_code=256 (0x80, 0x02)
        let bad_serr_wire = [0x00u8, 0x01, 0x00, 0x00, 0x03, 0x80, 0x02];
        assert_eq!(
            decode_stream_wire_reply(&c2c_diag::DESCRIPTOR, method.outputs, &bad_serr_wire),
            Err(TranscodeError::InvalidWireEncoding)
        );
        // Symmetric NaN/Inf rejection on both encode and decode for f64 fields.
        let f64_fields = [FieldDescriptor {
            name: "val",
            ty: TypeRef::Scalar(ScalarType::F64),
        }];
        let mut fbuf = Vec::new();
        assert_eq!(
            encode_fields_postcard(
                &c2c_diag::DESCRIPTOR,
                &f64_fields,
                &[(String::from("val"), C2cDynamicValue::Float(f64::NAN))],
                &mut fbuf
            ),
            Err(TranscodeError::NonFiniteFloat)
        );
        assert_eq!(
            decode_fields_postcard(
                &c2c_diag::DESCRIPTOR,
                &f64_fields,
                &f64::NAN.to_le_bytes()
            ),
            Err(TranscodeError::NonFiniteFloat)
        );
        assert_eq!(
            decode_fields_postcard(
                &c2c_diag::DESCRIPTOR,
                &f64_fields,
                &f64::INFINITY.to_le_bytes()
            ),
            Err(TranscodeError::NonFiniteFloat)
        );
    }
}
