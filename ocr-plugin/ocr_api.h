#ifndef SLEIPNIR_OCR_API_H
#define SLEIPNIR_OCR_API_H

#include <stddef.h>
#include <stdint.h>

#if defined(_WIN32)
#define OCR_EXPORT __declspec(dllexport)
#else
#define OCR_EXPORT __attribute__((visibility("default")))
#endif

#ifdef __cplusplus
extern "C" {
#endif

#define SLEIPNIR_OCR_ABI 1

/* Calls for a context run serially on the same worker thread.
   directory is the absolute UTF-8 package path, without a trailing NUL.
   pixels are tightly packed BGRX, top row first. Return zero on success
   (including no text). Result bytes are UTF-8, owned by the context until
   the next recognition call or destruction. */
typedef struct {
    void *(*create)(const uint8_t *directory, size_t length);
    int32_t (*recognize)(void *context, const uint8_t *pixels,
                         int32_t width, int32_t height,
                         const uint8_t **text, size_t *length);
    void (*destroy)(void *context);
} SleipnirOcrApi;

OCR_EXPORT const SleipnirOcrApi *sleipnir_ocr_get_api(uint32_t version);

#ifdef __cplusplus
}
#endif

#endif
