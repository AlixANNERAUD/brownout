/*
 * The simulated NOR flash of brownout, for C code.
 *
 * A Rust test creates the structure with `Flash::c_flash` and gives its
 * address to the C code. Each function returns BROWNOUT_OK or a negative
 * status. The offsets are in bytes from the start of the flash.
 */
#ifndef BROWNOUT_H
#define BROWNOUT_H

#include <stddef.h>
#include <stdint.h>

#define BROWNOUT_OK 0
#define BROWNOUT_NO_POWER (-1)      /* The power is off. */
#define BROWNOUT_NOT_ALIGNED (-2)   /* An offset or a length is not aligned. */
#define BROWNOUT_OUT_OF_BOUNDS (-3) /* Past the end of the flash. */
#define BROWNOUT_WRITTEN_TWICE (-4) /* Second write on a write-once flash. */
#define BROWNOUT_WORN (-5)          /* The erase block is worn out. */
#define BROWNOUT_RUNAWAY (-6)       /* Too many calls. */
#define BROWNOUT_INVALID (-7)       /* A null pointer. */

typedef struct brownout_flash {
    void *context;
    int (*read)(void *context, uint32_t offset, void *buffer, size_t length);
    int (*write)(void *context, uint32_t offset, const void *data, size_t length);
    int (*erase)(void *context, uint32_t offset, size_t length);
    uint32_t read_size;
    uint32_t write_size;
    uint32_t erase_size;
    uint32_t capacity;
} brownout_flash_t;

#endif
