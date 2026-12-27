/* Cryptographic hashing, HMAC/PBKDF2, encoding and random bytes.
   Portable C17; no external crypto library is required. */

#if !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "ironrt.h"

#include <stdint.h>
#include <string.h>

#if defined(_WIN32)
#include <windows.h>
#else
#include <fcntl.h>
#include <unistd.h>
#endif

/* ABI-compatible with the compiler-generated slice struct `{ uint8_t* data; size_t len; }`. */
typedef struct IronCryptoBytes {
    const uint8_t* data;
    size_t len;
} IronCryptoBytes;

static void out_bytes(IronString* out, const uint8_t* data, size_t len) {
    iron_string_reserve(out, len);
    if (len > 0) {
        memcpy(out->data + out->len, data, len);
    }
    out->len += len;
    out->data[out->len] = '\0';
}

static uint32_t rotl32(uint32_t x, uint32_t n) {
    return (x << n) | (x >> (32u - n));
}

static uint32_t rotr32(uint32_t x, uint32_t n) {
    return (x >> n) | (x << (32u - n));
}

static uint64_t rotr64(uint64_t x, uint32_t n) {
    return (x >> n) | (x << (64u - n));
}

static uint32_t load_be32(const uint8_t* p) {
    return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) |
           ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}

static uint32_t load_le32(const uint8_t* p) {
    return ((uint32_t)p[0]) | ((uint32_t)p[1] << 8) |
           ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static uint64_t load_be64(const uint8_t* p) {
    return ((uint64_t)load_be32(p) << 32) | (uint64_t)load_be32(p + 4);
}

static void store_be32(uint8_t* p, uint32_t v) {
    p[0] = (uint8_t)(v >> 24);
    p[1] = (uint8_t)(v >> 16);
    p[2] = (uint8_t)(v >> 8);
    p[3] = (uint8_t)v;
}

static void store_le32(uint8_t* p, uint32_t v) {
    p[0] = (uint8_t)v;
    p[1] = (uint8_t)(v >> 8);
    p[2] = (uint8_t)(v >> 16);
    p[3] = (uint8_t)(v >> 24);
}

static void store_be64(uint8_t* p, uint64_t v) {
    store_be32(p, (uint32_t)(v >> 32));
    store_be32(p + 4, (uint32_t)v);
}

/* ------------------------------------------------------------------ */
/* MD5                                                                 */
/* ------------------------------------------------------------------ */

typedef struct {
    uint32_t h[4];
    uint64_t total;
    uint8_t buf[64];
    size_t buf_len;
} Md5Ctx;

static const uint32_t MD5_K[64] = {
    0xd76aa478u, 0xe8c7b756u, 0x242070dbu, 0xc1bdceeeu,
    0xf57c0fafu, 0x4787c62au, 0xa8304613u, 0xfd469501u,
    0x698098d8u, 0x8b44f7afu, 0xffff5bb1u, 0x895cd7beu,
    0x6b901122u, 0xfd987193u, 0xa679438eu, 0x49b40821u,
    0xf61e2562u, 0xc040b340u, 0x265e5a51u, 0xe9b6c7aau,
    0xd62f105du, 0x02441453u, 0xd8a1e681u, 0xe7d3fbc8u,
    0x21e1cde6u, 0xc33707d6u, 0xf4d50d87u, 0x455a14edu,
    0xa9e3e905u, 0xfcefa3f8u, 0x676f02d9u, 0x8d2a4c8au,
    0xfffa3942u, 0x8771f681u, 0x6d9d6122u, 0xfde5380cu,
    0xa4beea44u, 0x4bdecfa9u, 0xf6bb4b60u, 0xbebfbc70u,
    0x289b7ec6u, 0xeaa127fau, 0xd4ef3085u, 0x04881d05u,
    0xd9d4d039u, 0xe6db99e5u, 0x1fa27cf8u, 0xc4ac5665u,
    0xf4292244u, 0x432aff97u, 0xab9423a7u, 0xfc93a039u,
    0x655b59c3u, 0x8f0ccc92u, 0xffeff47du, 0x85845dd1u,
    0x6fa87e4fu, 0xfe2ce6e0u, 0xa3014314u, 0x4e0811a1u,
    0xf7537e82u, 0xbd3af235u, 0x2ad7d2bbu, 0xeb86d391u,
};

static const uint32_t MD5_S[64] = {
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
    5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
    4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
    6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
};

static void md5_block(Md5Ctx* ctx, const uint8_t* block) {
    uint32_t m[16];
    for (int i = 0; i < 16; i++) {
        m[i] = load_le32(block + i * 4);
    }
    uint32_t a = ctx->h[0];
    uint32_t b = ctx->h[1];
    uint32_t c = ctx->h[2];
    uint32_t d = ctx->h[3];
    for (int i = 0; i < 64; i++) {
        uint32_t f;
        int g;
        if (i < 16) {
            f = (b & c) | (~b & d);
            g = i;
        } else if (i < 32) {
            f = (d & b) | (~d & c);
            g = (5 * i + 1) % 16;
        } else if (i < 48) {
            f = b ^ c ^ d;
            g = (3 * i + 5) % 16;
        } else {
            f = c ^ (b | ~d);
            g = (7 * i) % 16;
        }
        uint32_t temp = d;
        d = c;
        c = b;
        b = b + rotl32(a + f + MD5_K[i] + m[g], MD5_S[i]);
        a = temp;
    }
    ctx->h[0] += a;
    ctx->h[1] += b;
    ctx->h[2] += c;
    ctx->h[3] += d;
}

static void md5_init(Md5Ctx* ctx) {
    ctx->h[0] = 0x67452301u;
    ctx->h[1] = 0xefcdab89u;
    ctx->h[2] = 0x98badcfeu;
    ctx->h[3] = 0x10325476u;
    ctx->total = 0;
    ctx->buf_len = 0;
}

static void md5_update(Md5Ctx* ctx, const uint8_t* data, size_t len) {
    ctx->total += len;
    while (len > 0) {
        size_t take = 64 - ctx->buf_len;
        if (take > len) {
            take = len;
        }
        memcpy(ctx->buf + ctx->buf_len, data, take);
        ctx->buf_len += take;
        data += take;
        len -= take;
        if (ctx->buf_len == 64) {
            md5_block(ctx, ctx->buf);
            ctx->buf_len = 0;
        }
    }
}

static void md5_final(Md5Ctx* ctx, uint8_t out[16]) {
    uint64_t bits = ctx->total * 8;
    uint8_t pad[72];
    memset(pad, 0, sizeof(pad));
    pad[0] = 0x80;
    size_t pad_len = (ctx->buf_len < 56) ? (56 - ctx->buf_len) : (120 - ctx->buf_len);
    md5_update(ctx, pad, pad_len);
    uint8_t lenbuf[8];
    for (int i = 0; i < 8; i++) {
        lenbuf[i] = (uint8_t)(bits >> (8 * i));
    }
    md5_update(ctx, lenbuf, 8);
    for (int i = 0; i < 4; i++) {
        store_le32(out + i * 4, ctx->h[i]);
    }
}

void iron_crypto_md5(IronCryptoBytes data, IronString* out) {
    Md5Ctx ctx;
    uint8_t digest[16];
    md5_init(&ctx);
    md5_update(&ctx, data.data, data.len);
    md5_final(&ctx, digest);
    out_bytes(out, digest, sizeof(digest));
}

/* ------------------------------------------------------------------ */
/* SHA-1                                                               */
/* ------------------------------------------------------------------ */

typedef struct {
    uint32_t h[5];
    uint64_t total;
    uint8_t buf[64];
    size_t buf_len;
} Sha1Ctx;

static void sha1_block(Sha1Ctx* ctx, const uint8_t* block) {
    uint32_t w[80];
    for (int i = 0; i < 16; i++) {
        w[i] = load_be32(block + i * 4);
    }
    for (int i = 16; i < 80; i++) {
        w[i] = rotl32(w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16], 1);
    }
    uint32_t a = ctx->h[0];
    uint32_t b = ctx->h[1];
    uint32_t c = ctx->h[2];
    uint32_t d = ctx->h[3];
    uint32_t e = ctx->h[4];
    for (int i = 0; i < 80; i++) {
        uint32_t f;
        uint32_t k;
        if (i < 20) {
            f = (b & c) | (~b & d);
            k = 0x5a827999u;
        } else if (i < 40) {
            f = b ^ c ^ d;
            k = 0x6ed9eba1u;
        } else if (i < 60) {
            f = (b & c) | (b & d) | (c & d);
            k = 0x8f1bbcdcu;
        } else {
            f = b ^ c ^ d;
            k = 0xca62c1d6u;
        }
        uint32_t temp = rotl32(a, 5) + f + e + k + w[i];
        e = d;
        d = c;
        c = rotl32(b, 30);
        b = a;
        a = temp;
    }
    ctx->h[0] += a;
    ctx->h[1] += b;
    ctx->h[2] += c;
    ctx->h[3] += d;
    ctx->h[4] += e;
}

static void sha1_init(Sha1Ctx* ctx) {
    ctx->h[0] = 0x67452301u;
    ctx->h[1] = 0xefcdab89u;
    ctx->h[2] = 0x98badcfeu;
    ctx->h[3] = 0x10325476u;
    ctx->h[4] = 0xc3d2e1f0u;
    ctx->total = 0;
    ctx->buf_len = 0;
}

static void sha1_update(Sha1Ctx* ctx, const uint8_t* data, size_t len) {
    ctx->total += len;
    while (len > 0) {
        size_t take = 64 - ctx->buf_len;
        if (take > len) {
            take = len;
        }
        memcpy(ctx->buf + ctx->buf_len, data, take);
        ctx->buf_len += take;
        data += take;
        len -= take;
        if (ctx->buf_len == 64) {
            sha1_block(ctx, ctx->buf);
            ctx->buf_len = 0;
        }
    }
}

static void sha1_final(Sha1Ctx* ctx, uint8_t out[20]) {
    uint64_t bits = ctx->total * 8;
    uint8_t pad[72];
    memset(pad, 0, sizeof(pad));
    pad[0] = 0x80;
    size_t pad_len = (ctx->buf_len < 56) ? (56 - ctx->buf_len) : (120 - ctx->buf_len);
    sha1_update(ctx, pad, pad_len);
    uint8_t lenbuf[8];
    store_be64(lenbuf, bits);
    sha1_update(ctx, lenbuf, 8);
    for (int i = 0; i < 5; i++) {
        store_be32(out + i * 4, ctx->h[i]);
    }
}

void iron_crypto_sha1(IronCryptoBytes data, IronString* out) {
    Sha1Ctx ctx;
    uint8_t digest[20];
    sha1_init(&ctx);
    sha1_update(&ctx, data.data, data.len);
    sha1_final(&ctx, digest);
    out_bytes(out, digest, sizeof(digest));
}

/* ------------------------------------------------------------------ */
/* SHA-256                                                             */
/* ------------------------------------------------------------------ */

typedef struct {
    uint32_t h[8];
    uint64_t total;
    uint8_t buf[64];
    size_t buf_len;
} Sha256Ctx;

static const uint32_t SHA256_K[64] = {
    0x428a2f98u, 0x71374491u, 0xb5c0fbcfu, 0xe9b5dba5u,
    0x3956c25bu, 0x59f111f1u, 0x923f82a4u, 0xab1c5ed5u,
    0xd807aa98u, 0x12835b01u, 0x243185beu, 0x550c7dc3u,
    0x72be5d74u, 0x80deb1feu, 0x9bdc06a7u, 0xc19bf174u,
    0xe49b69c1u, 0xefbe4786u, 0x0fc19dc6u, 0x240ca1ccu,
    0x2de92c6fu, 0x4a7484aau, 0x5cb0a9dcu, 0x76f988dau,
    0x983e5152u, 0xa831c66du, 0xb00327c8u, 0xbf597fc7u,
    0xc6e00bf3u, 0xd5a79147u, 0x06ca6351u, 0x14292967u,
    0x27b70a85u, 0x2e1b2138u, 0x4d2c6dfcu, 0x53380d13u,
    0x650a7354u, 0x766a0abbu, 0x81c2c92eu, 0x92722c85u,
    0xa2bfe8a1u, 0xa81a664bu, 0xc24b8b70u, 0xc76c51a3u,
    0xd192e819u, 0xd6990624u, 0xf40e3585u, 0x106aa070u,
    0x19a4c116u, 0x1e376c08u, 0x2748774cu, 0x34b0bcb5u,
    0x391c0cb3u, 0x4ed8aa4au, 0x5b9cca4fu, 0x682e6ff3u,
    0x748f82eeu, 0x78a5636fu, 0x84c87814u, 0x8cc70208u,
    0x90befffau, 0xa4506cebu, 0xbef9a3f7u, 0xc67178f2u,
};

static void sha256_block(Sha256Ctx* ctx, const uint8_t* block) {
    uint32_t w[64];
    for (int i = 0; i < 16; i++) {
        w[i] = load_be32(block + i * 4);
    }
    for (int i = 16; i < 64; i++) {
        uint32_t s0 = rotr32(w[i - 15], 7) ^ rotr32(w[i - 15], 18) ^ (w[i - 15] >> 3);
        uint32_t s1 = rotr32(w[i - 2], 17) ^ rotr32(w[i - 2], 19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }
    uint32_t a = ctx->h[0];
    uint32_t b = ctx->h[1];
    uint32_t c = ctx->h[2];
    uint32_t d = ctx->h[3];
    uint32_t e = ctx->h[4];
    uint32_t f = ctx->h[5];
    uint32_t g = ctx->h[6];
    uint32_t h = ctx->h[7];
    for (int i = 0; i < 64; i++) {
        uint32_t S1 = rotr32(e, 6) ^ rotr32(e, 11) ^ rotr32(e, 25);
        uint32_t ch = (e & f) ^ (~e & g);
        uint32_t temp1 = h + S1 + ch + SHA256_K[i] + w[i];
        uint32_t S0 = rotr32(a, 2) ^ rotr32(a, 13) ^ rotr32(a, 22);
        uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
        uint32_t temp2 = S0 + maj;
        h = g;
        g = f;
        f = e;
        e = d + temp1;
        d = c;
        c = b;
        b = a;
        a = temp1 + temp2;
    }
    ctx->h[0] += a;
    ctx->h[1] += b;
    ctx->h[2] += c;
    ctx->h[3] += d;
    ctx->h[4] += e;
    ctx->h[5] += f;
    ctx->h[6] += g;
    ctx->h[7] += h;
}

static void sha256_init(Sha256Ctx* ctx) {
    ctx->h[0] = 0x6a09e667u;
    ctx->h[1] = 0xbb67ae85u;
    ctx->h[2] = 0x3c6ef372u;
    ctx->h[3] = 0xa54ff53au;
    ctx->h[4] = 0x510e527fu;
    ctx->h[5] = 0x9b05688cu;
    ctx->h[6] = 0x1f83d9abu;
    ctx->h[7] = 0x5be0cd19u;
    ctx->total = 0;
    ctx->buf_len = 0;
}

static void sha256_update(Sha256Ctx* ctx, const uint8_t* data, size_t len) {
    ctx->total += len;
    while (len > 0) {
        size_t take = 64 - ctx->buf_len;
        if (take > len) {
            take = len;
        }
        memcpy(ctx->buf + ctx->buf_len, data, take);
        ctx->buf_len += take;
        data += take;
        len -= take;
        if (ctx->buf_len == 64) {
            sha256_block(ctx, ctx->buf);
            ctx->buf_len = 0;
        }
    }
}

static void sha256_final(Sha256Ctx* ctx, uint8_t out[32]) {
    uint64_t bits = ctx->total * 8;
    uint8_t pad[72];
    memset(pad, 0, sizeof(pad));
    pad[0] = 0x80;
    size_t pad_len = (ctx->buf_len < 56) ? (56 - ctx->buf_len) : (120 - ctx->buf_len);
    sha256_update(ctx, pad, pad_len);
    uint8_t lenbuf[8];
    store_be64(lenbuf, bits);
    sha256_update(ctx, lenbuf, 8);
    for (int i = 0; i < 8; i++) {
        store_be32(out + i * 4, ctx->h[i]);
    }
}

void iron_crypto_sha256(IronCryptoBytes data, IronString* out) {
    Sha256Ctx ctx;
    uint8_t digest[32];
    sha256_init(&ctx);
    sha256_update(&ctx, data.data, data.len);
    sha256_final(&ctx, digest);
    out_bytes(out, digest, sizeof(digest));
}

/* ------------------------------------------------------------------ */
/* SHA-512                                                             */
/* ------------------------------------------------------------------ */

typedef struct {
    uint64_t h[8];
    uint64_t total;
    uint8_t buf[128];
    size_t buf_len;
} Sha512Ctx;

static const uint64_t SHA512_K[80] = {
    0x428a2f98d728ae22ULL, 0x7137449123ef65cdULL,
    0xb5c0fbcfec4d3b2fULL, 0xe9b5dba58189dbbcULL,
    0x3956c25bf348b538ULL, 0x59f111f1b605d019ULL,
    0x923f82a4af194f9bULL, 0xab1c5ed5da6d8118ULL,
    0xd807aa98a3030242ULL, 0x12835b0145706fbeULL,
    0x243185be4ee4b28cULL, 0x550c7dc3d5ffb4e2ULL,
    0x72be5d74f27b896fULL, 0x80deb1fe3b1696b1ULL,
    0x9bdc06a725c71235ULL, 0xc19bf174cf692694ULL,
    0xe49b69c19ef14ad2ULL, 0xefbe4786384f25e3ULL,
    0x0fc19dc68b8cd5b5ULL, 0x240ca1cc77ac9c65ULL,
    0x2de92c6f592b0275ULL, 0x4a7484aa6ea6e483ULL,
    0x5cb0a9dcbd41fbd4ULL, 0x76f988da831153b5ULL,
    0x983e5152ee66dfabULL, 0xa831c66d2db43210ULL,
    0xb00327c898fb213fULL, 0xbf597fc7beef0ee4ULL,
    0xc6e00bf33da88fc2ULL, 0xd5a79147930aa725ULL,
    0x06ca6351e003826fULL, 0x142929670a0e6e70ULL,
    0x27b70a8546d22ffcULL, 0x2e1b21385c26c926ULL,
    0x4d2c6dfc5ac42aedULL, 0x53380d139d95b3dfULL,
    0x650a73548baf63deULL, 0x766a0abb3c77b2a8ULL,
    0x81c2c92e47edaee6ULL, 0x92722c851482353bULL,
    0xa2bfe8a14cf10364ULL, 0xa81a664bbc423001ULL,
    0xc24b8b70d0f89791ULL, 0xc76c51a30654be30ULL,
    0xd192e819d6ef5218ULL, 0xd69906245565a910ULL,
    0xf40e35855771202aULL, 0x106aa07032bbd1b8ULL,
    0x19a4c116b8d2d0c8ULL, 0x1e376c085141ab53ULL,
    0x2748774cdf8eeb99ULL, 0x34b0bcb5e19b48a8ULL,
    0x391c0cb3c5c95a63ULL, 0x4ed8aa4ae3418acbULL,
    0x5b9cca4f7763e373ULL, 0x682e6ff3d6b2b8a3ULL,
    0x748f82ee5defb2fcULL, 0x78a5636f43172f60ULL,
    0x84c87814a1f0ab72ULL, 0x8cc702081a6439ecULL,
    0x90befffa23631e28ULL, 0xa4506cebde82bde9ULL,
    0xbef9a3f7b2c67915ULL, 0xc67178f2e372532bULL,
    0xca273eceea26619cULL, 0xd186b8c721c0c207ULL,
    0xeada7dd6cde0eb1eULL, 0xf57d4f7fee6ed178ULL,
    0x06f067aa72176fbaULL, 0x0a637dc5a2c898a6ULL,
    0x113f9804bef90daeULL, 0x1b710b35131c471bULL,
    0x28db77f523047d84ULL, 0x32caab7b40c72493ULL,
    0x3c9ebe0a15c9bebcULL, 0x431d67c49c100d4cULL,
    0x4cc5d4becb3e42b6ULL, 0x597f299cfc657e2aULL,
    0x5fcb6fab3ad6faecULL, 0x6c44198c4a475817ULL,
};

static void sha512_block(Sha512Ctx* ctx, const uint8_t* block) {
    uint64_t w[80];
    for (int i = 0; i < 16; i++) {
        w[i] = load_be64(block + i * 8);
    }
    for (int i = 16; i < 80; i++) {
        uint64_t s0 = rotr64(w[i - 15], 1) ^ rotr64(w[i - 15], 8) ^ (w[i - 15] >> 7);
        uint64_t s1 = rotr64(w[i - 2], 19) ^ rotr64(w[i - 2], 61) ^ (w[i - 2] >> 6);
        w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }
    uint64_t a = ctx->h[0];
    uint64_t b = ctx->h[1];
    uint64_t c = ctx->h[2];
    uint64_t d = ctx->h[3];
    uint64_t e = ctx->h[4];
    uint64_t f = ctx->h[5];
    uint64_t g = ctx->h[6];
    uint64_t h = ctx->h[7];
    for (int i = 0; i < 80; i++) {
        uint64_t S1 = rotr64(e, 14) ^ rotr64(e, 18) ^ rotr64(e, 41);
        uint64_t ch = (e & f) ^ (~e & g);
        uint64_t temp1 = h + S1 + ch + SHA512_K[i] + w[i];
        uint64_t S0 = rotr64(a, 28) ^ rotr64(a, 34) ^ rotr64(a, 39);
        uint64_t maj = (a & b) ^ (a & c) ^ (b & c);
        uint64_t temp2 = S0 + maj;
        h = g;
        g = f;
        f = e;
        e = d + temp1;
        d = c;
        c = b;
        b = a;
        a = temp1 + temp2;
    }
    ctx->h[0] += a;
    ctx->h[1] += b;
    ctx->h[2] += c;
    ctx->h[3] += d;
    ctx->h[4] += e;
    ctx->h[5] += f;
    ctx->h[6] += g;
    ctx->h[7] += h;
}

static void sha512_init(Sha512Ctx* ctx) {
    ctx->h[0] = 0x6a09e667f3bcc908ULL;
    ctx->h[1] = 0xbb67ae8584caa73bULL;
    ctx->h[2] = 0x3c6ef372fe94f82bULL;
    ctx->h[3] = 0xa54ff53a5f1d36f1ULL;
    ctx->h[4] = 0x510e527fade682d1ULL;
    ctx->h[5] = 0x9b05688c2b3e6c1fULL;
    ctx->h[6] = 0x1f83d9abfb41bd6bULL;
    ctx->h[7] = 0x5be0cd19137e2179ULL;
    ctx->total = 0;
    ctx->buf_len = 0;
}

static void sha512_update(Sha512Ctx* ctx, const uint8_t* data, size_t len) {
    ctx->total += len;
    while (len > 0) {
        size_t take = 128 - ctx->buf_len;
        if (take > len) {
            take = len;
        }
        memcpy(ctx->buf + ctx->buf_len, data, take);
        ctx->buf_len += take;
        data += take;
        len -= take;
        if (ctx->buf_len == 128) {
            sha512_block(ctx, ctx->buf);
            ctx->buf_len = 0;
        }
    }
}

static void sha512_final(Sha512Ctx* ctx, uint8_t out[64]) {
    uint64_t bits_hi = ctx->total >> 61;
    uint64_t bits_lo = ctx->total << 3;
    uint8_t pad[144];
    memset(pad, 0, sizeof(pad));
    pad[0] = 0x80;
    size_t pad_len = (ctx->buf_len < 112) ? (112 - ctx->buf_len) : (240 - ctx->buf_len);
    sha512_update(ctx, pad, pad_len);
    uint8_t lenbuf[16];
    store_be64(lenbuf, bits_hi);
    store_be64(lenbuf + 8, bits_lo);
    sha512_update(ctx, lenbuf, 16);
    for (int i = 0; i < 8; i++) {
        store_be64(out + i * 8, ctx->h[i]);
    }
}

void iron_crypto_sha512(IronCryptoBytes data, IronString* out) {
    Sha512Ctx ctx;
    uint8_t digest[64];
    sha512_init(&ctx);
    sha512_update(&ctx, data.data, data.len);
    sha512_final(&ctx, digest);
    out_bytes(out, digest, sizeof(digest));
}

/* ------------------------------------------------------------------ */
/* HMAC                                                                */
/* ------------------------------------------------------------------ */

static void hmac_sha1(IronCryptoBytes key, IronCryptoBytes data, uint8_t out[20]) {
    uint8_t k[64];
    memset(k, 0, sizeof(k));
    if (key.len > sizeof(k)) {
        Sha1Ctx c;
        sha1_init(&c);
        sha1_update(&c, key.data, key.len);
        sha1_final(&c, k);
    } else if (key.len > 0) {
        memcpy(k, key.data, key.len);
    }
    uint8_t ipad[64];
    uint8_t opad[64];
    for (int i = 0; i < 64; i++) {
        ipad[i] = (uint8_t)(k[i] ^ 0x36);
        opad[i] = (uint8_t)(k[i] ^ 0x5c);
    }
    uint8_t inner[20];
    Sha1Ctx c;
    sha1_init(&c);
    sha1_update(&c, ipad, sizeof(ipad));
    sha1_update(&c, data.data, data.len);
    sha1_final(&c, inner);
    sha1_init(&c);
    sha1_update(&c, opad, sizeof(opad));
    sha1_update(&c, inner, sizeof(inner));
    sha1_final(&c, out);
}

void iron_crypto_hmac_sha1(IronCryptoBytes key, IronCryptoBytes data, IronString* out) {
    uint8_t digest[20];
    hmac_sha1(key, data, digest);
    out_bytes(out, digest, sizeof(digest));
}

static void hmac_sha256(IronCryptoBytes key, IronCryptoBytes data, uint8_t out[32]) {
    uint8_t k[64];
    memset(k, 0, sizeof(k));
    if (key.len > sizeof(k)) {
        Sha256Ctx c;
        sha256_init(&c);
        sha256_update(&c, key.data, key.len);
        sha256_final(&c, k);
    } else if (key.len > 0) {
        memcpy(k, key.data, key.len);
    }
    uint8_t ipad[64];
    uint8_t opad[64];
    for (int i = 0; i < 64; i++) {
        ipad[i] = (uint8_t)(k[i] ^ 0x36);
        opad[i] = (uint8_t)(k[i] ^ 0x5c);
    }
    uint8_t inner[32];
    Sha256Ctx c;
    sha256_init(&c);
    sha256_update(&c, ipad, sizeof(ipad));
    sha256_update(&c, data.data, data.len);
    sha256_final(&c, inner);
    sha256_init(&c);
    sha256_update(&c, opad, sizeof(opad));
    sha256_update(&c, inner, sizeof(inner));
    sha256_final(&c, out);
}

void iron_crypto_hmac_sha256(IronCryptoBytes key, IronCryptoBytes data, IronString* out) {
    uint8_t digest[32];
    hmac_sha256(key, data, digest);
    out_bytes(out, digest, sizeof(digest));
}

static void hmac_sha512(IronCryptoBytes key, IronCryptoBytes data, uint8_t out[64]) {
    uint8_t k[128];
    memset(k, 0, sizeof(k));
    if (key.len > sizeof(k)) {
        Sha512Ctx c;
        sha512_init(&c);
        sha512_update(&c, key.data, key.len);
        sha512_final(&c, k);
    } else if (key.len > 0) {
        memcpy(k, key.data, key.len);
    }
    uint8_t ipad[128];
    uint8_t opad[128];
    for (int i = 0; i < 128; i++) {
        ipad[i] = (uint8_t)(k[i] ^ 0x36);
        opad[i] = (uint8_t)(k[i] ^ 0x5c);
    }
    uint8_t inner[64];
    Sha512Ctx c;
    sha512_init(&c);
    sha512_update(&c, ipad, sizeof(ipad));
    sha512_update(&c, data.data, data.len);
    sha512_final(&c, inner);
    sha512_init(&c);
    sha512_update(&c, opad, sizeof(opad));
    sha512_update(&c, inner, sizeof(inner));
    sha512_final(&c, out);
}

void iron_crypto_hmac_sha512(IronCryptoBytes key, IronCryptoBytes data, IronString* out) {
    uint8_t digest[64];
    hmac_sha512(key, data, digest);
    out_bytes(out, digest, sizeof(digest));
}

/* ------------------------------------------------------------------ */
/* PBKDF2-HMAC-SHA256                                                  */
/* ------------------------------------------------------------------ */

void iron_crypto_pbkdf2_sha256(
    IronCryptoBytes password,
    IronCryptoBytes salt,
    uint32_t iterations,
    size_t dk_len,
    IronString* out
) {
    if (iterations == 0) {
        iterations = 1;
    }
    const size_t hlen = 32;
    size_t blocks = (dk_len + hlen - 1) / hlen;
    if (blocks == 0) {
        return;
    }
    uint8_t* msg = (uint8_t*)iron_alloc(salt.len + 4);
    if (salt.len > 0) {
        memcpy(msg, salt.data, salt.len);
    }
    for (size_t i = 1; i <= blocks; i++) {
        uint32_t counter = (uint32_t)i;
        msg[salt.len] = (uint8_t)(counter >> 24);
        msg[salt.len + 1] = (uint8_t)(counter >> 16);
        msg[salt.len + 2] = (uint8_t)(counter >> 8);
        msg[salt.len + 3] = (uint8_t)counter;
        IronCryptoBytes message;
        message.data = msg;
        message.len = salt.len + 4;
        uint8_t u[32];
        uint8_t t[32];
        hmac_sha256(password, message, u);
        memcpy(t, u, hlen);
        for (uint32_t j = 1; j < iterations; j++) {
            IronCryptoBytes block;
            block.data = u;
            block.len = hlen;
            uint8_t next[32];
            hmac_sha256(password, block, next);
            memcpy(u, next, hlen);
            for (size_t k = 0; k < hlen; k++) {
                t[k] ^= u[k];
            }
        }
        size_t remaining = dk_len - (i - 1) * hlen;
        size_t take = remaining < hlen ? remaining : hlen;
        out_bytes(out, t, take);
        if (take < hlen) {
            break;
        }
    }
    iron_free(msg);
}

/* ------------------------------------------------------------------ */
/* Hex and base64 encoding                                             */
/* ------------------------------------------------------------------ */

static int hex_value(uint8_t c) {
    if (c >= '0' && c <= '9') {
        return (int)(c - '0');
    }
    if (c >= 'a' && c <= 'f') {
        return (int)(c - 'a') + 10;
    }
    if (c >= 'A' && c <= 'F') {
        return (int)(c - 'A') + 10;
    }
    return -1;
}

void iron_crypto_hex_encode(IronCryptoBytes data, IronString* out) {
    static const char digits[] = "0123456789abcdef";
    size_t n = data.len;
    iron_string_reserve(out, n * 2);
    for (size_t i = 0; i < n; i++) {
        uint8_t b = data.data[i];
        out->data[out->len + i * 2] = digits[b >> 4];
        out->data[out->len + i * 2 + 1] = digits[b & 0x0F];
    }
    out->len += n * 2;
    out->data[out->len] = '\0';
}

bool iron_crypto_hex_decode(IronStr text, IronString* out) {
    if ((text.len % 2) != 0) {
        return false;
    }
    size_t n = text.len / 2;
    /* Validate before mutating the output. */
    for (size_t i = 0; i < n; i++) {
        int hi = hex_value((uint8_t)text.data[i * 2]);
        int lo = hex_value((uint8_t)text.data[i * 2 + 1]);
        if (hi < 0 || lo < 0) {
            return false;
        }
    }
    iron_string_reserve(out, n);
    for (size_t i = 0; i < n; i++) {
        int hi = hex_value((uint8_t)text.data[i * 2]);
        int lo = hex_value((uint8_t)text.data[i * 2 + 1]);
        out->data[out->len + i] = (char)((hi << 4) | lo);
    }
    out->len += n;
    out->data[out->len] = '\0';
    return true;
}

static int base64_value(uint8_t c) {
    if (c >= 'A' && c <= 'Z') {
        return (int)(c - 'A');
    }
    if (c >= 'a' && c <= 'z') {
        return (int)(c - 'a') + 26;
    }
    if (c >= '0' && c <= '9') {
        return (int)(c - '0') + 52;
    }
    if (c == '+' || c == '-') {
        return 62;
    }
    if (c == '/' || c == '_') {
        return 63;
    }
    return -1;
}

static void base64_encode_impl(IronCryptoBytes data, IronString* out, int url_safe, int pad) {
    const char* alphabet = url_safe
        ? "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
        : "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    size_t n = data.len;
    size_t full = n / 3;
    size_t rem = n % 3;
    size_t out_len = full * 4 + (rem == 0 ? 0 : (pad ? 4 : (rem == 1 ? 2 : 3)));
    iron_string_reserve(out, out_len);
    char* p = out->data + out->len;
    size_t i = 0;
    size_t o = 0;
    for (; i + 2 < n; i += 3) {
        uint32_t v = ((uint32_t)data.data[i] << 16) |
                     ((uint32_t)data.data[i + 1] << 8) |
                     (uint32_t)data.data[i + 2];
        p[o++] = alphabet[(v >> 18) & 0x3F];
        p[o++] = alphabet[(v >> 12) & 0x3F];
        p[o++] = alphabet[(v >> 6) & 0x3F];
        p[o++] = alphabet[v & 0x3F];
    }
    if (rem == 1) {
        uint32_t v = (uint32_t)data.data[i] << 16;
        p[o++] = alphabet[(v >> 18) & 0x3F];
        p[o++] = alphabet[(v >> 12) & 0x3F];
        if (pad) {
            p[o++] = '=';
            p[o++] = '=';
        }
    } else if (rem == 2) {
        uint32_t v = ((uint32_t)data.data[i] << 16) | ((uint32_t)data.data[i + 1] << 8);
        p[o++] = alphabet[(v >> 18) & 0x3F];
        p[o++] = alphabet[(v >> 12) & 0x3F];
        p[o++] = alphabet[(v >> 6) & 0x3F];
        if (pad) {
            p[o++] = '=';
        }
    }
    out->len += o;
    out->data[out->len] = '\0';
}

void iron_crypto_base64_encode(IronCryptoBytes data, IronString* out) {
    base64_encode_impl(data, out, 0, 1);
}

void iron_crypto_base64url_encode(IronCryptoBytes data, IronString* out) {
    base64_encode_impl(data, out, 1, 0);
}

static bool base64_decode_impl(IronStr text, IronString* out, int url_safe) {
    uint8_t* tmp = NULL;
    size_t cap = 0;
    size_t len = 0;
    uint32_t acc = 0;
    int bits = 0;
    size_t pad = 0;
    int seen_data = 0;
    for (size_t i = 0; i < text.len; i++) {
        uint8_t c = (uint8_t)text.data[i];
        if (c == ' ' || c == '\t' || c == '\r' || c == '\n') {
            continue;
        }
        if (c == '=') {
            pad++;
            continue;
        }
        if (pad > 0) {
            if (tmp != NULL) {
                iron_free(tmp);
            }
            return false;
        }
        int v = base64_value(c);
        if (v < 0) {
            if (tmp != NULL) {
                iron_free(tmp);
            }
            return false;
        }
        if (!url_safe && (c == '-' || c == '_')) {
            if (tmp != NULL) {
                iron_free(tmp);
            }
            return false;
        }
        if (url_safe && (c == '+' || c == '/')) {
            if (tmp != NULL) {
                iron_free(tmp);
            }
            return false;
        }
        seen_data = 1;
        acc = (acc << 6) | (uint32_t)v;
        bits += 6;
        if (bits >= 8) {
            bits -= 8;
            uint8_t byte = (uint8_t)((acc >> bits) & 0xFF);
            if (len == cap) {
                size_t new_cap = cap == 0 ? 64 : cap * 2;
                tmp = (uint8_t*)iron_realloc(tmp, new_cap);
                cap = new_cap;
            }
            tmp[len++] = byte;
        }
    }
    if (pad > 2 || bits >= 6) {
        if (tmp != NULL) {
            iron_free(tmp);
        }
        return false;
    }
    if ((text.len % 4) == 1) {
        if (tmp != NULL) {
            iron_free(tmp);
        }
        return false;
    }
    if (tmp != NULL) {
        out_bytes(out, tmp, len);
        iron_free(tmp);
    }
    (void)seen_data;
    return true;
}

bool iron_crypto_base64_decode(IronStr text, IronString* out) {
    return base64_decode_impl(text, out, 0);
}

bool iron_crypto_base64url_decode(IronStr text, IronString* out) {
    return base64_decode_impl(text, out, 1);
}

/* ------------------------------------------------------------------ */
/* Constant-time comparison and random bytes                           */
/* ------------------------------------------------------------------ */

bool iron_crypto_constant_time_eq(IronCryptoBytes a, IronCryptoBytes b) {
    if (a.len != b.len) {
        return false;
    }
    uint8_t diff = 0;
    for (size_t i = 0; i < a.len; i++) {
        diff |= (uint8_t)(a.data[i] ^ b.data[i]);
    }
    return diff == 0;
}

#if defined(_WIN32)
typedef unsigned long (__stdcall *IronRtlGenRandomFn)(void*, unsigned long);
#endif

bool iron_crypto_random(IronString* out, size_t len) {
    if (len == 0) {
        return true;
    }
    uint8_t* buf = (uint8_t*)iron_alloc(len);
#if defined(_WIN32)
    bool ok = false;
    /* Dynamically resolve BCryptGenRandom so no extra link library is needed. */
    HMODULE bcrypt = LoadLibraryA("bcrypt.dll");
    if (bcrypt != NULL) {
        typedef LONG (WINAPI *BCryptGenRandomFn)(void*, unsigned char*, ULONG, ULONG);
        BCryptGenRandomFn gen = (BCryptGenRandomFn)(void*)GetProcAddress(bcrypt, "BCryptGenRandom");
        if (gen != NULL) {
            size_t offset = 0;
            ok = true;
            while (offset < len) {
                ULONG chunk = (ULONG)((len - offset) > 0x7FFFFFFFul ? 0x7FFFFFFFul : (len - offset));
                if (gen(NULL, buf + offset, chunk, 0x00000002ul) != 0) {
                    ok = false;
                    break;
                }
                offset += chunk;
            }
        }
        FreeLibrary(bcrypt);
    }
    if (!ok) {
        HMODULE advapi = LoadLibraryA("advapi32.dll");
        if (advapi != NULL) {
            IronRtlGenRandomFn gen = (IronRtlGenRandomFn)(void*)GetProcAddress(advapi, "SystemFunction036");
            if (gen != NULL) {
                size_t offset = 0;
                ok = true;
                while (offset < len) {
                    ULONG chunk = (ULONG)((len - offset) > 0x7FFFFFFFul ? 0x7FFFFFFFul : (len - offset));
                    if (!gen(buf + offset, chunk)) {
                        ok = false;
                        break;
                    }
                    offset += chunk;
                }
            }
            FreeLibrary(advapi);
        }
    }
#else
    bool ok = false;
    int fd = open("/dev/urandom", O_RDONLY);
    if (fd >= 0) {
        size_t offset = 0;
        ok = true;
        while (offset < len) {
            ssize_t n = read(fd, buf + offset, len - offset);
            if (n <= 0) {
                ok = false;
                break;
            }
            offset += (size_t)n;
        }
        close(fd);
    }
    (void)ok;
    if (!ok) {
        iron_free(buf);
        return false;
    }
#endif
#if defined(_WIN32)
    if (!ok) {
        iron_free(buf);
        return false;
    }
#endif
    out_bytes(out, buf, len);
    iron_free(buf);
    return true;
}
