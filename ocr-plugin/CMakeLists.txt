cmake_minimum_required(VERSION 3.21)
project(SleipnirOcr LANGUAGES CXX)

set(ONNXRUNTIME_ROOT "" CACHE PATH "Extracted CPU ONNX Runtime SDK")
set(OCR_MODELS "" CACHE PATH "PP-OCRv4 model files and recognition dictionary")
set(OCR_OPENCV_RUNTIME_FILES "" CACHE STRING "DLLs or shared libraries required by a shared OpenCV build")

set(model_files
    "${OCR_MODELS}/ch_PP-OCRv4_det_infer.onnx"
    "${OCR_MODELS}/ch_PP-OCRv4_rec_infer.onnx"
    "${OCR_MODELS}/ch_ppocr_mobile_v2.0_cls_infer.onnx"
    "${OCR_MODELS}/keys.txt")
foreach(path IN LISTS model_files)
    if(NOT EXISTS "${path}")
        message(FATAL_ERROR "OCR model file missing: ${path}. Run extract_models.py first.")
    endif()
endforeach()

find_package(OpenCV REQUIRED COMPONENTS core imgproc imgcodecs)
find_path(ORT_INCLUDE onnxruntime_cxx_api.h PATHS "${ONNXRUNTIME_ROOT}/include" NO_DEFAULT_PATH REQUIRED)
find_library(ORT_LIBRARY onnxruntime PATHS "${ONNXRUNTIME_ROOT}/lib" NO_DEFAULT_PATH REQUIRED)

include(FetchContent)
FetchContent_Declare(rapidocr
    GIT_REPOSITORY https://github.com/RapidAI/RapidOcrOnnx.git
    GIT_TAG 675e73fe4c8b9e1d0be558bb5959a1b37696ed90
    SOURCE_SUBDIR sleipnir-no-upstream-build)
FetchContent_MakeAvailable(rapidocr)

# Adapt the pinned upstream sources in the build tree. The OCR weights use
# the old Python package's detector normalization and dictionary.
file(GLOB upstream_headers "${rapidocr_SOURCE_DIR}/include/*")
set(ocr_source "${CMAKE_CURRENT_BINARY_DIR}/rapidocr-src")
file(MAKE_DIRECTORY "${ocr_source}")
foreach(header IN LISTS upstream_headers)
    if(IS_DIRECTORY "${header}")
        continue()
    endif()
    get_filename_component(name "${header}" NAME)
    file(READ "${header}" contents)
    string(REPLACE "onnxruntime/core/session/onnxruntime_cxx_api.h" "onnxruntime_cxx_api.h" contents "${contents}")
    if(name STREQUAL "DbNet.h")
        string(REPLACE "{0.485 * 255, 0.456 * 255, 0.406 * 255}" "{127.5f, 127.5f, 127.5f}" contents "${contents}")
        string(REPLACE "{1.0 / 0.229 / 255.0, 1.0 / 0.224 / 255.0, 1.0 / 0.225 / 255.0}"
            "{1.0f / 127.5f, 1.0f / 127.5f, 1.0f / 127.5f}" contents "${contents}")
    endif()
    file(WRITE "${ocr_source}/${name}" "${contents}")
endforeach()

set(engine_sources)
foreach(name IN ITEMS AngleNet clipper CrnnNet DbNet OcrLiteImpl OcrLite OcrUtils)
    file(READ "${rapidocr_SOURCE_DIR}/src/${name}.cpp" contents)
    if(name STREQUAL "CrnnNet")
        string(PREPEND contents "#include <filesystem>\n")
        string(REPLACE "std::ifstream in(keysPath.c_str());" "std::ifstream in(std::filesystem::u8path(keysPath));" contents "${contents}")
        # The CTC argmax uses a half-open range, including the final character.
        string(REPLACE "if (stop > dataSize - 1) {\n            stop = (i + 1) * w - 1;\n        }"
            "stop = (std::min)(stop, dataSize);" contents "${contents}")
    elseif(name STREQUAL "OcrUtils")
        string(PREPEND contents "#include <filesystem>\n")
        string(REPLACE "wstr.assign(str.begin(), str.end());" "wstr = std::filesystem::u8path(str).wstring();" contents "${contents}")
    endif()
    set(path "${ocr_source}/${name}.cpp")
    file(WRITE "${path}" "${contents}")
    list(APPEND engine_sources "${path}")
endforeach()

add_library(sleipnir_ocr SHARED rapidocr.cpp ${engine_sources})
set_target_properties(sleipnir_ocr PROPERTIES
    CXX_STANDARD 17 CXX_STANDARD_REQUIRED ON
    CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON
    INSTALL_RPATH "$ORIGIN")
target_include_directories(sleipnir_ocr PRIVATE "${ocr_source}" "${ORT_INCLUDE}" ${OpenCV_INCLUDE_DIRS})
target_link_libraries(sleipnir_ocr PRIVATE "${ORT_LIBRARY}" ${OpenCV_LIBS})
if(MSVC)
    target_compile_options(sleipnir_ocr PRIVATE /utf-8 /wd4996)
    set(CMAKE_INSTALL_SYSTEM_RUNTIME_DESTINATION ocr)
    include(InstallRequiredSystemLibraries)
    install(FILES $<TARGET_RUNTIME_DLLS:sleipnir_ocr> DESTINATION ocr)
    find_file(ORT_DLL onnxruntime.dll PATHS "${ONNXRUNTIME_ROOT}/lib" NO_DEFAULT_PATH REQUIRED)
    install(FILES "${ORT_DLL}" DESTINATION ocr)
    if(EXISTS "${ONNXRUNTIME_ROOT}/lib/onnxruntime_providers_shared.dll")
        install(FILES "${ONNXRUNTIME_ROOT}/lib/onnxruntime_providers_shared.dll" DESTINATION ocr)
    endif()
elseif(CMAKE_SYSTEM_NAME STREQUAL "Linux")
    file(GLOB runtime_libraries "${ONNXRUNTIME_ROOT}/lib/libonnxruntime*.so*")
    install(FILES ${runtime_libraries} DESTINATION ocr)
endif()
install(TARGETS sleipnir_ocr RUNTIME DESTINATION ocr LIBRARY DESTINATION ocr)
install(FILES ${OCR_OPENCV_RUNTIME_FILES} DESTINATION ocr)
install(FILES ${model_files} DESTINATION ocr/models)
install(FILES "${rapidocr_SOURCE_DIR}/LICENSE" DESTINATION ocr/licenses RENAME RapidOcrOnnx.txt)
install(DIRECTORY "${OCR_MODELS}/licenses/" DESTINATION ocr/licenses)
foreach(notice IN ITEMS LICENSE LICENSE.txt)
    if(EXISTS "${OpenCV_DIR}/${notice}")
        install(FILES "${OpenCV_DIR}/${notice}" DESTINATION ocr/licenses RENAME OpenCV.txt)
        break()
    endif()
endforeach()
foreach(notice IN ITEMS LICENSE ThirdPartyNotices.txt)
    if(EXISTS "${ONNXRUNTIME_ROOT}/${notice}")
        install(FILES "${ONNXRUNTIME_ROOT}/${notice}" DESTINATION ocr/licenses RENAME "ONNXRuntime-${notice}.txt")
    endif()
endforeach()

set(CPACK_GENERATOR ZIP)
set(CPACK_INCLUDE_TOPLEVEL_DIRECTORY OFF)
set(CPACK_PACKAGE_FILE_NAME "SleipnirCapture-OCR-${CMAKE_SYSTEM_NAME}-${CMAKE_SYSTEM_PROCESSOR}")
include(CPack)
