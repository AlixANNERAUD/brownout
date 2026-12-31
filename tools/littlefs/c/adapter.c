#include <stdlib.h>
#include <string.h>
#include "brownout.h"
#include "lfs.h"

#define CACHE_SIZE 64u
#define LOOKAHEAD_SIZE 16u

typedef struct {
    lfs_t filesystem;
    struct lfs_config configuration;
    struct lfs_file_config file_configuration;
    lfs_file_t file;
    uint8_t read_buffer[CACHE_SIZE];
    uint8_t program_buffer[CACHE_SIZE];
    uint8_t lookahead_buffer[LOOKAHEAD_SIZE];
    uint8_t file_buffer[CACHE_SIZE];
} lfs_brownout_t;

typedef void (*lfs_brownout_entry_fn)(void *context, const char *name,
                                      const void *data, size_t length);

static int block_read(const struct lfs_config *configuration, lfs_block_t block,
                      lfs_off_t offset, void *buffer, lfs_size_t size) {
    const brownout_flash_t *flash = configuration->context;
    return flash->read(flash->context, block * configuration->block_size + offset,
                       buffer, size) == BROWNOUT_OK ? LFS_ERR_OK : LFS_ERR_IO;
}

static int block_program(const struct lfs_config *configuration, lfs_block_t block,
                         lfs_off_t offset, const void *buffer, lfs_size_t size) {
    const brownout_flash_t *flash = configuration->context;
    return flash->write(flash->context, block * configuration->block_size + offset,
                        buffer, size) == BROWNOUT_OK ? LFS_ERR_OK : LFS_ERR_IO;
}

static int block_erase(const struct lfs_config *configuration, lfs_block_t block) {
    const brownout_flash_t *flash = configuration->context;
    return flash->erase(flash->context, block * configuration->block_size,
                        configuration->block_size) == BROWNOUT_OK ? LFS_ERR_OK : LFS_ERR_IO;
}

static int block_sync(const struct lfs_config *configuration) {
    (void)configuration;
    return LFS_ERR_OK;
}

static void initialize(lfs_brownout_t *state, const brownout_flash_t *flash) {
    memset(state, 0, sizeof *state);
    state->configuration = (struct lfs_config){
        .context = (void *)flash,
        .read = block_read, .prog = block_program, .erase = block_erase, .sync = block_sync,
        .read_size = flash->read_size, .prog_size = flash->write_size,
        .block_size = flash->erase_size, .block_count = flash->capacity / flash->erase_size,
        .block_cycles = 4, .cache_size = CACHE_SIZE, .lookahead_size = LOOKAHEAD_SIZE,
        .read_buffer = state->read_buffer, .prog_buffer = state->program_buffer,
        .lookahead_buffer = state->lookahead_buffer,
    };
}

int lfs_brownout_format(const brownout_flash_t *flash) {
    lfs_brownout_t state;
    initialize(&state, flash);
    return lfs_format(&state.filesystem, &state.configuration);
}

lfs_brownout_t *lfs_brownout_mount(const brownout_flash_t *flash, int *error) {
    lfs_brownout_t *state = malloc(sizeof *state);
    if (!state) { *error = LFS_ERR_NOMEM; return NULL; }
    initialize(state, flash);
    *error = lfs_mount(&state->filesystem, &state->configuration);
    if (*error != LFS_ERR_OK) { free(state); return NULL; }
    return state;
}

void lfs_brownout_unmount(lfs_brownout_t *state) {
    if (state) { lfs_unmount(&state->filesystem); free(state); }
}

int lfs_brownout_open(lfs_brownout_t *state, const char *path, int flags) {
    state->file_configuration = (struct lfs_file_config){ .buffer = state->file_buffer };
    return lfs_file_opencfg(&state->filesystem, &state->file, path, flags,
                            &state->file_configuration);
}

int lfs_brownout_write(lfs_brownout_t *state, const uint8_t *data, size_t length, int close) {
    lfs_ssize_t written = lfs_file_write(&state->filesystem, &state->file, data, (lfs_size_t)length);
    if (written < 0) { return (int)written; }
    if ((size_t)written != length) { return LFS_ERR_IO; }
    return close ? lfs_file_close(&state->filesystem, &state->file)
                 : lfs_file_sync(&state->filesystem, &state->file);
}

int lfs_brownout_rename(lfs_brownout_t *state, const char *old_path, const char *new_path) {
    return lfs_rename(&state->filesystem, old_path, new_path);
}

int lfs_brownout_remove(lfs_brownout_t *state, const char *path) {
    return lfs_remove(&state->filesystem, path);
}

int lfs_brownout_read_all(lfs_brownout_t *state, lfs_brownout_entry_fn callback, void *context) {
    lfs_dir_t directory;
    int error = lfs_dir_open(&state->filesystem, &directory, "/");
    if (error != LFS_ERR_OK) { return error; }
    struct lfs_info info;
    uint8_t buffer[2048];
    while ((error = lfs_dir_read(&state->filesystem, &directory, &info)) > 0) {
        if (info.type == LFS_TYPE_DIR) {
            if (strcmp(info.name, ".") == 0 || strcmp(info.name, "..") == 0) { continue; }
            error = LFS_ERR_ISDIR; break;
        }
        if (info.size > sizeof buffer) { error = LFS_ERR_FBIG; break; }
        error = lfs_brownout_open(state, info.name, LFS_O_RDONLY);
        if (error != LFS_ERR_OK) { break; }
        lfs_ssize_t count = lfs_file_read(&state->filesystem, &state->file, buffer, info.size);
        uint8_t extra;
        lfs_ssize_t eof = count >= 0 ? lfs_file_read(&state->filesystem, &state->file, &extra, 1) : 0;
        int closed = lfs_file_close(&state->filesystem, &state->file);
        if (count < 0 || eof != 0 || (lfs_size_t)count != info.size || closed != LFS_ERR_OK) {
            error = count < 0 ? (int)count : eof < 0 ? (int)eof : closed != LFS_ERR_OK ? closed : LFS_ERR_CORRUPT;
            break;
        }
        callback(context, info.name, buffer, (size_t)count);
    }
    int closed = lfs_dir_close(&state->filesystem, &directory);
    return error < 0 ? error : closed;
}
