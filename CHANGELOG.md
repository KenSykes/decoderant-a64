# Changelog

All notable changes to this crate are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.2.0]

Version bump to 0.2.0; no other changes since 0.1.3.

## [0.1.3]

- Decoding is about 1.6× faster on real code (15.8 → 9.7 ns per instruction on ARM64
  Windows binaries, AMD Zen 5): a decode dispatch that classifies almost every word
  with two table lookups and one comparison, fewer branches that depend on the word,
  preferred aliases worked out when formatting rather than when decoding, no
  re-encoding of register-offset loads and stores, and `Decoder` classifying one
  word ahead. `decode_word`, which cannot look ahead, is about 1.2× faster.
- Added `decode_code`: a word's `Code` without its operands, about 4× as fast as a
  full decode was (3.6 ns per instruction).
- Formatting takes a few nanoseconds longer per instruction, now that it chooses the
  alias.
- Binaries that use the decoder are about 14% larger.

## [0.1.2]

- Decoding is about 30% faster on real code (39 → 28 ns per instruction on Windows
  system DLLs, Snapdragon): `Decoder::decode_out` rewrites only the fields decoding
  sets instead of the whole `Instruction`, the UNDEFINED rules and suffix tables are
  looked up per encoding rather than matched on strings, and optional and braced
  operands are decoded inline.

## [0.1.1]

- Decoding is about 2× faster on real code (78 → 39 ns per instruction on Windows
  system DLLs, Snapdragon): operands are decoded by generated per-list functions
  instead of interpreting the descriptors.
- Decoding valid random encodings is about 40% faster (111 → 67 ns per instruction),
  and random words about 30% faster (66 → 46 ns).
- Binaries that use the decoder are about 18% larger.

## [0.1.0]

First release, generated from `AARCHMRS_OPENSOURCE_A_profile_FAT-2026-09`.

- `Decoder`, `decode_word`, `DecoderOptions` with `FeatureSet` filtering.
- `Instruction`: operands, memory, condition, flow control, features, `min_el()`,
  `is_unpredictable()`, `determinism()`.
- `Code`, `Mnemonic`, `Feature`, `Register` for every encoding, mnemonic, feature and
  register of the release; `OpCodeInfo` per encoding.
- `Formatter` (Arm assembler syntax with preferred aliases), `Encoder`,
  `code_asm::CodeAssembler`, `InstructionInfoFactory`.
- `no_std`: only the `alloc` feature (implied by `std`) allocates, for
  `FormatterOutput` for `String` and `CodeAssembler::new`. `CodeAssembler` is
  generic over a `CodeBuffer` (`Vec<u32>` by default with `alloc`; `FixedBuffer` or
  `SliceBuffer` via `CodeAssembler::with_buffer` without it).
- Operand support for all 4,429 encodings: base, FP, Advanced SIMD, SVE/SVE2 and
  SME/SME2.

[Unreleased]: https://github.com/KenSykes/decoderant-a64/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/KenSykes/decoderant-a64/compare/v0.1.3...v0.2.0
[0.1.3]: https://github.com/KenSykes/decoderant-a64/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/KenSykes/decoderant-a64/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/KenSykes/decoderant-a64/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/KenSykes/decoderant-a64/releases/tag/v0.1.0
