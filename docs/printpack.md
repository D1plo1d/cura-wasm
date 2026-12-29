# The `.printpack` format

A `.printpack` holds the G-code of one print for several printers. Each printer's file comes out of it to the byte.

It is made of three well-known things, so it can be read without the code in this repository:

- **[Protocol Buffers](https://protobuf.dev/)** for everything in it. The whole file is one message. [`printpack.proto`](../crates/gcode-pack/proto/printpack.proto) describes each field.
- **LZMA** for the large parts, with nothing around it (`FORMAT_RAW` in Python's `lzma`, `LZMA_FILTER_LZMA1` in liblzma), without an end mark. `lzma_properties` in the index has the parameters. The dictionary is as large as what comes out.
- **CRC-32**, the one of ZIP and PNG, for checksums.

## Layout

| Bytes | What |
|---|---|
| `0a 09` `printpack` | field 1, by which a file is known |
| `15` and four more | field 2, the checksum of the index |
| `1a`, a length, the index | field 3 |
| `22`, a length, a block; again and again | field 4 |

The fields always come in this order. So 22 bytes say how large the index is, and the index says how large each block is. A printer never has to read a block that it does not need.

The print is cut into **parts** of some layers each, so that no printer has more than about 256 kB of G-code in one (a single layer can be larger). Layers are found by `;LAYER:` and a number, or by `;LAYER_CHANGE` as PrusaSlicer has it. Each part has a block of strokes that several printers draw, and a block for each printer. Either can be missing.

## Reading one printer's file

1. Read the index and compare its checksum. Refuse the file if `version` is higher than what you know.
2. For each part, get its shared block and your own. Block *n* begins where the one before it ended, plus one byte, plus its length as a varint. Blocks that the index does not have take no room.
3. Compare each block's checksum **before** unpacking it, and nothing damaged gets any further.
4. Unpack both. What comes out are `Lines` messages.
5. Go through the steps of your own block and write a line for each, or several for a stroke.
6. Compare what you made with `gcode` and `gcode_crc` of the part.

A printer that prints while it reads can do step 6 only after the part. The checksums in step 3 have then already said that the data is right. Step 6 also finds a reader that calculates differently.

Any part can be read without the ones before it, as `state` says where the printer is.

## From steps to G-code

Numbers are kept as Cura writes them: places in microns, speeds in tenths of a millimetre per minute, the extruder in hundred-thousandths of a millimetre. They are written without zeros at the end.

- **The order of a line** is always `G0` or `G1`, then `F`, `X`, `Y`, `Z`, `E`, as far as they are there.
- **PrusaSlicer writes lines in another way**, with the speed last and no zero before the point. Most of its lines are kept as text for now, so its files are larger in here than Cura's.
- **A drawn line's extrusion is not stored.** It is `flow / area * length`: `flow` in mm³ per mm, `area` that of the nozzle (`areas` of the file), and `length` the square root of the squares of the way in millimetres. All of it in 64-bit floating point, in this order. It is added to the extruder's number; that, or in relative mode the difference to the number before, is written with five decimals. `corrections` adds to it where the original was another number.
- **Lines of text can change the state:** `G92 E0` sets the extruder's number to 0, `M82` and `M83` say whether its numbers are absolute, `T` and a number select the nozzle.
- One oddity of Cura's is kept: places between -0.999 and -0.1 have no zero before the point, and 0 is `0.00`. See `text.rs`.

What cannot be written back exactly in this way is stored as text, so any G-code goes in, only not always as small.

## How it may change

- What readers can pass over is added as a new field, without raising `version`.
- What they must not pass over raises `version`. They refuse such files.
- The numbers of fields are never used again for something else.

The tests read a file from the first version (`crates/gcode-pack/tests/v1.printpack`), which has to work for as long as there are such files.

`.printpack` files made before 25 December 2026 begin with `GCS1` and cannot be read any more. Nothing but this app and its command line could.

## Why like this

Measured with five printers, Benchy, 18.1 MB of G-code:

| | Size |
|---|---|
| Our own encoding, with a model that learned the shape of G-code (until December 2026) | 1.87 MB |
| Protocol Buffers, a message for each stroke, not compressed | 4.20 MB |
| The same, LZMA | 1.89 MB |
| Protocol Buffers in columns, not compressed | 3.69 MB |
| The same, deflate as in ZIP | 2.02 MB |
| The same, Zstandard | 1.98 MB |
| **The same, LZMA** | **1.76 MB** |
| **And with parts twice as large, as it is now** | **1.70 MB** |
