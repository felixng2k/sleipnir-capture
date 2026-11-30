# Portable OCR for SleipnirCapture

Extract the Windows x64 OCR ZIP beside `SleipnirCapture.exe`. This creates an
`ocr` folder containing the plugin, its runtime libraries, and `models`.
On the next capture, select a region and click **OCR**. Recognized text goes
to the clipboard. An empty result or a failed recognition leaves the clipboard
alone.

The OCR worker loads the native library on first use and keeps its model
sessions for two minutes after the last recognition. It destroys the sessions
before releasing the library. The versioned C ABI in `ocr_api.h` accepts the
cropped BGRX image and returns UTF-8. The Windows DLL and a future X11 shared
object can use the same ABI and model files.

## Build a Windows x64 package

Use CMake with support for the installed Visual Studio version, MSVC with
the Windows SDK, the Windows x64 CPU ONNX Runtime SDK, and the x64 OpenCV SDK
with core, imgproc, and imgcodecs. Point `OpenCvDir` at the directory containing
`OpenCVConfig.cmake`. A portable CMake distribution works with `-CMake`
pointing at its `bin/cmake.exe`.

From the repository root, run the build script with the Long Image OCR
virtual environment. It stages the original PP-OCRv4 models and dictionary,
builds the DLL, creates the archive, and tests the extracted archive.
Python and Pillow are required for packaging and verification.

```powershell
./ocr-plugin/build-windows.ps1 `
  -Python 'C:/path/to/long-image-ocr/.venv/Scripts/python.exe' `
  -OnnxRuntimeRoot 'C:/sdk/onnxruntime-win-x64' `
  -OpenCvDir 'C:/sdk/opencv/build'
```

The build fetches a pinned revision of RapidAI's RapidOcrOnnx. Use
`-RapidOcrSource` with a local copy of that revision for an offline build.
If a shared OpenCV SDK has additional DLL dependencies, pass their paths
through `-OpenCvRuntime`.

The build prints the ZIP path under `target/ocr-native/packages` after the
test passes. The test checks Traditional Chinese and English recognition,
repeat inference, blank images, and DLL reload from a path containing
Chinese characters. Compare real screenshots against the Python baseline
and verify on a Windows machine without build dependencies before release.
