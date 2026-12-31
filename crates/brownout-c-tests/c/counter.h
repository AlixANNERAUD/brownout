/*
 * A counter in two erase blocks, for the tests. It keeps a log of records of
 * two words: the sequence number with the value, and the complement of both.
 * No record has the sequence number 0 or 0xFFFF, so the counter takes 65534
 * values and then refuses more.
 *
 * With COUNTER_WITHOUT_CHECK it does not compare the complement, so it takes a
 * half written record as a value.
 */
#ifndef COUNTER_H
#define COUNTER_H

#include "brownout.h"

/* Gives the newest value, or 0 when there is none. */
int counter_get(const brownout_flash_t *flash, uint16_t *value);

/* Appends a value. */
int counter_set(const brownout_flash_t *flash, uint16_t value);

#endif
