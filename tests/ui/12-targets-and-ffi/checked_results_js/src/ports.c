/* The C functions of main.cheby, each wrong for one argument. */

#include <stdint.h>

/* The port before `port`: 0 for 1, which is no port. */
int64_t app_port_before(int64_t port) { return port - 1; }

/* `n` doubled, one too many for 3. */
int64_t app_doubled(int64_t n) { return n == 3 ? 7 : n * 2; }
