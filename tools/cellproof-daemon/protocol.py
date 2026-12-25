"""Byte-identical Python codec for `libs/wire/src/verify.rs` (`CPW1` v1 protocol)."""

from __future__ import annotations

from dataclasses import dataclass
import struct

MAGIC = b"CPW1"
VERSION = 1

REQUEST_HEADER_LEN = 96
CANCEL_FRAME_LEN = 16
REPLY_HEADER_LEN = 128
PROOF_NOTE_LEN = 64

MAX_SOURCE_BUNDLE_BYTES = 2 * 1024 * 1024
MAX_TIMEOUT_MS = 300_000
MAX_OBLIGATIONS = 256
MAX_IDENT_BYTES = 128
MAX_DETAIL_BYTES = 512

REQ_FLAG_ALLOW_PARTIAL_MANUAL = 1 << 0
REQ_FLAGS_KNOWN = REQ_FLAG_ALLOW_PARTIAL_MANUAL

FRAME_SUBMIT_JOB = 1
FRAME_CANCEL_JOB = 2
FRAME_JOB_REPLY = 3

LANG_TO_CODE = {"rust": 1, "c": 2, "cpp": 3, "zig": 4, "python": 5, "lean4": 6}
CODE_TO_LANG = {v: k for k, v in LANG_TO_CODE.items()}

TIER_TO_CODE = {"L2": 1, "L3": 2, "L4": 3, "V4": 4}
CODE_TO_TIER = {v: k for k, v in TIER_TO_CODE.items()}

ASSURANCE_TO_CODE = {
    "V0": 0,
    "PartialVerified": 1,
    "V1": 2,
    "V2": 3,
    "V3": 4,
    "V4": 5,
}
CODE_TO_ASSURANCE = {v: k for k, v in ASSURANCE_TO_CODE.items()}

VERDICT_TO_CODE = {
    "Proved": 1,
    "PartialVerified": 2,
    "Counterexample": 3,
    "SubsetRefused": 4,
    "AntiCheatBlocked": 5,
    "VacuousSpec": 6,
    "Timeout": 7,
    "ToolUnavailable": 8,
    "PayloadTooLarge": 9,
    "SecurityRefused": 10,
    "Cancelled": 11,
    "Failed": 12,
}
CODE_TO_VERDICT = {v: k for k, v in VERDICT_TO_CODE.items()}

OB_KIND_TO_CODE = {
    "safety": 1,
    "contract": 2,
    "vacuity_sat": 3,
    "theorem": 4,
    "binary_equiv": 5,
}
CODE_TO_OB_KIND = {v: k for k, v in OB_KIND_TO_CODE.items()}

OB_STATUS_TO_CODE = {
    "Proved": 1,
    "Residual": 2,
    "Counterexample": 3,
    "Timeout": 4,
    "Failed": 5,
}
CODE_TO_OB_STATUS = {v: k for k, v in OB_STATUS_TO_CODE.items()}


class WireProtocolError(ValueError):
    pass


@dataclass(frozen=True)
class VerifyJobRequestPy:
    job_id: int
    language: str
    target_tier: str
    allow_partial_manual: bool
    timeout_ms: int
    spec_sha256: bytes
    source_bundle_sha256: bytes
    function: str
    bundle: bytes

    def encode(self) -> bytes:
        fn_b = self.function.encode("utf-8")
        if not (1 <= len(fn_b) <= MAX_IDENT_BYTES):
            raise WireProtocolError("function length out of range")
        if not (1 <= len(self.bundle) <= MAX_SOURCE_BUNDLE_BYTES):
            raise WireProtocolError("bundle length out of range")
        if not (1 <= self.timeout_ms <= MAX_TIMEOUT_MS):
            raise WireProtocolError("timeout_ms out of range")
        if len(self.spec_sha256) != 32 or len(self.source_bundle_sha256) != 32:
            raise WireProtocolError("sha256 must be 32 bytes")
        flags = REQ_FLAG_ALLOW_PARTIAL_MANUAL if self.allow_partial_manual else 0
        hdr = struct.pack(
            "<4sBBBBHHIQ32s32sHI2s",
            MAGIC,
            VERSION,
            FRAME_SUBMIT_JOB,
            LANG_TO_CODE[self.language],
            TIER_TO_CODE[self.target_tier],
            flags,
            0,
            self.timeout_ms,
            self.job_id,
            self.spec_sha256,
            self.source_bundle_sha256,
            len(fn_b),
            len(self.bundle),
            b"\x00\x00",
        )
        assert len(hdr) == REQUEST_HEADER_LEN
        return hdr + fn_b + self.bundle

    @classmethod
    def decode(cls, buf: bytes) -> VerifyJobRequestPy:
        if len(buf) < REQUEST_HEADER_LEN:
            raise WireProtocolError("truncated request header")
        (
            magic,
            ver,
            kind,
            lang_c,
            tier_c,
            flags,
            rsv16,
            timeout_ms,
            job_id,
            spec_sha,
            bundle_sha,
            fn_len,
            bundle_len,
            rsv_tail,
        ) = struct.unpack_from("<4sBBBBHHIQ32s32sHI2s", buf, 0)
        if magic != MAGIC or ver != VERSION or kind != FRAME_SUBMIT_JOB:
            raise WireProtocolError("bad request magic/version/kind")
        if (flags & ~REQ_FLAGS_KNOWN) != 0 or rsv16 != 0 or rsv_tail != b"\x00\x00":
            raise WireProtocolError("non-zero reserved bits")
        if lang_c not in CODE_TO_LANG or tier_c not in CODE_TO_TIER:
            raise WireProtocolError("unknown language or tier code")
        if not (1 <= timeout_ms <= MAX_TIMEOUT_MS):
            raise WireProtocolError("invalid timeout_ms")
        if not (1 <= fn_len <= MAX_IDENT_BYTES):
            raise WireProtocolError("invalid function length")
        if bundle_len == 0 or bundle_len > MAX_SOURCE_BUNDLE_BYTES:
            raise WireProtocolError("PayloadTooLarge")
        total = REQUEST_HEADER_LEN + fn_len + bundle_len
        if len(buf) != total:
            raise WireProtocolError("frame length mismatch")
        fn_str = buf[REQUEST_HEADER_LEN : REQUEST_HEADER_LEN + fn_len].decode("utf-8")
        bundle = buf[REQUEST_HEADER_LEN + fn_len : total]
        return cls(
            job_id=job_id,
            language=CODE_TO_LANG[lang_c],
            target_tier=CODE_TO_TIER[tier_c],
            allow_partial_manual=bool(flags & REQ_FLAG_ALLOW_PARTIAL_MANUAL),
            timeout_ms=timeout_ms,
            spec_sha256=spec_sha,
            source_bundle_sha256=bundle_sha,
            function=fn_str,
            bundle=bundle,
        )


@dataclass(frozen=True)
class CancelVerifyJobPy:
    job_id: int

    def encode(self) -> bytes:
        return struct.pack("<4sBBBBQ", MAGIC, VERSION, FRAME_CANCEL_JOB, 0, 0, self.job_id)

    @classmethod
    def decode(cls, buf: bytes) -> CancelVerifyJobPy:
        if len(buf) != CANCEL_FRAME_LEN:
            raise WireProtocolError("bad cancel frame length")
        magic, ver, kind, r0, r1, job_id = struct.unpack("<4sBBBBQ", buf)
        if magic != MAGIC or ver != VERSION or kind != FRAME_CANCEL_JOB or r0 != 0 or r1 != 0:
            raise WireProtocolError("bad cancel frame")
        return cls(job_id=job_id)


@dataclass(frozen=True)
class ObligationStatusRecordPy:
    function: str
    kind: str
    status: str
    elapsed_ms: int
    solver: str
    detail: str = ""


@dataclass(frozen=True)
class VerifyJobReplyPy:
    job_id: int
    verdict: str
    assurance: str
    proved_count: int
    total_count: int
    residual_count: int
    elapsed_ms: int
    summary: str
    counterexample: str
    proof_note: bytes
    worker_sig_tag: bytes
    obligations: tuple[ObligationStatusRecordPy, ...]

    def encode(self) -> bytes:
        sum_b = self.summary.encode("utf-8")[:MAX_DETAIL_BYTES]
        cex_b = self.counterexample.encode("utf-8")[:MAX_DETAIL_BYTES]
        if len(self.proof_note) != PROOF_NOTE_LEN or len(self.worker_sig_tag) != 32:
            raise WireProtocolError("invalid proof_note or worker_sig_tag size")
        hdr = struct.pack(
            "<4sBBBBHHHHQIHH64s32s",
            MAGIC,
            VERSION,
            FRAME_JOB_REPLY,
            VERDICT_TO_CODE[self.verdict],
            ASSURANCE_TO_CODE[self.assurance],
            self.proved_count,
            self.total_count,
            self.residual_count,
            len(self.obligations),
            self.job_id,
            self.elapsed_ms,
            len(sum_b),
            len(cex_b),
            self.proof_note,
            self.worker_sig_tag,
        )
        assert len(hdr) == REPLY_HEADER_LEN
        parts = [hdr, sum_b, cex_b]
        for ob in self.obligations:
            fn_b = ob.function.encode("utf-8")[:MAX_IDENT_BYTES]
            sol_b = ob.solver.encode("utf-8")[:MAX_IDENT_BYTES]
            det_b = ob.detail.encode("utf-8")[:MAX_DETAIL_BYTES]
            parts.append(
                struct.pack(
                    "<HBBIHH",
                    len(fn_b),
                    OB_KIND_TO_CODE[ob.kind],
                    OB_STATUS_TO_CODE[ob.status],
                    max(0, ob.elapsed_ms),
                    len(sol_b),
                    len(det_b),
                )
            )
            parts.extend((fn_b, sol_b, det_b))
        return b"".join(parts)

    @classmethod
    def decode(cls, buf: bytes) -> VerifyJobReplyPy:
        if len(buf) < REPLY_HEADER_LEN:
            raise WireProtocolError("truncated reply header")
        (
            magic,
            ver,
            kind,
            verdict_c,
            assur_c,
            proved_c,
            total_c,
            res_c,
            ob_count,
            job_id,
            elapsed_ms,
            sum_len,
            cex_len,
            proof_note,
            sig_tag,
        ) = struct.unpack_from("<4sBBBBHHHHQIHH64s32s", buf, 0)
        if magic != MAGIC or ver != VERSION or kind != FRAME_JOB_REPLY:
            raise WireProtocolError("bad reply header")
        cursor = REPLY_HEADER_LEN
        summary = buf[cursor : cursor + sum_len].decode("utf-8")
        cursor += sum_len
        cex = buf[cursor : cursor + cex_len].decode("utf-8")
        cursor += cex_len
        obs: list[ObligationStatusRecordPy] = []
        for _ in range(ob_count):
            fn_len, okind, ostat, oelapsed, sol_len, det_len = struct.unpack_from(
                "<HBBIHH", buf, cursor
            )
            cursor += 12
            fn_s = buf[cursor : cursor + fn_len].decode("utf-8")
            cursor += fn_len
            sol_s = buf[cursor : cursor + sol_len].decode("utf-8")
            cursor += sol_len
            det_s = buf[cursor : cursor + det_len].decode("utf-8")
            cursor += det_len
            obs.append(
                ObligationStatusRecordPy(
                    function=fn_s,
                    kind=CODE_TO_OB_KIND[okind],
                    status=CODE_TO_OB_STATUS[ostat],
                    elapsed_ms=oelapsed,
                    solver=sol_s,
                    detail=det_s,
                )
            )
        if cursor != len(buf):
            raise WireProtocolError("trailing bytes in reply")
        return cls(
            job_id=job_id,
            verdict=CODE_TO_VERDICT[verdict_c],
            assurance=CODE_TO_ASSURANCE[assur_c],
            proved_count=proved_c,
            total_count=total_c,
            residual_count=res_c,
            elapsed_ms=elapsed_ms,
            summary=summary,
            counterexample=cex,
            proof_note=proof_note,
            worker_sig_tag=sig_tag,
            obligations=tuple(obs),
        )
