#!/usr/bin/env python3
"""needs.py PROGRAM.exe: lists the DLLs that a program for Windows wants."""
import struct, sys

data = open(sys.argv[1], "rb").read()
head = struct.unpack_from("<I", data, 0x3C)[0]
sections, optional = struct.unpack_from("<H", data, head + 6)[0], struct.unpack_from("<H", data, head + 20)[0]
table = head + 24 + optional
parts = [struct.unpack_from("<IIII", data, table + 40 * i + 8) for i in range(sections)]

def place(address):
    for size, start, raw, where in parts:
        if start <= address < start + max(size, raw): return address - start + where
    raise ValueError(hex(address))

def text(at): return data[at:data.index(b"\0", at)].decode()

# The list of imports, and the one of DLLs that are only loaded when they are used.
for number, step, name in ((1, 20, 12), (13, 32, 4)):
    address = struct.unpack_from("<I", data, head + 24 + 112 + 8 * number)[0]
    at = place(address) if address else None
    while at and (found := struct.unpack_from("<I", data, at + name)[0]):
        print(text(place(found)).lower())
        at += step
