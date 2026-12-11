import sys, struct

path = sys.argv[1] if len(sys.argv) > 1 else 'XGFXAPI.bundle/Contents/MacOS/XGFXAPI'
data = open(path, 'rb').read()

# parse Mach-O arm64 slices of a fat binary
def slices():
    if data[:4] == b'\xca\xfe\xba\xbe':
        n = struct.unpack_from('>I', data, 4)[0]
        for i in range(n):
            cputype, cpusub, off, sz, align = struct.unpack_from('>IIIII', data, 8 + 20*i)
            yield off, cputype
    else:
        yield 0, 0x0100000C  # raw arm64

for off, cputype in slices():
    if cputype != 0x0100000C:
        continue
    # parse load commands for segments
    ncmds = struct.unpack_from('<I', data, off + 16)[0]
    pos = off + 32
    segs = []
    for _ in range(ncmds):
        cmd, cmdsize = struct.unpack_from('<II', data, pos)
        if cmd == 0x19:  # LC_SEGMENT_64
            name = data[pos+8:pos+24].rstrip(b'\0').decode()
            vmaddr, vmsize, fileoff, filesize = struct.unpack_from('<QQQQ', data, pos+24)
            segs.append((name, vmaddr, vmsize, fileoff, filesize))
        pos += cmdsize
    for name, vmaddr, vmsize, fileoff, filesize in segs:
        if name != '__TEXT':
            continue
        # find __TEXT,_text section heuristically: scan the whole __TEXT
        for a in range(0, filesize, 4):
            w = struct.unpack_from('<I', data, off + fileoff + a)[0]
            m = w & 0xFFE0FC00
            mn = None
            if m == 0xDAC00C00 and (w >> 31): mn = 'rev64'
            elif m == 0xDAC00C00: mn = 'rev'
            elif (w & 0xFFE0FC00) == 0xDAC02800: mn = 'rev32'
            elif (w & 0xFFE0FC00) == 0xDAC02400: mn = 'rev16'
            if mn and (w & 0x60000000) == 0:  # not unallocated/undef
                print(hex(vmaddr + a), mn, hex(w))
