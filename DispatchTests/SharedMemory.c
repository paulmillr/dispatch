#include <sys/mman.h>
#include "SharedMemory.h"

int shm_open_mode(const char *name, int flags, mode_t mode) { return shm_open(name, flags, mode); }
