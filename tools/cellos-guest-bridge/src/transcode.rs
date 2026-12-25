// SPDX-License-Identifier: Apache-2.0
//! Schema-driven Varlink JSON <-> `C2cDynamicValue` <-> `postcard` / `C2CB` v1 bridge.

#![forbid(unsafe_code)]

use wire::c2c_guest_bridge::{C2cbFrame, C2cbKind, C2CB_FLAG_CONTINUES, C2CB_FLAG_UPGRADED};
use wire::c2c_schema::{
    decode_stream_wire_reply, decode_unary_wire_reply, encode_fields_postcard, C2cDynamicValue,
    C2cMethodHeader, CallMode, ContractRejectReason, DynamicStreamReply, DynamicStreamTail,
    DynamicWireReply, InterfaceDescriptor, MethodDescriptor, TranscodeError, C2C_HEADER_LEN,
};

use crate::varlink::{
    JsonValue, VarlinkReply, VarlinkRequest, ERR_C2C_REFUSED, ERR_C2C_UNCERTAIN,
    ERR_IFACE_NOT_FOUND, ERR_INVALID_PARAM, ERR_METHOD_NOT_FOUND,
};

/// Convert a Varlink [`JsonValue`] into a transport-neutral [`C2cDynamicValue`].
pub fn json_to_dynamic(val: &JsonValue) -> C2cDynamicValue {
    match val {
        JsonValue::Null => C2cDynamicValue::Null,
        JsonValue::Bool(b) => C2cDynamicValue::Bool(*b),
        JsonValue::Int(i) => C2cDynamicValue::Int(*i),
        JsonValue::Float(f) => C2cDynamicValue::Float(*f),
        JsonValue::String(s) => C2cDynamicValue::String(s.clone()),
        JsonValue::Array(items) => {
            C2cDynamicValue::Array(items.iter().map(json_to_dynamic).collect())
        }
        JsonValue::Object(fields) => C2cDynamicValue::Object(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), json_to_dynamic(v)))
                .collect(),
        ),
    }
}

/// Convert a [`C2cDynamicValue`] into a Varlink [`JsonValue`].
///
/// Varlink integers are signed 64-bit (`i64`); values exceeding `i64::MAX`
/// saturate or fail closed if out of Varlink range.
pub fn dynamic_to_json(val: &C2cDynamicValue) -> Result<JsonValue, &'static str> {
    match val {
        C2cDynamicValue::Null => Ok(JsonValue::Null),
        C2cDynamicValue::Bool(b) => Ok(JsonValue::Bool(*b)),
        C2cDynamicValue::Int(i) => Ok(JsonValue::Int(*i)),
        C2cDynamicValue::UInt(u) => {
            let signed = i64::try_from(*u).map_err(|_| "u64 value exceeds Varlink i64 range")?;
            Ok(JsonValue::Int(signed))
        }
        C2cDynamicValue::Float(f) => {
            if !f.is_finite() {
                return Err("non-finite float");
            }
            Ok(JsonValue::Float(*f))
        }
        C2cDynamicValue::String(s) => Ok(JsonValue::String(s.clone())),
        C2cDynamicValue::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(dynamic_to_json(item)?);
            }
            Ok(JsonValue::Array(out))
        }
        C2cDynamicValue::Object(fields) => Ok(JsonValue::Object(dynamic_fields_to_json(fields)?)),
    }
}

pub fn dynamic_fields_to_json(
    fields: &[(String, C2cDynamicValue)],
) -> Result<Vec<(String, JsonValue)>, &'static str> {
    let mut out = Vec::with_capacity(fields.len());
    for (k, v) in fields {
        out.push((k.clone(), dynamic_to_json(v)?));
    }
    Ok(out)
}

fn invalid_param_reply(param: impl Into<String>) -> VarlinkReply {
    VarlinkReply::err(
        ERR_INVALID_PARAM,
        vec![("parameter".to_string(), JsonValue::String(param.into()))],
    )
}

fn map_transcode_err(err: TranscodeError) -> VarlinkReply {
    match err {
        TranscodeError::MissingField(f) => invalid_param_reply(f),
        TranscodeError::DuplicateField(f) => invalid_param_reply(f),
        TranscodeError::UnknownField(f) => invalid_param_reply(f),
        TranscodeError::UnknownType(t) => invalid_param_reply(t),
        TranscodeError::UnknownEnumVariant(v) => invalid_param_reply(v),
        TranscodeError::TypeMismatch(t) => invalid_param_reply(t),
        TranscodeError::IntegerOutOfRange(t) => invalid_param_reply(t),
        TranscodeError::NonFiniteFloat => invalid_param_reply("float"),
        TranscodeError::DepthExceeded => invalid_param_reply("depth"),
        TranscodeError::OversizedCollection => invalid_param_reply("payload_len"),
        TranscodeError::UnknownErrorVariant
        | TranscodeError::TruncatedWire
        | TranscodeError::TrailingWireBytes
        | TranscodeError::InvalidWireEncoding => VarlinkReply::err(
            ERR_C2C_UNCERTAIN,
            vec![(
                "reason".to_string(),
                JsonValue::String("malformed wire reply".to_string()),
            )],
        ),
    }
}

fn refused_reply(reason: &str) -> VarlinkReply {
    VarlinkReply::err(
        ERR_C2C_REFUSED,
        vec![("reason".to_string(), JsonValue::String(reason.to_string()))],
    )
}

fn uncertain_reply(reason: &str) -> VarlinkReply {
    VarlinkReply::err(
        ERR_C2C_UNCERTAIN,
        vec![("reason".to_string(), JsonValue::String(reason.to_string()))],
    )
}

fn reject_reason_label(reason: ContractRejectReason) -> &'static str {
    match reason {
        ContractRejectReason::MalformedHeader => "MalformedHeader",
        ContractRejectReason::SchemaMismatch => "SchemaMismatch",
        ContractRejectReason::UnknownExport => "UnknownExport",
        ContractRejectReason::GuestProxyDenied => "GuestProxyDenied",
        ContractRejectReason::InvalidArgs => "InvalidArgs",
        ContractRejectReason::Busy => "Busy",
        ContractRejectReason::UnsupportedMode => "UnsupportedMode",
    }
}

/// Resolved target & encoded `C2CB` v1 request frame for an inbound Varlink call.
pub struct PreparedCall {
    pub iface: &'static InterfaceDescriptor,
    pub method: &'static MethodDescriptor,
    pub frame: C2cbFrame,
}

/// Validate a parsed [`VarlinkRequest`] against `exported`, check Varlink mode flags
/// (`oneway`, `more`, `upgrade`), transcode parameters to `postcard`, wrap with
/// `C2cMethodHeader`, and build the outbound [`C2cbFrame`].
pub fn prepare_c2cb_call(
    req: &VarlinkRequest,
    exported: &[&'static InterfaceDescriptor],
    request_id: u64,
    stream_credit: u16,
    initial_bulk_credit: u16,
    deadline_ms: u32,
) -> Result<PreparedCall, VarlinkReply> {
    let Some((iface_name, method_short)) = req
        .method
        .rfind('.')
        .map(|idx| (&req.method[..idx], &req.method[idx + 1..]))
    else {
        return Err(VarlinkReply::err(
            ERR_METHOD_NOT_FOUND,
            vec![("method".to_string(), JsonValue::String(req.method.clone()))],
        ));
    };

    let Some(iface) = exported.iter().copied().find(|d| d.name == iface_name) else {
        return Err(VarlinkReply::err(
            ERR_IFACE_NOT_FOUND,
            vec![(
                "interface".to_string(),
                JsonValue::String(iface_name.to_string()),
            )],
        ));
    };

    let Some(method) = iface.find_method_by_name(method_short) else {
        return Err(VarlinkReply::err(
            ERR_METHOD_NOT_FOUND,
            vec![(
                "method".to_string(),
                JsonValue::String(method_short.to_string()),
            )],
        ));
    };

    if !method.guest_exportable {
        return Err(refused_reply("GuestProxyDenied"));
    }

    // Enforce call-mode alignment between Varlink flags and declared C2C schema mode.
    match method.mode {
        CallMode::ServerStream => {
            if !req.more {
                return Err(invalid_param_reply("more"));
            }
        }
        CallMode::BulkUpgrade => {
            if !req.upgrade {
                return Err(invalid_param_reply("upgrade"));
            }
        }
        CallMode::Oneway => {
            if !req.oneway {
                return Err(invalid_param_reply("oneway"));
            }
        }
        CallMode::Unary => {
            if req.more {
                return Err(invalid_param_reply("more"));
            }
            if req.upgrade {
                return Err(invalid_param_reply("upgrade"));
            }
            if req.oneway {
                return Err(invalid_param_reply("oneway"));
            }
        }
    }

    let dyn_params: Vec<(String, C2cDynamicValue)> = req
        .parameters
        .iter()
        .map(|(k, v)| (k.clone(), json_to_dynamic(v)))
        .collect();

    let mut body = Vec::with_capacity(64);
    if method.mode == CallMode::ServerStream {
        // `StreamOpen<Req>`: `initial_credit: u16` varint (1..=8 fits in 1 byte) + `Req` fields.
        debug_assert!((1..=8).contains(&stream_credit));
        body.push(stream_credit as u8);
    }
    encode_fields_postcard(iface, method.inputs, &dyn_params, &mut body)
        .map_err(map_transcode_err)?;

    let body_len = u16::try_from(body.len()).map_err(|_| invalid_param_reply("payload_len"))?;
    let hdr = C2cMethodHeader::new(method.export_id, body_len, iface.schema_digest8)
        .map_err(|_| invalid_param_reply("payload_len"))?;
    let mut framed_payload = Vec::with_capacity(C2C_HEADER_LEN + body.len());
    framed_payload.extend_from_slice(&hdr.encode());
    framed_payload.extend_from_slice(&body);

    let (kind, flags, credit) = if req.more {
        (C2cbKind::StreamOpen, 0, stream_credit)
    } else if req.upgrade {
        (C2cbKind::BulkOpen, C2CB_FLAG_UPGRADED, initial_bulk_credit)
    } else if req.oneway {
        (C2cbKind::Oneway, 0, 0)
    } else {
        (C2cbKind::Call, 0, 0)
    };

    let frame = C2cbFrame::new(
        kind,
        flags,
        request_id,
        iface.service_id,
        method.export_id,
        credit,
        deadline_ms,
        framed_payload,
    )
    .map_err(|_| invalid_param_reply("payload_len"))?;

    Ok(PreparedCall {
        iface,
        method,
        frame,
    })
}

/// Decode a Host VMM `C2CB` reply frame for a unary call or `BulkOpen` handshake.
pub fn decode_c2cb_unary_reply(
    iface: &'static InterfaceDescriptor,
    method: &'static MethodDescriptor,
    frame: &C2cbFrame,
) -> VarlinkReply {
    match frame.header.kind {
        C2cbKind::ReplyOk | C2cbKind::ReplyAppErr => {
            match decode_unary_wire_reply(iface, method.outputs, &frame.payload) {
                Ok(DynamicWireReply::Ok(fields)) => match dynamic_fields_to_json(&fields) {
                    Ok(json_fields) => VarlinkReply::ok(json_fields, false),
                    Err(msg) => uncertain_reply(msg),
                },
                Ok(DynamicWireReply::AppError { name, fields }) => {
                    match dynamic_fields_to_json(&fields) {
                        Ok(json_fields) => {
                            VarlinkReply::err(format!("{}.{name}", iface.name), json_fields)
                        }
                        Err(msg) => uncertain_reply(msg),
                    }
                }
                Ok(DynamicWireReply::ContractRejected(reason)) => {
                    refused_reply(reject_reason_label(reason))
                }
                Err(err) => map_transcode_err(err),
            }
        }
        C2cbKind::ReplyRefused => refused_reply("HostBridgeRefused"),
        C2cbKind::ReplyUncertain => uncertain_reply("HostOutcomeUncertain"),
        _ => uncertain_reply("UnexpectedC2cbReplyKind"),
    }
}

/// Decode a Host VMM `C2CB` reply frame for `StreamOpen` / `StreamPull`, returning
/// `(varlink_messages_to_emit, stream_continues)`.
pub fn decode_c2cb_stream_reply(
    iface: &'static InterfaceDescriptor,
    method: &'static MethodDescriptor,
    frame: &C2cbFrame,
) -> (Vec<VarlinkReply>, bool) {
    match frame.header.kind {
        C2cbKind::ReplyOk | C2cbKind::ReplyAppErr => {
            match decode_stream_wire_reply(iface, method.outputs, &frame.payload) {
                Ok(DynamicStreamReply::Chunk { items, tail, .. }) => {
                    let mut out = Vec::with_capacity(items.len().max(1) + 1);
                    let flag_continues = (frame.header.flags & C2CB_FLAG_CONTINUES) != 0;
                    match tail {
                        DynamicStreamTail::Continues => {
                            if !flag_continues {
                                return (vec![uncertain_reply("StreamContinuesFlagMismatch")], false);
                            }
                            for item in &items {
                                match dynamic_fields_to_json(item) {
                                    Ok(jf) => out.push(VarlinkReply::ok(jf, true)),
                                    Err(msg) => return (vec![uncertain_reply(msg)], false),
                                }
                            }
                            (out, true)
                        }
                        DynamicStreamTail::Done => {
                            if items.is_empty() {
                                out.push(VarlinkReply::ok(Vec::new(), false));
                            } else {
                                let last_idx = items.len() - 1;
                                for (idx, item) in items.iter().enumerate() {
                                    match dynamic_fields_to_json(item) {
                                        Ok(jf) => out.push(VarlinkReply::ok(jf, idx < last_idx)),
                                        Err(msg) => return (vec![uncertain_reply(msg)], false),
                                    }
                                }
                            }
                            (out, false)
                        }
                        DynamicStreamTail::AppErr { name, fields } => {
                            // Preserve all valid items packed before the mid-batch error!
                            for item in &items {
                                match dynamic_fields_to_json(item) {
                                    Ok(jf) => out.push(VarlinkReply::ok(jf, true)),
                                    Err(msg) => return (vec![uncertain_reply(msg)], false),
                                }
                            }
                            match dynamic_fields_to_json(&fields) {
                                Ok(ef) => out
                                    .push(VarlinkReply::err(format!("{}.{name}", iface.name), ef)),
                                Err(msg) => out.push(uncertain_reply(msg)),
                            }
                            (out, false)
                        }
                        DynamicStreamTail::StreamErr(_code) => {
                            for item in &items {
                                if let Ok(jf) = dynamic_fields_to_json(item) {
                                    out.push(VarlinkReply::ok(jf, true));
                                }
                            }
                            out.push(uncertain_reply("StreamProtocolError"));
                            (out, false)
                        }
                    }
                }
                Ok(DynamicStreamReply::ContractRejected(reason)) => {
                    (vec![refused_reply(reject_reason_label(reason))], false)
                }
                Err(err) => (vec![map_transcode_err(err)], false),
            }
        }
        C2cbKind::ReplyRefused => (vec![refused_reply("HostBridgeRefused")], false),
        C2cbKind::ReplyUncertain => (vec![uncertain_reply("HostOutcomeUncertain")], false),
        _ => (vec![uncertain_reply("UnexpectedC2cbStreamKind")], false),
    }
}
