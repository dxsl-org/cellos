// SPDX-License-Identifier: Apache-2.0
//! Declarative C2C contract schema, 16-byte `C2cMethodHeader` (`0xC2`),
//! compile-time `SCHEMA_DIGEST`, and `.varlink` IDL emitter.

#![forbid(unsafe_code)]

mod idl;
mod sha256;
pub mod transcode;

pub use idl::{render_varlink_idl, render_varlink_idl_guest};
pub use sha256::{digest8, sha256, sha256_slices};
pub use transcode::{
    decode_fields_cursor, decode_fields_postcard, decode_stream_wire_reply,
    decode_unary_wire_reply, encode_fields_postcard, C2cDynamicValue, DynamicStreamReply,
    DynamicStreamTail, DynamicWireReply, TranscodeError,
};

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use types::c2c::RetryClass;

/// Registered Spec 17 §3 byte-0 magic & version v1 for declarative C2C headers.
pub const C2C_METHOD_MAGIC: u8 = 0xC2;
/// Canonical fixed header size in bytes.
pub const C2C_HEADER_LEN: usize = 16;
/// Usable payload window in an attested `sys_recv_attested` buffer (`4064 B`).
pub const C2C_ATTESTED_WINDOW_LEN: usize =
    abi::kernel_ipc::IPC_BUF_SIZE - abi::caller_identity::CALLER_IDENTITY_LEN;
/// Maximum postcard body bytes after the 16-byte `C2cMethodHeader` (`4048 B`).
pub const C2C_MAX_PAYLOAD_LEN: usize = C2C_ATTESTED_WINDOW_LEN - C2C_HEADER_LEN;

/// Mode flag bit 0: request was forwarded across the Tier-3 guest bridge by VMM.
pub const FLAG_GUEST_PROXIED: u8 = 1 << 0;
/// Bitmask of all defined `mode_flags` in v1; unknown bits are rejected.
pub const KNOWN_MODE_FLAGS: u8 = FLAG_GUEST_PROXIED;

/// User-declared `export_id`s must remain strictly below `0xFFF0`.
pub const RESERVED_EXPORT_ID_BASE: u16 = 0xFFF0;
/// Built-in control export id for pulling the next chunk of a `FramedBulkStream`.
pub const EXPORT_ID_BULK_PULL: u16 = 0xFFFC;
/// Built-in control export id for aborting an active `FramedBulkStream`.
pub const EXPORT_ID_BULK_ABORT: u16 = 0xFFFD;
/// Built-in control export id for pulling the next batch of a server stream.
pub const EXPORT_ID_STREAM_PULL: u16 = 0xFFFE;
/// Built-in control export id for cancelling an active server stream.
pub const EXPORT_ID_STREAM_CANCEL: u16 = 0xFFFF;

/// Validation failures when encoding or decoding [`C2cMethodHeader`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum C2cHeaderError {
    Truncated,
    BadMagic,
    UnknownFlags,
    ReservedNonZero,
    ZeroExportId,
    PayloadOutOfBounds,
    EncodeFailed,
}

/// Canonical 16-byte little-endian C2C request header (`Spec 17 §3` byte-0 `0xC2`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct C2cMethodHeader {
    pub magic_ver: u8,
    pub mode_flags: u8,
    pub export_id: u16,
    pub payload_len: u16,
    pub reserved: u16,
    pub schema_digest8: u64,
}

impl C2cMethodHeader {
    /// Construct a validated native header (`mode_flags = 0`).
    pub const fn new(
        export_id: u16,
        payload_len: u16,
        schema_digest8: u64,
    ) -> Result<Self, C2cHeaderError> {
        Self::with_flags(export_id, payload_len, schema_digest8, 0)
    }

    /// Construct a validated header with explicit `mode_flags`.
    pub const fn with_flags(
        export_id: u16,
        payload_len: u16,
        schema_digest8: u64,
        mode_flags: u8,
    ) -> Result<Self, C2cHeaderError> {
        if (mode_flags & !KNOWN_MODE_FLAGS) != 0 {
            return Err(C2cHeaderError::UnknownFlags);
        }
        if export_id == 0 {
            return Err(C2cHeaderError::ZeroExportId);
        }
        if (payload_len as usize) > C2C_MAX_PAYLOAD_LEN {
            return Err(C2cHeaderError::PayloadOutOfBounds);
        }
        Ok(Self {
            magic_ver: C2C_METHOD_MAGIC,
            mode_flags,
            export_id,
            payload_len,
            reserved: 0,
            schema_digest8,
        })
    }

    /// Whether `FLAG_GUEST_PROXIED` is stamped on this header.
    pub const fn is_guest_proxied(&self) -> bool {
        (self.mode_flags & FLAG_GUEST_PROXIED) != 0
    }

    /// Serialize the 16-byte little-endian header.
    pub const fn encode(&self) -> [u8; C2C_HEADER_LEN] {
        let mut out = [0u8; C2C_HEADER_LEN];
        out[0] = self.magic_ver;
        out[1] = self.mode_flags;
        let exp = self.export_id.to_le_bytes();
        out[2] = exp[0];
        out[3] = exp[1];
        let plen = self.payload_len.to_le_bytes();
        out[4] = plen[0];
        out[5] = plen[1];
        let rsv = self.reserved.to_le_bytes();
        out[6] = rsv[0];
        out[7] = rsv[1];
        let dig = self.schema_digest8.to_le_bytes();
        out[8] = dig[0];
        out[9] = dig[1];
        out[10] = dig[2];
        out[11] = dig[3];
        out[12] = dig[4];
        out[13] = dig[5];
        out[14] = dig[6];
        out[15] = dig[7];
        out
    }

    /// Decode a header and slice the exact `payload_len` bytes out of an
    /// attested `Request::payload()` window (which may be zero-padded to `4064 B`).
    pub fn decode_from_window(window: &[u8]) -> Result<(Self, &[u8]), C2cHeaderError> {
        if window.len() < C2C_HEADER_LEN {
            return Err(C2cHeaderError::Truncated);
        }
        let magic_ver = window[0];
        if magic_ver != C2C_METHOD_MAGIC {
            return Err(C2cHeaderError::BadMagic);
        }
        let mode_flags = window[1];
        if (mode_flags & !KNOWN_MODE_FLAGS) != 0 {
            return Err(C2cHeaderError::UnknownFlags);
        }
        let export_id = u16::from_le_bytes([window[2], window[3]]);
        if export_id == 0 {
            return Err(C2cHeaderError::ZeroExportId);
        }
        let payload_len = u16::from_le_bytes([window[4], window[5]]);
        let reserved = u16::from_le_bytes([window[6], window[7]]);
        if reserved != 0 {
            return Err(C2cHeaderError::ReservedNonZero);
        }
        let plen = payload_len as usize;
        if plen > C2C_MAX_PAYLOAD_LEN || C2C_HEADER_LEN + plen > window.len() {
            return Err(C2cHeaderError::PayloadOutOfBounds);
        }
        let schema_digest8 = u64::from_le_bytes([
            window[8], window[9], window[10], window[11], window[12], window[13], window[14],
            window[15],
        ]);
        let hdr = Self {
            magic_ver,
            mode_flags,
            export_id,
            payload_len,
            reserved,
            schema_digest8,
        };
        Ok((hdr, &window[C2C_HEADER_LEN..C2C_HEADER_LEN + plen]))
    }
}

/// Encode `[C2cMethodHeader (16 B) | postcard(payload)]` into `out`, returning total byte length.
pub fn encode_framed_request<T: Serialize>(
    export_id: u16,
    schema_digest8: u64,
    mode_flags: u8,
    payload: &T,
    out: &mut [u8],
) -> Result<usize, C2cHeaderError> {
    if out.len() < C2C_HEADER_LEN {
        return Err(C2cHeaderError::Truncated);
    }
    let max_body = (out.len() - C2C_HEADER_LEN).min(C2C_MAX_PAYLOAD_LEN);
    let body = postcard::to_slice(payload, &mut out[C2C_HEADER_LEN..C2C_HEADER_LEN + max_body])
        .map_err(|_| C2cHeaderError::EncodeFailed)?;
    let body_len = body.len();
    let hdr = C2cMethodHeader::with_flags(export_id, body_len as u16, schema_digest8, mode_flags)?;
    out[..C2C_HEADER_LEN].copy_from_slice(&hdr.encode());
    Ok(C2C_HEADER_LEN + body_len)
}

/// Execution / flow-control mode of a C2C method (Varlink-inspired).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum CallMode {
    Unary = 1,
    Oneway = 2,
    ServerStream = 3,
    BulkUpgrade = 4,
}

/// Exact scalar representation on the Cellos `postcard` wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScalarType {
    Bool,
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
    F64,
    String,
}

/// Static AST type reference for runtime transcoders (`Value`/`JSON` <-> `postcard`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeRef {
    Scalar(ScalarType),
    Optional(&'static TypeRef),
    Array(&'static TypeRef),
    Named(&'static str),
}

/// One named struct/method/error field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldDescriptor {
    pub name: &'static str,
    pub ty: TypeRef,
}

/// Declared custom struct or unit-variant enum inside an interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeDecl {
    Struct {
        name: &'static str,
        fields: &'static [FieldDescriptor],
    },
    Enum {
        name: &'static str,
        variants: &'static [&'static str],
    },
}

impl TypeDecl {
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Struct { name, .. } | Self::Enum { name, .. } => name,
        }
    }
}

/// Declared typed application error variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErrorDescriptor {
    pub name: &'static str,
    pub fields: &'static [FieldDescriptor],
}

/// Static metadata for one exported C2C method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MethodDescriptor {
    pub name: &'static str,
    pub export_id: u16,
    pub mode: CallMode,
    pub retry_class: RetryClass,
    pub guest_exportable: bool,
    pub inputs: &'static [FieldDescriptor],
    pub outputs: &'static [FieldDescriptor],
}

/// Complete static reflection descriptor of a C2C interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterfaceDescriptor {
    pub name: &'static str,
    pub alias: &'static str,
    pub service_id: u16,
    pub schema_digest: [u8; 32],
    pub schema_digest8: u64,
    pub types: &'static [TypeDecl],
    pub methods: &'static [MethodDescriptor],
    pub errors: &'static [ErrorDescriptor],
}

impl InterfaceDescriptor {
    pub fn find_method_by_name(&self, name: &str) -> Option<&'static MethodDescriptor> {
        self.methods.iter().find(|m| m.name == name)
    }

    pub fn find_method_by_export_id(&self, export_id: u16) -> Option<&'static MethodDescriptor> {
        self.methods.iter().find(|m| m.export_id == export_id)
    }

    pub fn find_type(&self, name: &str) -> Option<&'static TypeDecl> {
        self.types.iter().find(|t| t.name() == name)
    }

    pub fn find_error(&self, name: &str) -> Option<&'static ErrorDescriptor> {
        self.errors.iter().find(|e| e.name == name)
    }
}

const fn str_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i] != bb[i] {
            return false;
        }
        i += 1;
    }
    true
}

const fn has_declared_type(types: &[TypeDecl], name: &str) -> bool {
    let mut i = 0;
    while i < types.len() {
        if str_eq(types[i].name(), name) {
            return true;
        }
        i += 1;
    }
    false
}

const fn assert_type_ref_declared(types: &[TypeDecl], ty: &TypeRef) {
    match ty {
        TypeRef::Scalar(_) => {}
        TypeRef::Optional(inner) | TypeRef::Array(inner) => {
            assert_type_ref_declared(types, inner);
        }
        TypeRef::Named(name) => {
            assert!(
                has_declared_type(types, name),
                "c2c_interface: every Named type must be declared inside the macro so SCHEMA_DIGEST covers its definition"
            );
        }
    }
}

const fn assert_fields_declared(types: &[TypeDecl], fields: &[FieldDescriptor]) {
    let mut i = 0;
    while i < fields.len() {
        assert_type_ref_declared(types, &fields[i].ty);
        let mut j = i + 1;
        while j < fields.len() {
            assert!(
                !str_eq(fields[i].name, fields[j].name),
                "c2c_interface: duplicate field name"
            );
            j += 1;
        }
        i += 1;
    }
}

/// Compile-time invariant check invoked by `c2c_interface!`: rejects `service_id == 0`,
/// `export_id == 0`, reserved control `export_id >= 0xFFF0`, duplicate `export_id`s /
/// names, and any `TypeRef::Named` not declared inside `desc.types` (ensuring
/// `SCHEMA_DIGEST` covers every referenced named type).
pub const fn assert_valid_interface(desc: &InterfaceDescriptor) {
    assert!(
        desc.service_id != 0,
        "c2c_interface: service_id must be nonzero"
    );
    let types = desc.types;
    let mut ti = 0;
    while ti < types.len() {
        let mut tj = ti + 1;
        while tj < types.len() {
            assert!(
                !str_eq(types[ti].name(), types[tj].name()),
                "c2c_interface: duplicate named type"
            );
            tj += 1;
        }
        if let TypeDecl::Struct { fields, .. } = types[ti] {
            assert_fields_declared(types, fields);
        }
        ti += 1;
    }

    let errors = desc.errors;
    let mut ei = 0;
    while ei < errors.len() {
        assert_fields_declared(types, errors[ei].fields);
        let mut ej = ei + 1;
        while ej < errors.len() {
            assert!(
                !str_eq(errors[ei].name, errors[ej].name),
                "c2c_interface: duplicate error name"
            );
            ej += 1;
        }
        ei += 1;
    }

    let methods = desc.methods;
    let mut i = 0;
    while i < methods.len() {
        let id = methods[i].export_id;
        assert!(id != 0, "c2c_interface: export_id 0 is reserved");
        assert!(
            id < RESERVED_EXPORT_ID_BASE,
            "c2c_interface: export_id >= 0xFFF0 is reserved for stream control"
        );
        assert_fields_declared(types, methods[i].inputs);
        assert_fields_declared(types, methods[i].outputs);
        let mut j = i + 1;
        while j < methods.len() {
            assert!(
                id != methods[j].export_id,
                "c2c_interface: duplicate export_id"
            );
            assert!(
                !str_eq(methods[i].name, methods[j].name),
                "c2c_interface: duplicate method name"
            );
            j += 1;
        }
        i += 1;
    }
}

/// Pre-handler contract rejection returned when the dispatcher refuses a frame
/// before executing any application method body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContractRejectReason {
    MalformedHeader,
    SchemaMismatch,
    UnknownExport,
    GuestProxyDenied,
    InvalidArgs,
    Busy,
    UnsupportedMode,
}

/// Wire reply envelope separating application-level `Result<T, E>` from
/// pre-handler contract refusals and transport `CallOutcome`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum C2cWireReply<T, E> {
    Ok(T),
    AppError(E),
    ContractRejected(ContractRejectReason),
}

/// Trait implemented by every method marker generated by [`c2c_interface!`].
pub trait C2cMethodSpec {
    type Request: Serialize + DeserializeOwned;
    type Output: Serialize + DeserializeOwned;
    type Error: Serialize + DeserializeOwned;

    const SERVICE_ID: u16;
    const EXPORT_ID: u16;
    const RETRY_CLASS: RetryClass;
    const CALL_MODE: CallMode;
    const GUEST_EXPORTABLE: bool;
    const SCHEMA_DIGEST: [u8; 32];
    const SCHEMA_DIGEST8: u64;
    const INTERFACE: &'static InterfaceDescriptor;
    const METHOD_NAME: &'static str;
}

static BUILTIN_INTERFACES: [&InterfaceDescriptor; 1] = [&crate::c2c_diag::DESCRIPTOR];

/// Built-in catalog of compiled C2C interfaces available to `cellbox c2c` and host bridges.
pub fn builtin_interfaces() -> &'static [&'static InterfaceDescriptor] {
    &BUILTIN_INTERFACES
}

/// Resolve a compiled interface by short alias (`diag`) or full name (`org.cellos.c2c.diag`).
pub fn lookup_builtin_interface(target: &str) -> Option<&'static InterfaceDescriptor> {
    builtin_interfaces()
        .iter()
        .copied()
        .find(|iface| iface.alias == target || iface.name == target)
}

#[doc(hidden)]
#[macro_export]
macro_rules! __c2c_rust_ty {
    (bool) => { bool };
    (u8) => { u8 };
    (u16) => { u16 };
    (u32) => { u32 };
    (u64) => { u64 };
    (i8) => { i8 };
    (i16) => { i16 };
    (i32) => { i32 };
    (i64) => { i64 };
    (f64) => { f64 };
    (String) => { alloc::string::String };
    ((Option<$inner:tt>)) => { core::option::Option<$crate::__c2c_rust_ty!($inner)> };
    ((Vec<$inner:tt>)) => { alloc::vec::Vec<$crate::__c2c_rust_ty!($inner)> };
    ($custom:ident) => { $custom };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __c2c_type_ref {
    (bool) => {
        $crate::c2c_schema::TypeRef::Scalar($crate::c2c_schema::ScalarType::Bool)
    };
    (u8) => {
        $crate::c2c_schema::TypeRef::Scalar($crate::c2c_schema::ScalarType::U8)
    };
    (u16) => {
        $crate::c2c_schema::TypeRef::Scalar($crate::c2c_schema::ScalarType::U16)
    };
    (u32) => {
        $crate::c2c_schema::TypeRef::Scalar($crate::c2c_schema::ScalarType::U32)
    };
    (u64) => {
        $crate::c2c_schema::TypeRef::Scalar($crate::c2c_schema::ScalarType::U64)
    };
    (i8) => {
        $crate::c2c_schema::TypeRef::Scalar($crate::c2c_schema::ScalarType::I8)
    };
    (i16) => {
        $crate::c2c_schema::TypeRef::Scalar($crate::c2c_schema::ScalarType::I16)
    };
    (i32) => {
        $crate::c2c_schema::TypeRef::Scalar($crate::c2c_schema::ScalarType::I32)
    };
    (i64) => {
        $crate::c2c_schema::TypeRef::Scalar($crate::c2c_schema::ScalarType::I64)
    };
    (f64) => {
        $crate::c2c_schema::TypeRef::Scalar($crate::c2c_schema::ScalarType::F64)
    };
    (String) => {
        $crate::c2c_schema::TypeRef::Scalar($crate::c2c_schema::ScalarType::String)
    };
    ((Option<$inner:tt>)) => {
        $crate::c2c_schema::TypeRef::Optional(&$crate::__c2c_type_ref!($inner))
    };
    ((Vec<$inner:tt>)) => {
        $crate::c2c_schema::TypeRef::Array(&$crate::__c2c_type_ref!($inner))
    };
    ($custom:ident) => {
        $crate::c2c_schema::TypeRef::Named(stringify!($custom))
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __c2c_ty_canon {
    (bool) => {
        "bool"
    };
    (u8) => {
        "u8"
    };
    (u16) => {
        "u16"
    };
    (u32) => {
        "u32"
    };
    (u64) => {
        "u64"
    };
    (i8) => {
        "i8"
    };
    (i16) => {
        "i16"
    };
    (i32) => {
        "i32"
    };
    (i64) => {
        "i64"
    };
    (f64) => {
        "f64"
    };
    (String) => {
        "String"
    };
    ((Option<$inner:tt>)) => {
        concat!("Option<", $crate::__c2c_ty_canon!($inner), ">")
    };
    ((Vec<$inner:tt>)) => {
        concat!("Vec<", $crate::__c2c_ty_canon!($inner), ">")
    };
    ($custom:ident) => {
        stringify!($custom)
    };
}

/// Single-source declarative C2C interface contract macro.
///
/// Generates typed request/reply structs, typed application error enum,
/// compile-time SHA-256 `SCHEMA_DIGEST` + `SCHEMA_DIGEST8`, duplicate
/// `EXPORT_ID` assertions, `C2cMethodSpec` markers, and static `DESCRIPTOR`.
#[macro_export]
macro_rules! c2c_interface {
    (
        interface: $iface_name:literal,
        alias: $alias:literal,
        service_id: $service_id:literal,
        error_enum: $err_enum:ident,
        structs: {
            $(
                struct $sname:ident {
                    $( $sfname:ident : $sfty:tt ),* $(,)?
                }
            )*
        },
        enums: {
            $(
                enum $ename:ident {
                    $( $evar:ident ),+ $(,)?
                }
            )*
        },
        errors: {
            $(
                error $err_var:ident {
                    $( $efname:ident : $efty:tt ),* $(,)?
                }
            )*
        },
        methods: {
            $(
                method $mname:ident (
                    export_id: $exp_id:literal,
                    mode: $mode:ident,
                    retry: $retry:ident,
                    guest_exportable: $guest_ok:literal,
                    req: $req_ty:ident { $( $ifname:ident : $ifty:tt ),* $(,)? },
                    resp: $resp_ty:ident { $( $ofname:ident : $ofty:tt ),* $(,)? } $(,)?
                );
            )+
        }
    ) => {
        pub const INTERFACE_NAME: &str = $iface_name;
        pub const INTERFACE_ALIAS: &str = $alias;
        pub const SERVICE_ID: u16 = $service_id;

        pub const CANONICAL_SCHEMA_AST: &str = concat!(
            "interface:", $iface_name, ";service_id:", $service_id,
            $(
                ";struct:", stringify!($sname), "(",
                $( stringify!($sfname), ":", $crate::__c2c_ty_canon!($sfty), ",", )*
                ")",
            )*
            $(
                ";enum:", stringify!($ename), "(",
                $( stringify!($evar), ",", )+
                ")",
            )*
            $(
                ";error:", stringify!($err_var), "(",
                $( stringify!($efname), ":", $crate::__c2c_ty_canon!($efty), ",", )*
                ")",
            )*
            $(
                ";method:", stringify!($mname),
                "@", $exp_id,
                ":mode=", stringify!($mode),
                ":retry=", stringify!($retry),
                ":guest=", $guest_ok,
                ":in(", $( stringify!($ifname), ":", $crate::__c2c_ty_canon!($ifty), ",", )* ")",
                ":out(", $( stringify!($ofname), ":", $crate::__c2c_ty_canon!($ofty), ",", )* ")",
            )+
        );

        pub const SCHEMA_DIGEST: [u8; 32] =
            $crate::c2c_schema::sha256(CANONICAL_SCHEMA_AST.as_bytes());
        pub const SCHEMA_DIGEST8: u64 = $crate::c2c_schema::digest8(&SCHEMA_DIGEST);

        $(
            #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
            pub struct $sname {
                $( pub $sfname: $crate::__c2c_rust_ty!($sfty), )*
            }
        )*

        $(
            #[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
            pub enum $ename {
                $( $evar, )+
            }
        )*

        #[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        pub enum $err_enum {
            $(
                $err_var {
                    $( $efname: $crate::__c2c_rust_ty!($efty), )*
                },
            )*
        }

        $(
            #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
            pub struct $req_ty {
                $( pub $ifname: $crate::__c2c_rust_ty!($ifty), )*
            }

            #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
            pub struct $resp_ty {
                $( pub $ofname: $crate::__c2c_rust_ty!($ofty), )*
            }

            #[derive(Clone, Copy, Debug, Default)]
            pub struct $mname;

            impl $mname {
                pub const EXPORT_ID: u16 = $exp_id;
                pub const MODE: $crate::c2c_schema::CallMode = $crate::c2c_schema::CallMode::$mode;
                pub const RETRY_CLASS: types::c2c::RetryClass = types::c2c::RetryClass::$retry;
                pub const GUEST_EXPORTABLE: bool = $guest_ok;
            }

            impl $crate::c2c_schema::C2cMethodSpec for $mname {
                type Request = $req_ty;
                type Output = $resp_ty;
                type Error = $err_enum;

                const SERVICE_ID: u16 = SERVICE_ID;
                const EXPORT_ID: u16 = $exp_id;
                const RETRY_CLASS: types::c2c::RetryClass = types::c2c::RetryClass::$retry;
                const CALL_MODE: $crate::c2c_schema::CallMode = $crate::c2c_schema::CallMode::$mode;
                const GUEST_EXPORTABLE: bool = $guest_ok;
                const SCHEMA_DIGEST: [u8; 32] = SCHEMA_DIGEST;
                const SCHEMA_DIGEST8: u64 = SCHEMA_DIGEST8;
                const INTERFACE: &'static $crate::c2c_schema::InterfaceDescriptor = &DESCRIPTOR;
                const METHOD_NAME: &'static str = stringify!($mname);
            }
        )+

        pub static DESCRIPTOR: $crate::c2c_schema::InterfaceDescriptor =
            $crate::c2c_schema::InterfaceDescriptor {
                name: INTERFACE_NAME,
                alias: INTERFACE_ALIAS,
                service_id: SERVICE_ID,
                schema_digest: SCHEMA_DIGEST,
                schema_digest8: SCHEMA_DIGEST8,
                types: &[
                    $(
                        $crate::c2c_schema::TypeDecl::Struct {
                            name: stringify!($sname),
                            fields: &[
                                $(
                                    $crate::c2c_schema::FieldDescriptor {
                                        name: stringify!($sfname),
                                        ty: $crate::__c2c_type_ref!($sfty),
                                    },
                                )*
                            ],
                        },
                    )*
                    $(
                        $crate::c2c_schema::TypeDecl::Enum {
                            name: stringify!($ename),
                            variants: &[ $( stringify!($evar) ),+ ],
                        },
                    )*
                ],
                methods: &[
                    $(
                        $crate::c2c_schema::MethodDescriptor {
                            name: stringify!($mname),
                            export_id: $exp_id,
                            mode: $crate::c2c_schema::CallMode::$mode,
                            retry_class: types::c2c::RetryClass::$retry,
                            guest_exportable: $guest_ok,
                            inputs: &[
                                $(
                                    $crate::c2c_schema::FieldDescriptor {
                                        name: stringify!($ifname),
                                        ty: $crate::__c2c_type_ref!($ifty),
                                    },
                                )*
                            ],
                            outputs: &[
                                $(
                                    $crate::c2c_schema::FieldDescriptor {
                                        name: stringify!($ofname),
                                        ty: $crate::__c2c_type_ref!($ofty),
                                    },
                                )*
                            ],
                        },
                    )+
                ],
                errors: &[
                    $(
                        $crate::c2c_schema::ErrorDescriptor {
                            name: stringify!($err_var),
                            fields: &[
                                $(
                                    $crate::c2c_schema::FieldDescriptor {
                                        name: stringify!($efname),
                                        ty: $crate::__c2c_type_ref!($efty),
                                    },
                                )*
                            ],
                        },
                    )*
                ],
            };

        const _: () = $crate::c2c_schema::assert_valid_interface(&DESCRIPTOR);
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_slices_exact_payload_out_of_zero_padded_4064b_window_and_rejects_bad_bits() {
        let mut window = [0u8; C2C_ATTESTED_WINDOW_LEN];
        let payload = alloc::vec![0x11u8, 0x22, 0x33, 0x44];
        let written = encode_framed_request(7, 0x0102_0304_0506_0708, 0, &payload, &mut window)
            .expect("encode framed");
        assert!(written > C2C_HEADER_LEN && written < 32);

        let (hdr, body) =
            C2cMethodHeader::decode_from_window(&window).expect("decode from 4064B window");
        assert_eq!(hdr.magic_ver, C2C_METHOD_MAGIC);
        assert_eq!(hdr.export_id, 7);
        assert_eq!(hdr.schema_digest8, 0x0102_0304_0506_0708);
        assert!(!hdr.is_guest_proxied());
        assert_eq!(body.len(), hdr.payload_len as usize);
        let decoded: alloc::vec::Vec<u8> = postcard::from_bytes(body).expect("exact slice decode");
        assert_eq!(decoded, payload);

        // Non-zero reserved word must fail closed
        let mut bad_rsv = window;
        bad_rsv[6] = 1;
        assert_eq!(
            C2cMethodHeader::decode_from_window(&bad_rsv),
            Err(C2cHeaderError::ReservedNonZero)
        );

        // Undefined mode_flags bit must fail closed
        let mut bad_flag = window;
        bad_flag[1] = 1 << 3;
        assert_eq!(
            C2cMethodHeader::decode_from_window(&bad_flag),
            Err(C2cHeaderError::UnknownFlags)
        );

        // Oversized payload_len > 4048 must fail closed
        let mut bad_len = window;
        bad_len[4..6].copy_from_slice(&4049u16.to_le_bytes());
        assert_eq!(
            C2cMethodHeader::decode_from_window(&bad_len),
            Err(C2cHeaderError::PayloadOutOfBounds)
        );
    }
}
