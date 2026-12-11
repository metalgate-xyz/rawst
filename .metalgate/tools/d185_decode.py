#!/usr/bin/env python3
"""Decode libfuji d185 fixtures to JSON slot=value lists (host order).

Host 29-slot layout (offset 0x201 + 4*i):
  0 ShootingCondition, 1 FileType, 2 ImageSize, 3 ImageQuality,
  4 ExposureBias, 5 DynamicRange, 6 WideDRange, 7 FilmSimulation,
  8 GrainEffectAndSize, 9 ChromeEffect, 10 WBShootCond, 11 WhiteBalance,
  12 WBShiftR, 13 WBShiftB, 14 WBColorTemp, 15 HighlightTone, 16 ShadowTone,
  17 Color, 18 Sharpness, 19 NoiseReduction, 20 LensModulationOpt,
  21 ColorSpace, 22 BlackImageTone, 23 Unknown24, 24 ColorChromeBlue,
  25 MonochromaticColorRG, 26 Clarity, 27 DigitalTeleConv, 28 Reserved28
Host 23-slot layout (X-T5 601-byte camera blob, from libfuji props_xh1_temp):
  0 prop0, 1 prop1, 2 ImageSize, 3 ImageQuality, 4 ExposureBias,
  5 DynamicRange, 6 WideDRange, 7 FilmSimulation, 8 GrainEffect,
  9 GrainEffectSize, 10 WBShootCond, 11 WhiteBalance, 12 WBShiftR,
  13 WBShiftB, 14 WBColorTemp, 15 HighlightTone, 16 ShadowTone, 17 Color,
  18 Sharpness, 19 NoiseReduction, 20 Clarity, 21 ColorSpace
(the host writes n_props IDs per its own layout; the camera may report
a different prop count AND a different slot order, both are decoded).
"""
import json
import struct
import sys

HOST_29 = ["ShootingCondition", "FileType", "ImageSize", "ImageQuality",
           "ExposureBias", "DynamicRange", "WideDRange", "FilmSimulation",
           "GrainEffectAndSize", "ChromeEffect", "WBShootCond", "WhiteBalance",
           "WBShiftR", "WBShiftB", "WBColorTemp", "HighlightTone", "ShadowTone",
           "Color", "Sharpness", "NoiseReduction", "LensModulationOpt",
           "ColorSpace", "BlackImageTone", "Unknown24", "ColorChromeBlue",
           "MonochromaticColorRG", "Clarity", "DigitalTeleConv", "Reserved28"]

CAM_23 = ["prop0", "prop1", "ImageSize", "ImageQuality", "ExposureBias",
          "DynamicRange", "WideDRange", "FilmSimulation", "GrainEffect",
          "GrainEffectSize", "WBShootCond", "WhiteBalance", "WBShiftR",
          "WBShiftB", "WBColorTemp", "HighlightTone", "ShadowTone", "Color",
          "Sharpness", "NoiseReduction", "Clarity", "ColorSpace"]


def read_iop(data: bytes):
    n = data[2]
    chars = []
    off = 3
    for _ in range(n - 1):
        c = struct.unpack_from('<H', data, off)[0]
        off += 2
        if c == 0:
            break
        chars.append(chr(c))
    return ''.join(chars)


def decode(path: str):
    data = open(path, 'rb').read()
    n_props = struct.unpack_from('<H', data, 0)[0]
    iop = read_iop(data)
    layout = CAM_23 if len(data) <= 601 else HOST_29
    slots = {}
    for i in range(n_props):
        off = 0x201 + 4 * i
        if off + 4 > len(data):
            break
        v = struct.unpack_from('<i', data, off)[0]
        name = layout[i] if i < len(layout) else f"slot{i}"
        slots[name] = v
    return {"file": path.split('/')[-1], "size": len(data), "n_props": n_props,
            "iop": iop, "slots": slots}


if __name__ == '__main__':
    for p in sys.argv[1:]:
        print(json.dumps(decode(p), indent=1))
