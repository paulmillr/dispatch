// The test target's bridging header.
#include <sys/types.h>

/// shm_open with its mode passed as the variadic argument it is: Swift cannot call the variadic C function, and a
/// non-variadic function pointer to it passes the mode in a register, where Apple arm64 does not look for it.
int shm_open_mode(const char *name, int flags, mode_t mode);
