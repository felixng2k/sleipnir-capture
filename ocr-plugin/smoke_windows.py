"""Verify an extracted OCR ZIP with real screen-sized images on Windows."""

import argparse
import ctypes as c
from _ctypes import FreeLibrary
import os
from pathlib import Path
import tempfile
from time import perf_counter
from zipfile import ZipFile

from PIL import Image, ImageDraw, ImageFont


class Api(c.Structure):
    _fields_ = [
        ("create", c.CFUNCTYPE(c.c_void_p, c.c_char_p, c.c_size_t)),
        (
            "recognize",
            c.CFUNCTYPE(
                c.c_int32, c.c_void_p, c.c_char_p, c.c_int32, c.c_int32,
                c.POINTER(c.c_void_p), c.POINTER(c.c_size_t),
            ),
        ),
        ("destroy", c.CFUNCTYPE(None, c.c_void_p)),
    ]


def fixture():
    fonts = Path(os.environ["WINDIR"]) / "Fonts"
    image = Image.new("RGB", (580, 200), "white")
    draw = ImageDraw.Draw(image)
    draw.text((25, 22), "繁體中文測試", fill="black", font=ImageFont.truetype(str(fonts / "msjh.ttc"), 32))
    draw.text((25, 86), "RapidOCR sample", fill="black", font=ImageFont.truetype(str(fonts / "arial.ttf"), 32))
    return image


def recognize(api, context, image):
    pixels = image.tobytes("raw", "BGRX")
    output = c.c_void_p()
    length = c.c_size_t()
    status = api.recognize(context, pixels, *image.size, c.byref(output), c.byref(length))
    if status or (length.value and not output.value):
        raise RuntimeError(f"Recognition failed with status {status}.")
    return c.string_at(output, length.value).decode("utf-8") if length.value else ""


def check_library(directory, sample):
    start = perf_counter()
    path = directory / "sleipnir_ocr.dll"
    # Same app-local dependency search as the Windows capture app.
    library = c.CDLL(str(path), winmode=0x100 | 0x800)
    try:
        library.sleipnir_ocr_get_api.argtypes = [c.c_uint32]
        library.sleipnir_ocr_get_api.restype = c.POINTER(Api)
        api = library.sleipnir_ocr_get_api(1).contents
        folder = str(directory).encode("utf-8")
        context = api.create(folder, len(folder))
        if not context:
            raise RuntimeError("The packaged DLL could not initialize the models.")
        try:
            ready = perf_counter()
            text = recognize(api, context, sample)
            first = perf_counter()
            compact = "".join(text.split())
            if "繁體中文測試" not in compact or "RapidOCRsample" not in compact:
                raise RuntimeError(f"Unexpected mixed-language OCR result: {ascii(text)}")
            if recognize(api, context, sample) != text:
                raise RuntimeError("A repeat recognition produced different text.")
            repeated = perf_counter()
            if recognize(api, context, Image.new("RGB", sample.size, "white")).strip():
                raise RuntimeError("A blank image produced text.")
        finally:
            api.destroy(context)
    finally:
        FreeLibrary(library._handle)
    get_module = c.windll.kernel32.GetModuleHandleW
    get_module.argtypes = [c.c_wchar_p]
    get_module.restype = c.c_void_p
    if get_module(str(path)):
        raise RuntimeError("The OCR DLL is still loaded after release.")
    print(f"Model load {(ready - start) * 1000:.0f} ms, "
          f"first OCR {(first - ready) * 1000:.0f} ms, repeat OCR {(repeated - first) * 1000:.0f} ms")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("package", type=Path)
    args = parser.parse_args()
    sample = fixture()
    with tempfile.TemporaryDirectory(prefix="Sleipnir OCR 測試 ") as temporary:
        root = Path(temporary)
        with ZipFile(args.package) as archive:
            archive.extractall(root)
        for _ in range(2):
            check_library(root / "ocr", sample)
    print("Windows OCR package passed mixed-language, blank-image and reload checks.")


if __name__ == "__main__":
    main()
