// Only the names: nothing that slices takes a checksum.
#pragma once
#include <cstddef>
#define MD5_DIGEST_LENGTH 16
struct MD5_CTX { int none; };
inline int MD5_Init(MD5_CTX *) { return 0; }
inline int MD5_Update(MD5_CTX *, const void *, size_t) { return 0; }
inline int MD5_Final(unsigned char *out, MD5_CTX *) { for (int i = 0; i < 16; ++i) out[i] = 0; return 0; }
