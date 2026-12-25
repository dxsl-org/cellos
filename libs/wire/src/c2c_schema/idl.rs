// SPDX-License-Identifier: Apache-2.0
//! Deterministic `.varlink` IDL emitter from a Cellos [`InterfaceDescriptor`].

#![forbid(unsafe_code)]

use alloc::string::String;
use core::fmt::Write;

use super::{CallMode, FieldDescriptor, InterfaceDescriptor, ScalarType, TypeDecl, TypeRef};

fn write_type_ref(out: &mut String, ty: &TypeRef) {
    match ty {
        TypeRef::Scalar(scalar) => {
            let name = match scalar {
                ScalarType::Bool => "bool",
                ScalarType::U8
                | ScalarType::U16
                | ScalarType::U32
                | ScalarType::U64
                | ScalarType::I8
                | ScalarType::I16
                | ScalarType::I32
                | ScalarType::I64 => "int",
                ScalarType::F64 => "float",
                ScalarType::String => "string",
            };
            out.push_str(name);
        }
        TypeRef::Optional(inner) => {
            out.push('?');
            write_type_ref(out, inner);
        }
        TypeRef::Array(inner) => {
            out.push_str("[]");
            write_type_ref(out, inner);
        }
        TypeRef::Named(name) => out.push_str(name),
    }
}

fn write_field_list(out: &mut String, fields: &[FieldDescriptor]) {
    out.push('(');
    for (idx, field) in fields.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(field.name);
        out.push_str(": ");
        write_type_ref(out, &field.ty);
    }
    out.push(')');
}

/// Render a canonical `.varlink` interface specification from `desc`.
///
/// The emitted IDL matches Varlink's grammar (`interface`, `type`, `method`,
/// `error`) and annotates Cellos C2C metadata (`service_id`, `schema_digest8`,
/// `export_id`, `mode`, `retry_class`, `guest_exportable`) in standard `#`
/// doc-comments so Varlink clients (`varlinkctl` / Tier-3 Linux apps) parse it
/// without extensions.
pub fn render_varlink_idl(desc: &InterfaceDescriptor) -> String {
    render_varlink_idl_filtered(desc, false)
}

/// Render `.varlink` IDL containing only `guest_exportable` methods (used by
/// `cellos-guest-bridge` so host-only methods are not advertised to Tier-3 guests).
pub fn render_varlink_idl_guest(desc: &InterfaceDescriptor) -> String {
    render_varlink_idl_filtered(desc, true)
}

fn render_varlink_idl_filtered(desc: &InterfaceDescriptor, guest_only: bool) -> String {
    let mut out = String::with_capacity(512);
    let _ = writeln!(
        out,
        "# Cellos C2C contract: service_id=0x{:04x} digest8=0x{:016x}",
        desc.service_id, desc.schema_digest8
    );
    let _ = writeln!(out, "interface {}", desc.name);

    for decl in desc.types {
        out.push('\n');
        match decl {
            TypeDecl::Struct { name, fields } => {
                out.push_str("type ");
                out.push_str(name);
                out.push(' ');
                write_field_list(&mut out, fields);
                out.push('\n');
            }
            TypeDecl::Enum { name, variants } => {
                out.push_str("type ");
                out.push_str(name);
                out.push_str(" (");
                for (idx, v) in variants.iter().enumerate() {
                    if idx > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(v);
                }
                out.push_str(")\n");
            }
        }
    }

    if !desc.methods.is_empty() {
        out.push('\n');
    }
    for method in desc.methods {
        if guest_only && !method.guest_exportable {
            continue;
        }
        let mode_tag = match method.mode {
            CallMode::Unary => "unary",
            CallMode::Oneway => "oneway",
            CallMode::ServerStream => "more",
            CallMode::BulkUpgrade => "upgrade",
        };
        let _ = writeln!(
            out,
            "# export_id={} mode={} retry={:?} guest_exportable={}",
            method.export_id, mode_tag, method.retry_class, method.guest_exportable
        );
        out.push_str("method ");
        out.push_str(method.name);
        out.push(' ');
        write_field_list(&mut out, method.inputs);
        out.push_str(" -> ");
        write_field_list(&mut out, method.outputs);
        out.push('\n');
    }

    if !desc.errors.is_empty() {
        out.push('\n');
    }
    for err in desc.errors {
        out.push_str("error ");
        out.push_str(err.name);
        out.push(' ');
        write_field_list(&mut out, err.fields);
        out.push('\n');
    }

    out
}
