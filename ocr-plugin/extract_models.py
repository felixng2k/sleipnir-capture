"""Stage the models and exact recognition dictionary from Long Image OCR."""

from importlib.metadata import distribution
from pathlib import Path
import shutil
import sys

from rapidocr_onnxruntime import RapidOCR


def main():
    target = Path(sys.argv[1])
    package = distribution("rapidocr-onnxruntime")
    if package.version != "1.4.4":
        raise SystemExit("Use Long Image OCR's rapidocr-onnxruntime 1.4.4 environment.")
    models = package.locate_file("rapidocr_onnxruntime/models")
    target.mkdir(parents=True, exist_ok=True)
    for name in (
        "ch_PP-OCRv4_det_infer.onnx",
        "ch_PP-OCRv4_rec_infer.onnx",
        "ch_ppocr_mobile_v2.0_cls_infer.onnx",
    ):
        shutil.copyfile(models / name, target / name)
    characters = RapidOCR(intra_op_num_threads=1, inter_op_num_threads=1)
    alphabet = characters.text_rec.postprocess_op.character
    if alphabet[0] != "blank" or alphabet[-1] != " ":
        raise SystemExit("Unexpected RapidOCR recognition dictionary layout.")
    # RapidOcrOnnx inserts the CTC blank and trailing space itself.
    (target / "keys.txt").write_text("\n".join(alphabet[1:-1]) + "\n", encoding="utf-8", newline="\n")
    licenses = target / "licenses"
    licenses.mkdir(exist_ok=True)
    for item in package.files or ():
        if item.name.upper().startswith(("LICENSE", "NOTICE")):
            shutil.copyfile(package.locate_file(item), licenses / f"RapidOCR-{item.name}")


if __name__ == "__main__":
    main()
