// SPDX-License-Identifier: Apache-2.0
//! Pure `const fn` SHA-256 for compile-time C2C `SCHEMA_DIGEST` calculation.

#![forbid(unsafe_code)]

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const H_INIT: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

const fn compress(state: [u32; 8], block: &[u8; 64]) -> [u32; 8] {
    let mut w = [0u32; 64];
    let mut i = 0;
    while i < 16 {
        let off = i * 4;
        w[i] = u32::from_be_bytes([block[off], block[off + 1], block[off + 2], block[off + 3]]);
        i += 1;
    }
    while i < 64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
        i += 1;
    }

    let mut a = state[0];
    let mut b = state[1];
    let mut c = state[2];
    let mut d = state[3];
    let mut e = state[4];
    let mut f = state[5];
    let mut g = state[6];
    let mut h = state[7];

    let mut t = 0;
    while t < 64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(K[t])
            .wrapping_add(w[t]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
        t += 1;
    }

    [
        state[0].wrapping_add(a),
        state[1].wrapping_add(b),
        state[2].wrapping_add(c),
        state[3].wrapping_add(d),
        state[4].wrapping_add(e),
        state[5].wrapping_add(f),
        state[6].wrapping_add(g),
        state[7].wrapping_add(h),
    ]
}

/// Compute SHA-256 over a slice of byte chunks at compile time (`const fn`).
pub const fn sha256_slices(chunks: &[&[u8]]) -> [u8; 32] {
    let mut state = H_INIT;
    let mut block = [0u8; 64];
    let mut block_len: usize = 0;
    let mut total_bytes: u64 = 0;

    let mut ci = 0;
    while ci < chunks.len() {
        let chunk = chunks[ci];
        let mut bi = 0;
        while bi < chunk.len() {
            block[block_len] = chunk[bi];
            block_len += 1;
            total_bytes += 1;
            if block_len == 64 {
                state = compress(state, &block);
                block = [0u8; 64];
                block_len = 0;
            }
            bi += 1;
        }
        ci += 1;
    }

    block[block_len] = 0x80;
    block_len += 1;
    if block_len > 56 {
        state = compress(state, &block);
        block = [0u8; 64];
    }
    let bit_len = (total_bytes * 8).to_be_bytes();
    let mut k = 0;
    while k < 8 {
        block[56 + k] = bit_len[k];
        k += 1;
    }
    state = compress(state, &block);

    let mut out = [0u8; 32];
    let mut wi = 0;
    while wi < 8 {
        let bytes = state[wi].to_be_bytes();
        out[wi * 4] = bytes[0];
        out[wi * 4 + 1] = bytes[1];
        out[wi * 4 + 2] = bytes[2];
        out[wi * 4 + 3] = bytes[3];
        wi += 1;
    }
    out
}

/// Compute SHA-256 of a contiguous byte slice at compile time (`const fn`).
pub const fn sha256(data: &[u8]) -> [u8; 32] {
    sha256_slices(&[data])
}

/// Extract the little-endian 8-byte wire prefix (`schema_digest8`) from a SHA-256 digest.
pub const fn digest8(digest: &[u8; 32]) -> u64 {
    u64::from_le_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fips_180_4_test_vectors_and_chunk_invariance() {
        const EMPTY: [u8; 32] = sha256(b"");
        assert_eq!(
            EMPTY,
            [
                0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f,
                0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b,
                0x78, 0x52, 0xb8, 0x55
            ]
        );

        const ABC: [u8; 32] = sha256(b"abc");
        assert_eq!(
            ABC,
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad
            ]
        );

        // 56-byte FIPS 180-4 vector (exercises 2-block padding path: block_len > 56)
        const PAD_TWO_BLOCK: &[u8] = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        let single_56 = sha256(PAD_TWO_BLOCK);
        let chunked_56 = sha256_slices(&[
            b"abcdbcde",
            b"cdefdefgefghfghighij",
            b"",
            b"hijkijkljklmklmnlmnomnopnopq",
        ]);
        assert_eq!(single_56, chunked_56);
        assert_eq!(
            single_56,
            [
                0x24, 0x8d, 0x6a, 0x61, 0xd2, 0x06, 0x38, 0xb8, 0xe5, 0xc0, 0x26, 0x93, 0x0c, 0x3e,
                0x60, 0x39, 0xa3, 0x3c, 0xe4, 0x59, 0x64, 0xff, 0x21, 0x67, 0xf6, 0xec, 0xed, 0xd4,
                0x19, 0xdb, 0x06, 0xc1
            ]
        );

        // 112-byte (> 64 B) FIPS 180-4 multi-block vector (exercises full 64-byte compression loop)
        const MULTI_BLOCK_112: &[u8] = b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu";
        assert_eq!(MULTI_BLOCK_112.len(), 112);
        const EXPECTED_112: [u8; 32] = [
            0xcf, 0x5b, 0x16, 0xa7, 0x78, 0xaf, 0x83, 0x80, 0x03, 0x6c, 0xe5, 0x9e, 0x7b, 0x04,
            0x92, 0x37, 0x0b, 0x24, 0x9b, 0x11, 0xe8, 0xf0, 0x7a, 0x51, 0xaf, 0xac, 0x45, 0x03,
            0x7a, 0xfe, 0xe9, 0xd1,
        ];
        const SINGLE_112: [u8; 32] = sha256(MULTI_BLOCK_112);
        assert_eq!(SINGLE_112, EXPECTED_112);
        let chunked_112 = sha256_slices(&[
            &MULTI_BLOCK_112[..31],
            &MULTI_BLOCK_112[31..64],
            &MULTI_BLOCK_112[64..65],
            &MULTI_BLOCK_112[65..],
        ]);
        assert_eq!(chunked_112, EXPECTED_112);
    }
}
