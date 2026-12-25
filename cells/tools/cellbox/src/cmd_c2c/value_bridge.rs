// SPDX-License-Identifier: Apache-2.0
//! Bidirectional schema-checked conversion between Cellbox typed [`Value`]
//! and `wire::c2c_schema::C2cDynamicValue`, plus terminal control-character stripping.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use text_engine::pipeline::{decode_json, Value};
use wire::c2c_schema::{
    C2cDynamicValue, FieldDescriptor, InterfaceDescriptor, ScalarType, TypeDecl, TypeRef,
};

/// Strip untrusted terminal control characters (`0x00..=0x1F` except `\t`/`\n`,
/// plus `0x7F` DEL and `\x1b` ESC) so remote/peer strings cannot poison terminals.
pub fn sanitize_terminal_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let code = ch as u32;
        let is_ctrl = (code <= 0x1F && ch != '\t' && ch != '\n')
            || code == 0x7F
            || (0x80..=0x9F).contains(&code);
        if !is_ctrl {
            out.push(ch);
        }
    }
    out
}

/// Convert a Cellbox [`Value`] into a `C2cDynamicValue`.
pub fn value_to_dynamic(val: &Value) -> Result<C2cDynamicValue, String> {
    match val {
        Value::Null => Ok(C2cDynamicValue::Null),
        Value::Bool(b) => Ok(C2cDynamicValue::Bool(*b)),
        Value::Int(i) => Ok(C2cDynamicValue::Int(*i)),
        Value::UInt(u) => Ok(C2cDynamicValue::UInt(*u)),
        Value::Float(f) if f.is_finite() => Ok(C2cDynamicValue::Float(*f)),
        Value::Float(_) => Err(String::from("non-finite float is not permitted")),
        Value::String(s) => Ok(C2cDynamicValue::String(s.clone())),
        Value::Bytes(bytes) | Value::Path(bytes) => Ok(C2cDynamicValue::Array(
            bytes
                .iter()
                .map(|b| C2cDynamicValue::UInt(*b as u64))
                .collect(),
        )),
        Value::Timestamp(t) | Value::Duration(t) => Ok(C2cDynamicValue::Int(*t)),
        Value::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(value_to_dynamic(item)?);
            }
            Ok(C2cDynamicValue::Array(out))
        }
        Value::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (k, v) in fields {
                out.push((k.clone(), value_to_dynamic(v)?));
            }
            Ok(C2cDynamicValue::Object(out))
        }
    }
}

/// Convert decoded `C2cDynamicValue` fields into a sanitized Cellbox [`Value::Record`].
pub fn dynamic_fields_to_record(fields: Vec<(String, C2cDynamicValue)>) -> Value {
    Value::Record(
        fields
            .into_iter()
            .map(|(k, v)| (sanitize_terminal_text(&k), dynamic_to_value(v)))
            .collect(),
    )
}

pub fn dynamic_to_value(val: C2cDynamicValue) -> Value {
    match val {
        C2cDynamicValue::Null => Value::Null,
        C2cDynamicValue::Bool(b) => Value::Bool(b),
        C2cDynamicValue::Int(i) => Value::Int(i),
        C2cDynamicValue::UInt(u) => {
            if let Ok(i) = i64::try_from(u) {
                Value::Int(i)
            } else {
                Value::UInt(u)
            }
        }
        C2cDynamicValue::Float(f) => {
            if f.is_finite() {
                Value::Float(f)
            } else {
                Value::Null
            }
        }
        C2cDynamicValue::String(s) => Value::String(sanitize_terminal_text(&s)),
        C2cDynamicValue::Array(items) => {
            Value::List(items.into_iter().map(dynamic_to_value).collect())
        }
        C2cDynamicValue::Object(fields) => dynamic_fields_to_record(fields),
    }
}

/// Parse CLI `KEY=VAL...` or `--json JSON` operands against `schema_fields`.
pub fn parse_cli_arguments(
    iface: &InterfaceDescriptor,
    schema_fields: &[FieldDescriptor],
    json_arg: Option<&str>,
    kv_args: &[&str],
) -> Result<Vec<(String, C2cDynamicValue)>, String> {
    if let Some(raw_json) = json_arg {
        if !kv_args.is_empty() {
            return Err(String::from("cannot combine --json with KEY=VAL operands"));
        }
        let parsed =
            decode_json(raw_json.as_bytes()).map_err(|e| format!("invalid --json payload: {e}"))?;
        let Value::Record(fields) = parsed else {
            return Err(String::from("--json payload must be a JSON object"));
        };
        let mut out = Vec::with_capacity(fields.len());
        for (k, v) in &fields {
            if out
                .iter()
                .any(|(existing, _): &(String, C2cDynamicValue)| existing == k)
            {
                return Err(format!("duplicate JSON argument '{k}'"));
            }
            out.push((k.clone(), value_to_dynamic(v)?));
        }
        return Ok(out);
    }

    let mut out: Vec<(String, C2cDynamicValue)> = Vec::with_capacity(kv_args.len());
    for pair in kv_args {
        let Some((key, raw_val)) = pair.split_once('=') else {
            return Err(format!("expected KEY=VAL operand, got '{pair}'"));
        };
        if out.iter().any(|(existing, _)| existing == key) {
            return Err(format!("duplicate argument '{key}'"));
        }
        let Some(field) = schema_fields.iter().find(|f| f.name == key) else {
            return Err(format!("unknown parameter '{key}'"));
        };
        let coerced = coerce_cli_token(iface, &field.ty, raw_val)?;
        out.push((String::from(key), coerced));
    }
    Ok(out)
}

fn coerce_cli_token(
    iface: &InterfaceDescriptor,
    ty: &TypeRef,
    raw: &str,
) -> Result<C2cDynamicValue, String> {
    match ty {
        TypeRef::Optional(inner) => {
            if raw == "null" || raw == "none" {
                Ok(C2cDynamicValue::Null)
            } else {
                coerce_cli_token(iface, inner, raw)
            }
        }
        TypeRef::Scalar(scalar) => match scalar {
            ScalarType::Bool => match raw {
                "true" | "1" => Ok(C2cDynamicValue::Bool(true)),
                "false" | "0" => Ok(C2cDynamicValue::Bool(false)),
                _ => Err(format!("expected bool (true|false), got '{raw}'")),
            },
            ScalarType::U8 | ScalarType::U16 | ScalarType::U32 | ScalarType::U64 => raw
                .parse::<u64>()
                .map(C2cDynamicValue::UInt)
                .map_err(|_| format!("expected unsigned integer, got '{raw}'")),
            ScalarType::I8 | ScalarType::I16 | ScalarType::I32 | ScalarType::I64 => raw
                .parse::<i64>()
                .map(C2cDynamicValue::Int)
                .map_err(|_| format!("expected integer, got '{raw}'")),
            ScalarType::F64 => {
                let f = raw
                    .parse::<f64>()
                    .map_err(|_| format!("expected float, got '{raw}'"))?;
                if !f.is_finite() {
                    return Err(String::from("non-finite float"));
                }
                Ok(C2cDynamicValue::Float(f))
            }
            ScalarType::String => Ok(C2cDynamicValue::String(String::from(raw))),
        },
        TypeRef::Array(_) | TypeRef::Named(_) => {
            if let TypeRef::Named(tname) = ty {
                if let Some(TypeDecl::Enum { variants, .. }) = iface.find_type(tname) {
                    if variants.contains(&raw) {
                        return Ok(C2cDynamicValue::String(String::from(raw)));
                    }
                    return Err(format!("unknown {tname} variant '{raw}'"));
                }
            }
            let parsed = decode_json(raw.as_bytes())
                .map_err(|e| format!("expected JSON literal for structured argument: {e}"))?;
            value_to_dynamic(&parsed)
        }
    }
}

/// Strictly validate and sanitize an untrusted remote JSON [`Value`] against `schema_fields`.
///
/// Enforces exact field names/types by round-tripping through `encode_fields_postcard`
/// and `decode_fields_postcard` so remote SSH replies can never smuggle unvalidated fields
/// or out-of-range integers into a local typed pipeline.
pub fn validate_and_sanitize_remote_row(
    iface: &InterfaceDescriptor,
    schema_fields: &[FieldDescriptor],
    row_val: &Value,
) -> Result<Value, String> {
    let Value::Record(fields) = row_val else {
        return Err(String::from("remote row is not a record"));
    };
    let mut dyn_fields = Vec::with_capacity(fields.len());
    for (k, v) in fields {
        dyn_fields.push((k.clone(), value_to_dynamic(v)?));
    }
    let mut postcard_scratch = Vec::new();
    wire::c2c_schema::encode_fields_postcard(
        iface,
        schema_fields,
        &dyn_fields,
        &mut postcard_scratch,
    )
    .map_err(|e| format!("remote row schema mismatch: {e:?}"))?;
    let verified =
        wire::c2c_schema::decode_fields_postcard(iface, schema_fields, &postcard_scratch)
            .map_err(|e| format!("remote row decode mismatch: {e:?}"))?;
    Ok(dynamic_fields_to_record(verified))
}
