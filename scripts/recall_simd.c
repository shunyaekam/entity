#include <stdint.h>
#include <stddef.h>

/*
 * recall_simd.c — Minimal exact int8 dot-product scanner for Entity associative manifold.
 * Compile: gcc -O3 -march=native -shared -fPIC recall_simd.c -o librecall_simd.so
 *
 * Computes dot(M[i], q) for i in [0, n) where M is n*dims signed int8 and q is dims signed int8.
 * Auto-vectorizes cleanly to AVX2/SSE4/NEON (~6-12ms for 32,000 x 768).
 */
void int8_dot_scores(
    const int8_t * restrict matrix,
    const int8_t * restrict query,
    int32_t * restrict out,
    int64_t n,
    int64_t dims
) {
    for (int64_t i = 0; i < n; i++) {
        const int8_t * row = matrix + i * dims;
        int32_t acc = 0;
        for (int64_t j = 0; j < dims; j++) {
            acc += (int32_t)row[j] * (int32_t)query[j];
        }
        out[i] = acc;
    }
}
