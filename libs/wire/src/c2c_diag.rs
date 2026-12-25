// SPDX-License-Identifier: Apache-2.0
//! Reference declarative C2C diagnostic interface (`org.cellos.c2c.diag`,
//! `SERVICE_ID = 0x01C2 = 450 >= 0x0100`).
//!
//! Covers all four Varlink-inspired call modes (`Unary`, `Oneway`, `ServerStream`,
//! `BulkUpgrade`) plus an explicit non-guest-exportable probe (`HostOnlyProbe`)
//! for `AC-24` confused-deputy negative controls.

#![forbid(unsafe_code)]

crate::c2c_interface! {
    interface: "org.cellos.c2c.diag",
    alias: "diag",
    service_id: 0x01C2,
    error_enum: DiagError,
    structs: {
        struct EchoMeta {
            repeats: u32,
            byte_len: u32,
        }
    },
    enums: {
        enum DiagProfile {
            Fast,
            Thorough,
        }
    },
    errors: {
        error InvalidArgument {
            field: String,
            reason: String,
        }
        error LimitExceeded {
            requested: u32,
            max_allowed: u32,
        }
        error SimulatedFault {
            seq: u32,
            detail: String,
        }
    },
    methods: {
        method Ping(
            export_id: 1,
            mode: Unary,
            retry: Idempotent,
            guest_exportable: true,
            req: PingIn { nonce: u64 },
            resp: PingOut { nonce: u64, service_id: u16, guest_proxied: bool },
        );
        method Echo(
            export_id: 2,
            mode: Unary,
            retry: Idempotent,
            guest_exportable: true,
            req: EchoIn { message: String, repeat: u32 },
            resp: EchoOut { echoed: String, meta: EchoMeta },
        );
        method Notify(
            export_id: 3,
            mode: Oneway,
            retry: Never,
            guest_exportable: true,
            req: NotifyIn { tag: String, code: u32 },
            resp: NotifyOut {},
        );
        method StreamSeq(
            export_id: 4,
            mode: ServerStream,
            retry: Idempotent,
            guest_exportable: true,
            req: StreamSeqIn { count: u32, prefix: String, fail_at: (Option<u32>) },
            resp: StreamSeqItem { seq: u32, label: String },
        );
        method BulkRead(
            export_id: 5,
            mode: BulkUpgrade,
            retry: Idempotent,
            guest_exportable: true,
            req: BulkReadIn { byte_len: u32, seed: u8 },
            resp: BulkReadOut { accepted_bytes: u32, expected_crc32: u32 },
        );
        method HostOnlyProbe(
            export_id: 6,
            mode: Unary,
            retry: Idempotent,
            guest_exportable: false,
            req: HostOnlyProbeIn { probe_tag: u32 },
            resp: HostOnlyProbeOut { caller_cell_id: u64, caller_flags: u32 },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::c2c_schema::{render_varlink_idl, C2cMethodSpec, CallMode};

    #[test]
    fn diag_descriptor_digest_and_varlink_idl_are_deterministic() {
        const GOLDEN_DIGEST: [u8; 32] = [
            0x44, 0x7a, 0xc6, 0x83, 0x2f, 0x25, 0x97, 0x55, 0x20, 0x27, 0x42, 0xe9, 0x81, 0xf4,
            0xbe, 0x54, 0x8d, 0x4e, 0xab, 0x04, 0x9f, 0x29, 0x57, 0xb6, 0x7c, 0x17, 0x92, 0xdd,
            0x96, 0x88, 0xc7, 0x30,
        ];
        const GOLDEN_DIGEST8: u64 = 0x5597_252f_83c6_7a44;

        const {
            assert!(SERVICE_ID == 0x01C2);
            assert!(SCHEMA_DIGEST8 == GOLDEN_DIGEST8);
            assert!(Ping::EXPORT_ID == 1);
            assert!(!HostOnlyProbe::GUEST_EXPORTABLE);
            assert!(Ping::GUEST_EXPORTABLE);
        }
        assert_eq!(SCHEMA_DIGEST, GOLDEN_DIGEST);
        assert_eq!(SCHEMA_DIGEST8, GOLDEN_DIGEST8);
        assert_eq!(Notify::CALL_MODE, CallMode::Oneway);
        assert_eq!(StreamSeq::CALL_MODE, CallMode::ServerStream);
        assert_eq!(BulkRead::CALL_MODE, CallMode::BulkUpgrade);

        let idl = render_varlink_idl(&DESCRIPTOR);
        assert!(idl.contains("interface org.cellos.c2c.diag"));
        assert!(idl.contains("type EchoMeta (repeats: int, byte_len: int)"));
        assert!(idl.contains("type DiagProfile (Fast, Thorough)"));
        assert!(idl.contains(
            "method StreamSeq (count: int, prefix: string, fail_at: ?int) -> (seq: int, label: string)"
        ));
        assert!(idl.contains("error LimitExceeded (requested: int, max_allowed: int)"));
    }
}
