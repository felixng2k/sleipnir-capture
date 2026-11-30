#include "ocr_api.h"
#include "OcrLite.h"

#include <filesystem>
#include <memory>
#include <opencv2/imgproc.hpp>
#include <string>
#include <utility>

namespace {

struct Context {
    OcrLite engine;
    std::string output;
};

void *create(const uint8_t *directory, size_t length) {
    try {
        const auto *start = reinterpret_cast<const char *>(directory);
        const auto models = std::filesystem::u8path(start, start + length) / "models";
        const auto keys = models / "keys.txt";
        if (!std::filesystem::is_regular_file(keys)) {
            return nullptr;
        }
        auto context = std::make_unique<Context>();
        context->engine.setNumThread(2);
        context->engine.initLogger(false, false, false);
        if (!context->engine.initModels(
                (models / "ch_PP-OCRv4_det_infer.onnx").u8string(),
                (models / "ch_ppocr_mobile_v2.0_cls_infer.onnx").u8string(),
                (models / "ch_PP-OCRv4_rec_infer.onnx").u8string(),
                keys.u8string())) {
            return nullptr;
        }
        return context.release();
    } catch (...) {
        return nullptr;
    }
}

int32_t recognize(void *handle, const uint8_t *pixels, int32_t width,
                  int32_t height, const uint8_t **text, size_t *length) {
    *text = nullptr;
    *length = 0;
    try {
        auto &context = *static_cast<Context *>(handle);
        const cv::Mat bgrx(height, width, CV_8UC4, const_cast<uint8_t *>(pixels));
        cv::Mat bgr;
        cv::cvtColor(bgrx, bgr, cv::COLOR_BGRA2BGR);
        auto result = context.engine.detect(bgr, 16, 2000, 0.5f, 0.3f, 1.6f, true, false);
        context.output = std::move(result.strRes);
        while (!context.output.empty() && context.output.back() == '\n') {
            context.output.pop_back();
        }
        *text = reinterpret_cast<const uint8_t *>(context.output.data());
        *length = context.output.size();
        return 0;
    } catch (...) {
        return 1;
    }
}

void destroy(void *context) {
    delete static_cast<Context *>(context);
}

} // namespace

extern "C" const SleipnirOcrApi *sleipnir_ocr_get_api(uint32_t version) {
    static const SleipnirOcrApi api{create, recognize, destroy};
    return version == SLEIPNIR_OCR_ABI ? &api : nullptr;
}
