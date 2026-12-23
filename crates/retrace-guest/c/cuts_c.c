// M67: numbers that C cuts, for the modes of rs/cuts.rs whose names begin with `c_`. Built twice: `-g -O0`, and `-g -O2` with `-DFAST`, where the names end in 2.
#include <stdint.h>
#ifdef FAST
#define F(name) name##2
#else
#define F(name) name##0
#endif

void F(c_byte)(int8_t *p, int x, int y) { *p = x + y; } // CBYTE
