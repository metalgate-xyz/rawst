#!/usr/bin/env python3
"""Decode libfuji d185 fixtures to JSON cell=value lists.

Cell table (X RAW Studio serializer, host-write form): one table of
signed LE u32 cells at byte 0x1FD. Cell 0 is string-padding tail; named
cells are 1..=29:
  1 ShootingCondition, 2 FileType, 3 ImageSize, 4 ImageQuality,
  5 ExposureBias, 6 DynamicRange, 7 DRangePriority, 8 FilmSimulation,
  9 GrainEffect+Size, 10 ColorChrome, 11 WBSource, 12 WhiteBalance,
  13 WBShiftR, 14 WBShiftB, 15 WBColorTemp, 16 HighlightTone,
  17 ShadowTone, 18 Color, 19 Sharpness, 20 NoiseReduction,
  21 LensModulationOpt, 22 ColorSpace, 23 MonoWarmCool, 24 SmoothSkin,
  25 ColorChromeBlue, 26 MonoGreenMagenta, 27 Clarity, 28 DigitalTeleConv,
  29 PortraitEnhancer
The order is identical on every body; short camera reads are the same
table truncated after the last cell the body sent, whatever the
numParams header claims.
"""
import json
import struct
import sys

CELL_BASE = 0x1FD

CELLS = ["cell0", "ShootingCondition", "FileType", "ImageSize", "ImageQuality",
         "ExposureBias", "DynamicRange", "DRangePriority", "FilmSimulation",
         "GrainEffectAndSize", "ColorChrome", "WBSource", "WhiteBalance",
         "WBShiftR", "WBShiftB", "WBColorTemp", "HighlightTone", "ShadowTone",
         "Color", "Sharpness", "NoiseReduction", "LensModulationOpt",
         "ColorSpace", "MonoWarmCool", "SmoothSkin", "ColorChromeBlue",
         "MonoGreenMagenta", "Clarity", "DigitalTeleConv", "PortraitEnhancer"]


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
    n_params = struct.unpack_from('<H', data, 0)[0]
    iop = read_iop(data)
    cells = {}
    for i in range(len(data) // 4 - CELL_BASE // 4):
        off = CELL_BASE + 4 * i
        v = struct.unpack_from('<i', data, off)[0]
        name = CELLS[i] if i < len(CELLS) else f"cell{i}"
        cells[name] = v
    return {"file": path.split('/')[-1], "size": len(data),
            "n_params": n_params, "iop": iop, "cells": cells}


if __name__ == '__main__':
    for p in sys.argv[1:]:
        print(json.dumps(decode(p), indent=1))
