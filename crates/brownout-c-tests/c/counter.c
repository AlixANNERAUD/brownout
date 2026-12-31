#include "counter.h"

#define RECORD 8u

typedef struct {
    uint32_t block;    /* The block of the newest record. */
    uint32_t next;     /* The first free position in that block. */
    uint32_t sequence; /* Of the newest record. */
    uint16_t value;    /* Of the newest record. */
} position_t;

static int find(const brownout_flash_t *flash, position_t *position)
{
    uint32_t used[2] = {0, 0};
    position->block = 0;
    position->sequence = 0;
    position->value = 0;

    for (uint32_t block = 0; block < 2; block++) {
        for (uint32_t at = 0; at + RECORD <= flash->erase_size; at += RECORD) {
            uint32_t record[2];
            int status = flash->read(flash->context, block * flash->erase_size + at,
                                     record, sizeof record);
            if (status != BROWNOUT_OK) {
                return status;
            }
            if (record[0] == UINT32_MAX && record[1] == UINT32_MAX) {
                continue;
            }
            used[block] = at + RECORD;
#ifdef COUNTER_WITHOUT_CHECK
            int valid = record[0] != UINT32_MAX;
#else
            /* A half erased record can have a good complement: the erase
             * first sets all cells to 0, then sets words to 1. No write makes
             * the sequence numbers 0 and 0xFFFF. */
            uint32_t sequence = record[0] >> 16;
            int valid = record[1] == ~record[0] && sequence != 0 &&
                        sequence != UINT16_MAX;
#endif
            if (valid && record[0] >> 16 >= position->sequence) {
                position->sequence = record[0] >> 16;
                position->value = (uint16_t)record[0];
                position->block = block;
            }
        }
    }
    position->next = used[position->block];
    return BROWNOUT_OK;
}

int counter_get(const brownout_flash_t *flash, uint16_t *value)
{
    position_t position;
    int status = find(flash, &position);
    if (status == BROWNOUT_OK) {
        *value = position.value;
    }
    return status;
}

int counter_set(const brownout_flash_t *flash, uint16_t value)
{
    position_t position;
    int status = find(flash, &position);
    if (status != BROWNOUT_OK) {
        return status;
    }
    if (position.next + RECORD > flash->erase_size) {
        position.block = 1 - position.block;
        position.next = 0;
        status = flash->erase(flash->context, position.block * flash->erase_size,
                              flash->erase_size);
        if (status != BROWNOUT_OK) {
            return status;
        }
    }

    /* 0xFFFF is the last sequence number: a half erased record has it. */
    if (position.sequence + 1 >= UINT16_MAX) {
        return BROWNOUT_INVALID;
    }

    uint32_t record[2];
    record[0] = (position.sequence + 1) << 16 | value;
    record[1] = ~record[0];
    return flash->write(flash->context,
                        position.block * flash->erase_size + position.next,
                        record, sizeof record);
}
