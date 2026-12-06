/*
 * The pinned Rust ABI names come from the stock dylib's exports. Darwin binds
 * the runtime and std to this dylib. Select the program's allocator once, before
 * forwarding any operation, and keep the system allocator for ordinary programs.
 */
#include <dlfcn.h>
#include <pthread.h>
#include <stddef.h>
#include <stdlib.h>

#define STRINGIFY_INNER(name) #name
#define STRINGIFY(name) STRINGIFY_INNER(name)
#define MACHO(name) "_" STRINGIFY(name)

extern void *system_alloc(size_t, size_t) __asm(MACHO(RDL_ALLOC));
extern void system_dealloc(void *, size_t, size_t) __asm(MACHO(RDL_DEALLOC));
extern void *system_realloc(void *, size_t, size_t, size_t) __asm(MACHO(RDL_REALLOC));
extern void *system_alloc_zeroed(size_t, size_t) __asm(MACHO(RDL_ALLOC_ZEROED));

void *dispatch_alloc(size_t, size_t) __asm(MACHO(RUST_ALLOC));
void dispatch_dealloc(void *, size_t, size_t) __asm(MACHO(RUST_DEALLOC));
void *dispatch_realloc(void *, size_t, size_t, size_t) __asm(MACHO(RUST_REALLOC));
void *dispatch_alloc_zeroed(size_t, size_t) __asm(MACHO(RUST_ALLOC_ZEROED));
void stable_shim_marker(void) __asm(MACHO(RUST_STABLE_SHIM));

typedef struct {
    void *(*alloc)(size_t, size_t);
    void (*dealloc)(void *, size_t, size_t);
    void *(*realloc)(void *, size_t, size_t, size_t);
    void *(*alloc_zeroed)(size_t, size_t);
} Allocator;

static Allocator allocator = {system_alloc, system_dealloc, system_realloc, system_alloc_zeroed};
static pthread_once_t selected = PTHREAD_ONCE_INIT;

/* Partial or recursive bindings would mix allocator ownership. Refuse them as a unit. */
static void select_allocator(void) {
    Allocator program = {
        dlsym(RTLD_MAIN_ONLY, STRINGIFY(RUST_ALLOC)),
        dlsym(RTLD_MAIN_ONLY, STRINGIFY(RUST_DEALLOC)),
        dlsym(RTLD_MAIN_ONLY, STRINGIFY(RUST_REALLOC)),
        dlsym(RTLD_MAIN_ONLY, STRINGIFY(RUST_ALLOC_ZEROED)),
    };
    if (!program.alloc && !program.dealloc && !program.realloc && !program.alloc_zeroed)
        return;
    if (!program.alloc || !program.dealloc || !program.realloc || !program.alloc_zeroed ||
        program.alloc == dispatch_alloc || program.dealloc == dispatch_dealloc ||
        program.realloc == dispatch_realloc || program.alloc_zeroed == dispatch_alloc_zeroed)
        abort();
    allocator = program;
}

void *dispatch_alloc(size_t size, size_t alignment) {
    pthread_once(&selected, select_allocator);
    return allocator.alloc(size, alignment);
}

void dispatch_dealloc(void *ptr, size_t size, size_t alignment) {
    pthread_once(&selected, select_allocator);
    allocator.dealloc(ptr, size, alignment);
}

void *dispatch_realloc(void *ptr, size_t size, size_t alignment, size_t next) {
    pthread_once(&selected, select_allocator);
    return allocator.realloc(ptr, size, alignment, next);
}

void *dispatch_alloc_zeroed(size_t size, size_t alignment) {
    pthread_once(&selected, select_allocator);
    return allocator.alloc_zeroed(size, alignment);
}

void stable_shim_marker(void) {}
