// SPDX-License-Identifier: Apache-2.0
//! Static `InterfaceDescriptor` reflection for `org.cellos.verify` (`wire::verify`).

#![forbid(unsafe_code)]

use types::c2c::RetryClass;

use crate::c2c_schema::{
    digest8, sha256, CallMode, ErrorDescriptor, FieldDescriptor, InterfaceDescriptor,
    MethodDescriptor, ScalarType, TypeDecl, TypeRef,
};

pub const VERIFY_SERVICE_ID: u16 = 0x01C3;

const VERIFY_CANONICAL_AST: &str = concat!(
    "interface:org.cellos.verify;service_id:451",
    ";struct:ObligationStatus(function:String,kind:String,status:String,elapsed_ms:u32,solver:String,detail:String,)",
    ";enum:VerifyLanguage(Rust,C,Cpp,Zig,Python,Lean4Manual,)",
    ";enum:VerifyTargetTier(L2Bmc,L3Contract,L4Foundational,V4BinaryX86,)",
    ";enum:AssuranceLevel(V0,PartialVerified,V1,V2,V3,V4,)",
    ";enum:VerifyVerdict(Proved,PartialVerified,Counterexample,SubsetRefused,AntiCheatBlocked,VacuousSpec,Timeout,ToolUnavailable,PayloadTooLarge,SecurityRefused,Cancelled,Failed,)",
    ";error:VerifyRejected(verdict:String,reason:String,)",
    ";method:SubmitJob@1:mode=Unary:retry=Idempotent:guest=false",
    ":in(job_id:u64,language:VerifyLanguage,target_tier:VerifyTargetTier,allow_partial_manual:bool,timeout_ms:u32,function:String,bundle:Vec<u8>,)",
    ":out(job_id:u64,verdict:VerifyVerdict,assurance:AssuranceLevel,proved_count:u16,total_count:u16,residual_count:u16,elapsed_ms:u32,summary:String,obligations:Vec<ObligationStatus>,)",
    ";method:CancelJob@2:mode=Oneway:retry=Idempotent:guest=false",
    ":in(job_id:u64,):out()",
);

pub const VERIFY_SCHEMA_DIGEST: [u8; 32] = sha256(VERIFY_CANONICAL_AST.as_bytes());
pub const VERIFY_SCHEMA_DIGEST8: u64 = digest8(&VERIFY_SCHEMA_DIGEST);

const TY_U8: TypeRef = TypeRef::Scalar(ScalarType::U8);
const TY_BYTES: TypeRef = TypeRef::Array(&TY_U8);
const TY_OBLIGATION: TypeRef = TypeRef::Named("ObligationStatus");

static VERIFY_TYPES: &[TypeDecl] = &[
    TypeDecl::Enum {
        name: "VerifyLanguage",
        variants: &["Rust", "C", "Cpp", "Zig", "Python", "Lean4Manual"],
    },
    TypeDecl::Enum {
        name: "VerifyTargetTier",
        variants: &["L2Bmc", "L3Contract", "L4Foundational", "V4BinaryX86"],
    },
    TypeDecl::Enum {
        name: "AssuranceLevel",
        variants: &["V0", "PartialVerified", "V1", "V2", "V3", "V4"],
    },
    TypeDecl::Enum {
        name: "VerifyVerdict",
        variants: &[
            "Proved",
            "PartialVerified",
            "Counterexample",
            "SubsetRefused",
            "AntiCheatBlocked",
            "VacuousSpec",
            "Timeout",
            "ToolUnavailable",
            "PayloadTooLarge",
            "SecurityRefused",
            "Cancelled",
            "Failed",
        ],
    },
    TypeDecl::Struct {
        name: "ObligationStatus",
        fields: &[
            FieldDescriptor {
                name: "function",
                ty: TypeRef::Scalar(ScalarType::String),
            },
            FieldDescriptor {
                name: "kind",
                ty: TypeRef::Scalar(ScalarType::String),
            },
            FieldDescriptor {
                name: "status",
                ty: TypeRef::Scalar(ScalarType::String),
            },
            FieldDescriptor {
                name: "elapsed_ms",
                ty: TypeRef::Scalar(ScalarType::U32),
            },
            FieldDescriptor {
                name: "solver",
                ty: TypeRef::Scalar(ScalarType::String),
            },
            FieldDescriptor {
                name: "detail",
                ty: TypeRef::Scalar(ScalarType::String),
            },
        ],
    },
];

static VERIFY_METHODS: &[MethodDescriptor] = &[
    MethodDescriptor {
        name: "SubmitJob",
        export_id: 1,
        mode: CallMode::Unary,
        retry_class: RetryClass::Idempotent,
        guest_exportable: false,
        inputs: &[
            FieldDescriptor {
                name: "job_id",
                ty: TypeRef::Scalar(ScalarType::U64),
            },
            FieldDescriptor {
                name: "language",
                ty: TypeRef::Named("VerifyLanguage"),
            },
            FieldDescriptor {
                name: "target_tier",
                ty: TypeRef::Named("VerifyTargetTier"),
            },
            FieldDescriptor {
                name: "allow_partial_manual",
                ty: TypeRef::Scalar(ScalarType::Bool),
            },
            FieldDescriptor {
                name: "timeout_ms",
                ty: TypeRef::Scalar(ScalarType::U32),
            },
            FieldDescriptor {
                name: "function",
                ty: TypeRef::Scalar(ScalarType::String),
            },
            FieldDescriptor {
                name: "bundle",
                ty: TY_BYTES,
            },
        ],
        outputs: &[
            FieldDescriptor {
                name: "job_id",
                ty: TypeRef::Scalar(ScalarType::U64),
            },
            FieldDescriptor {
                name: "verdict",
                ty: TypeRef::Named("VerifyVerdict"),
            },
            FieldDescriptor {
                name: "assurance",
                ty: TypeRef::Named("AssuranceLevel"),
            },
            FieldDescriptor {
                name: "proved_count",
                ty: TypeRef::Scalar(ScalarType::U16),
            },
            FieldDescriptor {
                name: "total_count",
                ty: TypeRef::Scalar(ScalarType::U16),
            },
            FieldDescriptor {
                name: "residual_count",
                ty: TypeRef::Scalar(ScalarType::U16),
            },
            FieldDescriptor {
                name: "elapsed_ms",
                ty: TypeRef::Scalar(ScalarType::U32),
            },
            FieldDescriptor {
                name: "summary",
                ty: TypeRef::Scalar(ScalarType::String),
            },
            FieldDescriptor {
                name: "obligations",
                ty: TypeRef::Array(&TY_OBLIGATION),
            },
        ],
    },
    MethodDescriptor {
        name: "CancelJob",
        export_id: 2,
        mode: CallMode::Oneway,
        retry_class: RetryClass::Idempotent,
        guest_exportable: false,
        inputs: &[FieldDescriptor {
            name: "job_id",
            ty: TypeRef::Scalar(ScalarType::U64),
        }],
        outputs: &[],
    },
];

static VERIFY_ERRORS: &[ErrorDescriptor] = &[ErrorDescriptor {
    name: "VerifyRejected",
    fields: &[
        FieldDescriptor {
            name: "verdict",
            ty: TypeRef::Scalar(ScalarType::String),
        },
        FieldDescriptor {
            name: "reason",
            ty: TypeRef::Scalar(ScalarType::String),
        },
    ],
}];

/// Static C2C reflection descriptor for `org.cellos.verify`.
pub static C2C_DESCRIPTOR: InterfaceDescriptor = InterfaceDescriptor {
    name: "org.cellos.verify",
    alias: "verify",
    service_id: VERIFY_SERVICE_ID,
    schema_digest: VERIFY_SCHEMA_DIGEST,
    schema_digest8: VERIFY_SCHEMA_DIGEST8,
    types: VERIFY_TYPES,
    methods: VERIFY_METHODS,
    errors: VERIFY_ERRORS,
};

const _: () = crate::c2c_schema::assert_valid_interface(&C2C_DESCRIPTOR);
