import importlib.util
import io
from pathlib import Path
from struct import pack
import unittest
from zipfile import ZIP_DEFLATED, ZipFile


spec = importlib.util.spec_from_file_location(
    "verify_android_apk", Path(__file__).resolve().parents[1] / "scripts/verify-android-apk.py"
)
verifier = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verifier)


def elf(*segments, machine=183):
    header = pack(
        "<16sHHIQQQIHHHHHH", b"\x7fELF\x02\x01\x01", 3, machine, 1,
        0, 64, 0, 0, 64, 56, len(segments), 0, 0, 0
    )
    return header + b"".join(
        pack("<IIQQQQQQ", segment_type, 4, 0, vaddr, 0, 0, 1, align)
        for segment_type, align, vaddr in segments
    )


def apk(**libraries):
    result = io.BytesIO()
    with ZipFile(result, "w", compression=ZIP_DEFLATED) as archive:
        for name, data in libraries.items():
            archive.writestr(name, data)
    return result


class VerifyAndroidApk(unittest.TestCase):
    def test_all_arm64_libraries_and_load_segments(self):
        archive = apk(**{
            "lib/arm64-v8a/libapp.so": elf((1, 0x4000, 0), (1, 0x10000, 0x10000)),
            "lib/arm64-v8a/libdependency.so": elf((4, 4, 0), (1, 0x4000, 0x4000)),
        })
        verifier.check_apk(archive)

    def test_rejects_under_aligned_second_segment_in_second_library(self):
        archive = apk(**{
            "lib/arm64-v8a/libapp.so": elf((1, 0x4000, 0)),
            "lib/arm64-v8a/libdependency.so": elf((1, 0x4000, 0), (1, 0x1000, 0)),
        })
        with self.assertRaisesRegex(ValueError, r"libdependency\.so: PT_LOAD\[1\] p_align=0x1000"):
            verifier.check_apk(archive)

    def test_rejects_absent_arm64_libraries_or_load_segments(self):
        with self.assertRaisesRegex(ValueError, "no arm64 shared libraries"):
            verifier.check_apk(apk(**{"lib/x86_64/libapp.so": b""}))
        with self.assertRaisesRegex(ValueError, "unexpected non-arm64 ABI"):
            verifier.check_apk(apk(**{
                "lib/arm64-v8a/libapp.so": elf((1, 0x4000, 0)),
                "lib/x86_64/libapp.so": elf((1, 0x4000, 0)),
            }))
        with self.assertRaisesRegex(ValueError, "no PT_LOAD segments"):
            verifier.check_apk(apk(**{"lib/arm64-v8a/libapp.so": elf((4, 4, 0))}))

    def test_rejects_wrong_architecture_truncation_and_invalid_congruence(self):
        for data, message in [
            (elf((1, 0x4000, 0), machine=62), "AArch64"),
            (elf((1, 0x4000, 0))[:-1], "program header table"),
            (elf((1, 0x4000, 0x1000)), "virtual address"),
        ]:
            with self.subTest(message=message):
                with self.assertRaisesRegex(ValueError, message):
                    verifier.check_apk(apk(**{"lib/arm64-v8a/libapp.so": data}))
